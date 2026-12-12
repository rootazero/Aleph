//! Recognizable credential transport shared by early argument protection and the sandbox floor.

use std::sync::LazyLock;

macro_rules! private_commands {
    () => { r#"(?ix) \bsshpass\b['"]?(?:[\t\x20]+-v)*[\t\x20]+['"]?-[pefd]
    | \bgh(?:\.exe)?['"]?\s+['"]?auth['"]?\s+['"]?(?:login\b|refresh\b|token\b|status\b[^\n;|&]*?\s['"]?(?:--show-token|-[a-z]*t)\b)
    | \bsecurity['"]?\s+['"]?find-(?:generic|internet)-password\b[^\n;|&]*?\s['"]?-[gw]\b
    | \bConvertTo-SecureString\b[^\n;|&]*?\s['"]?-AsPlainText\b
"# };
}

// Locate candidates with the shared RegexSet. Resolve ambiguous flags as shell words.
pub(crate) const PATTERN: &str = concat!(
    private_commands!(),
    r#"
    | \bsudo\b(?s:.*?)-(?:-(?:stdin|askpass)\b|[a-z]*?(?-i:[SA]))
    | --password(?:-stdin)?(?:=|\s|['"]|$)
"#
);

pub(crate) fn protect(text: &str) -> bool {
    super::normalize::admission_view(text).is_none_or(|view| {
        if !RULE.is_match(&view) {
            return false;
        }
        if matches!(view, std::borrow::Cow::Borrowed(_)) {
            return matches(&view);
        }
        private_command(&view)
            || super::normalize::credential_words(text)
                .is_none_or(|words| script_transport(&words, 0))
    })
}

fn sudo_input(args: &[String]) -> bool {
    // A required option argument consumes exactly one word, including '-' and '--'.
    let mut options = args.iter();
    while let Some(raw) = options.next() {
        let flag = raw.as_str();
        if flag == "--" || !flag.starts_with('-') {
            break;
        }
        if matches!(flag, "--askpass" | "--stdin") {
            return true;
        }
        if flag.starts_with("--") {
            if matches!(
                flag,
                "--user"
                    | "--group"
                    | "--host"
                    | "--prompt"
                    | "--chdir"
                    | "--chroot"
                    | "--role"
                    | "--type"
                    | "--command-timeout"
                    | "--close-from"
                    | "--other-user"
            ) {
                options.next();
            }
            continue;
        }
        for (i, b) in flag.bytes().enumerate().skip(1) {
            if matches!(b, b'S' | b'A') {
                return true;
            }
            if b"ughpCDRTrtU".contains(&b) {
                if i + 1 == flag.len() {
                    options.next();
                }
                break;
            }
        }
    }
    false
}

fn argument_transport(segment: &str, depth: usize) -> bool {
    let Some(words) = crate::exec::parser::tokenize_segment(segment) else {
        return true;
    };
    let literal_output = words.first().is_some_and(|word| {
        matches!(word.as_str(), "echo" | "printf")
            || word.starts_with("print(") && segment.trim_end().ends_with(')')
    });
    if substitution_transport(segment) {
        return true;
    }
    if literal_output {
        return false;
    }
    for (index, word) in words.iter().enumerate() {
        let name = word.rsplit(['/', '\\', '(']).next().unwrap_or(word);
        if name.eq_ignore_ascii_case("sudo") && sudo_input(&words[index + 1..]) {
            return true;
        }
        if word.contains(char::is_whitespace)
            && (RULE.is_match(word) || word.contains(['\'', '"']))
            && (depth >= 3 || script_transport(word, depth + 1))
        {
            return true;
        }
        let flag = word.split('=').next().unwrap_or_default();
        if flag.eq_ignore_ascii_case("--password") || flag.eq_ignore_ascii_case("--password-stdin")
        {
            return true;
        }
    }
    false
}

// Match the evaluated body separately from adjacent literal help text. Complex or
// incomplete substitutions retain the conservative whole-segment check.
fn substitution_transport(segment: &str) -> bool {
    let mut quote = None;
    let mut chars = segment.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        let (start, close) = match ch {
            '\\' if quote != Some('\'') => {
                chars.next();
                continue;
            }
            '\'' | '"' if quote == Some(ch) => {
                quote = None;
                continue;
            }
            '\'' | '"' if quote.is_none() => {
                quote = Some(ch);
                continue;
            }
            '`' if quote != Some('\'') => (i + 1, '`'),
            '$' | '<' | '>' | '='
                if (quote.is_none() || ch == '$' && quote == Some('"'))
                    && chars.next_if(|(_, c)| *c == '(').is_some() =>
            {
                (i + 2, ')')
            }
            _ => continue,
        };
        let Some((end, matched)) =
            chars.find(|(_, c)| matches!(c, ')' | '(' | '\'' | '"' | '\\' | '`'))
        else {
            return RULE.is_match(segment);
        };
        if matched != close {
            return RULE.is_match(segment);
        }
        if RULE.is_match(&segment[start..end]) {
            return true;
        }
    }
    false
}

fn outside_quotes(mut matches: impl FnMut(char) -> bool) -> impl FnMut(char) -> bool {
    let mut quote = None;
    let mut escaped = false;
    let mut comment = false;
    let mut word_start = true;
    move |ch| {
        if comment {
            if ch != '\n' {
                return false;
            }
            comment = false;
        }
        if escaped {
            escaped = false;
            return false;
        }
        // Quotes and continuations in a comment do not carry into the next line.
        if ch == '#' && word_start && quote.is_none() {
            comment = true;
            return false;
        }
        word_start = quote.is_none()
            && matches!(
                ch,
                ' ' | '\t' | '\n' | ';' | '|' | '&' | '(' | ')' | '<' | '>'
            );
        match ch {
            '\\' if quote != Some('\'') => escaped = true,
            '\'' | '"' if quote == Some(ch) => quote = None,
            '\'' | '"' if quote.is_none() => quote = Some(ch),
            _ if quote.is_none() => return matches(ch),
            _ => (),
        }
        false
    }
}

fn segments(line: &str) -> impl Iterator<Item = &str> {
    line.split(outside_quotes(|ch| matches!(ch, ';' | '|' | '&' | '\n')))
}

fn may_expand_heredoc(script: &str) -> bool {
    if !script.contains("<<") || !script.contains('\n') {
        return false;
    }
    // Nested evaluation starts a new quoting context. Keep its body private.
    script.contains("$(")
        || script.contains('`')
        || script
            .match_indices(outside_quotes(|ch| ch == '<'))
            .any(|(at, _)| script[at..].starts_with("<<"))
}

static RULE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(PATTERN).expect("credential transport pattern"));

fn script_transport(script: &str, depth: usize) -> bool {
    // Unquoted here-documents expand substitutions even inside literal quotes.
    // Never grant the literal-output exception across that grammar boundary.
    // The tokenizer accepts several shell dialects. Ambiguous comment boundaries
    // cannot justify a literal-output exception across a physical newline.
    if (may_expand_heredoc(script)
        || (script.contains('\n') && script.contains(outside_quotes(|c| c == '#'))))
        && RULE.is_match(script)
    {
        return true;
    }
    segments(script).any(|segment| {
        (segment.contains(['\'', '"']) || RULE.is_match(segment))
            && argument_transport(segment, depth)
    })
}

pub(super) fn matches_command(program: &str, args: &[String], has_stdin: bool, view: &str) -> bool {
    // Only unwrap an exact interpreter invocation with no other input. General
    // command rules still inspect the complete program and argument vector.
    if let [flag, script] = args {
        if !has_stdin
            && matches!(flag.as_str(), "-c" | "-lc")
            && matches!(
                program.rsplit('/').next(),
                Some("sh" | "bash" | "zsh" | "dash")
            )
        {
            return protect(script);
        }
    }
    matches(view)
}

fn private_command(view: &str) -> bool {
    static PRIVATE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(private_commands!()).expect("private commands"));
    PRIVATE.is_match(view)
}

pub(super) fn matches(view: &str) -> bool {
    private_command(view) || script_transport(view, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpreter_boundaries_preserve_literal_help_and_subsequent_commands() {
        let usage = "printf '%s' 'Usage:
--password=PLACEHOLDER'";
        for (script, expected) in [
            (usage.to_string(), false),
            (usage.replace("Usage:", "Usage: <<"), false),
            (format!("{usage}; tool --password=CANARY"), true),
        ] {
            let full = format!("bash -c {script}");
            let view = super::super::normalize::admission_view(&full).unwrap();
            assert_eq!(
                matches_command("bash", &["-c".into(), script], false, &view),
                expected
            );
        }
    }

    #[test]
    fn comments_cannot_change_the_following_line() {
        for prefix in ["printf ok", "printf '# still quoted'", "echo x | printf ok"] {
            for comment in ["'", "\"", "\\", "' ; & | <<", "\" $()"] {
                for command in [
                    "sudo --stdin id",
                    "tool --password=CANARY",
                    "cat <<EOF\necho '$(tool --password=CANARY)'\nEOF",
                ] {
                    let script = format!("{prefix} # {comment}\n{command}\n# {comment}");
                    assert!(protect(&script), "{script}");
                }
            }
        }
        assert!(!protect(
            "printf '%s' '# usage: <<\n--password=PLACEHOLDER'"
        ));
    }

    #[test]
    fn prompt_arguments_consume_one_word_even_when_they_look_like_flags() {
        for program in ["sudo", "'sudo'", "s'ud'o", "s\"ud\"o", "/usr/bin/sudo"] {
            for option in ["-p", "--prompt", "-kp"] {
                for value in ["''", r#""""#, "--", "'-S'", "'--stdin'", "'A | B'", "'a b'"] {
                    let prefix = format!("{program} {option} {value}");
                    assert!(!protect(&format!("{prefix} id")), "{prefix}");
                    for flag in ["-S", "-A", "--stdin", "--askpass"] {
                        let command = format!("{prefix} {flag} id");
                        assert!(protect(&command), "{command}");
                    }
                }
            }
        }
    }

    #[test]
    fn recognizes_private_channels_without_confusing_wrapped_arguments() {
        for command in [
            "sh -c 'printf ok; tool --password=CANARY'",
            "bash -c 'printf ok\ntool --password=CANARY'",
            "sudo -p 'A\nB' --stdin true",
            "sudo --prompt '' --stdin id",
            "cat <<EOF\necho $(pwd) '$(tool --password=CANARY)'\nEOF",
            "printf ok # '\ncat <<EOF\necho $(tool --password=CANARY)\nEOF\n# '",
            "printf ok # '\ntool --password=CANARY\n# '",
            "sudo --prompt '--' --stdin id",
            "s'ud'o --prompt '' --stdin id",
            "echo <(sudo -S id)",
            "printf %s >(sudo --stdin id)",
            "printf %s <(tool --password=CANARY)",
            "echo <( sudo -S id )",
            "gh auth refresh --scopes repo",
            "s'ud'o --prompt 'A B' --stdin id",
            "s'ud'o --prompt='help -S label' --stdin id",
            "s'ud'o${IFS}-S id",
            "printf '%s' $(sudo -S id)",
            "sudo -p -- -S id",
            r#"sudo -p "" -S id"#,
            "sudo --prompt='two words' --stdin true",
            "sudo --prompt='A | B' --stdin true",
            "sudo --prompt='A & B' --stdin true",
            r#"bash -c 'sudo -S id'"#,
            r#"echo "$(sudo -S id)""#,
            "tool echo --password=CANARY",
            "sudo -p'local password' -S true",
            "sudo -ku root -S true",
            "sudo '-S' id",
            "sudo -p 'local password' -S id",
            "'/usr/bin/sudo' --stdin id",
            "gh 'auth' 'token'",
            "gh auth status '--show-token'",
            "tool '--password=CANARY'",
            "sshpass -v -p CANARY ssh host",
            "sudo -u alice -kS id",
            "sudo --user=root --stdin true",
            "sudo -A true",
            "sudo --askpass true",
            "sshpass -pCANARY ssh example",
            "gh auth login --web",
            "gh auth token",
            "gh.exe auth status -t",
            "docker login --password-stdin",
            "tool --password=CANARY",
            "security find-generic-password -a test -w",
            "ConvertTo-SecureString a -AsPlainText",
        ] {
            assert!(protect(command), "{command}");
        }
        for command in [
            "printf '%s' 'Usage:\n--password=PLACEHOLDER'",
            "printf '%s' '--password'",
            "printf '%s' '--password' | wc -c",
            r#"print("Usage: --password=PLACEHOLDER")"#,
            "printf '%s' 'Usage: --password=PLACEHOLDER | --token=PLACEHOLDER'",
            "sudo -s",
            "sudo -u user git log -S word",
            "sudo --prompt '-S' id",
            "sudo --prompt='help -S label' -l",
            "s'ud'o --prompt 'help -S label' -l",
            "printf '%s' sudo -S",
            r#"printf '%s %s' 'Usage: --password=PLACEHOLDER' "$(pwd)""#,
            "echo 'Usage: --password=PLACEHOLDER' <(pwd)",
            "echo $(pwd) '--password=PLACEHOLDER'",
            "echo '<(sudo -S id)'",
            r#"printf '%s' ">(sudo -S id)""#,
            "printf '%s' '$(sudo -S id)'",
            "sudo apt-get -s install jq",
            "gh auth status --hostname github.com",
            "git --password-store=system",
        ] {
            assert!(!protect(command), "{command}");
        }
    }
}
