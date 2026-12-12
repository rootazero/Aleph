//! Recognizable credential transport shared by early argument protection and the sandbox floor.

use std::sync::LazyLock;

macro_rules! private_commands {
    () => { r#"(?ix) \bsshpass\b['"]?(?:[\t\x20]+-v)*[\t\x20]+['"]?-[pefd]
    | \bgh(?:\.exe)?['"]?\s+['"]?auth['"]?\s+['"]?(?:login\b|token\b|status\b[^\n;|&]*?\s['"]?(?:--show-token|-[a-z]*t)\b)
    | \bsecurity['"]?\s+['"]?find-(?:generic|internet)-password\b[^\n;|&]*?\s['"]?-[gw]\b
    | \bConvertTo-SecureString\b[^\n;|&]*?\s['"]?-AsPlainText\b
"# };
}

// Locate candidates with the shared RegexSet. Resolve ambiguous flags as shell words.
pub(crate) const PATTERN: &str = concat!(
    private_commands!(),
    r#"
    | \bsudo\b[^\n]*?-(?:-(?:stdin|askpass)\b|[a-z]*?(?-i:[SA]))
    | --password(?:-stdin)?(?:=|\s|['"]|$)
"#
);

pub(crate) fn protect(text: &str) -> bool {
    super::normalize::admission_view(text).is_none_or(|view| matches(&view))
}

fn sudo_input(args: &[String]) -> bool {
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
    let program = match words.as_slice() {
        [shell, flag, ..]
            if matches!(shell.rsplit('/').next(), Some("bash" | "sh" | "zsh"))
                && flag.ends_with('c') =>
        {
            2
        }
        _ => 0,
    };
    let literal_output = words.get(program).is_some_and(|word| {
        matches!(word.as_str(), "echo" | "printf")
            || word.starts_with("print(") && segment.trim_end().ends_with(')')
    });
    for (index, word) in words.iter().enumerate() {
        let name = word.rsplit(['/', '\\', '(']).next().unwrap_or(word);
        if name.eq_ignore_ascii_case("sudo") && sudo_input(&words[index + 1..]) {
            return true;
        }
        // A quoted script or command substitution can contain another argument list.
        if word.contains(char::is_whitespace)
            && !literal_output
            && (word.contains("sudo") || word.contains("--password"))
        {
            if depth >= 3 || argument_transport(word, depth + 1) {
                return true;
            }
        }
        if word.contains("$(") && word.contains("sudo") {
            return true;
        }
        if !literal_output {
            let flag = word.split('=').next().unwrap_or_default();
            if flag.eq_ignore_ascii_case("--password")
                || flag.eq_ignore_ascii_case("--password-stdin")
            {
                return true;
            }
        }
    }
    false
}

fn segments(line: &str) -> impl Iterator<Item = &str> {
    let mut quote = None;
    let mut escaped = false;
    line.split(move |ch| {
        if escaped {
            escaped = false;
            return false;
        }
        match ch {
            '\\' if quote != Some('\'') => escaped = true,
            '\'' | '"' if quote == Some(ch) => quote = None,
            '\'' | '"' if quote.is_none() => quote = Some(ch),
            ';' | '|' | '&' if quote.is_none() => return true,
            _ => (),
        }
        false
    })
}

pub(super) fn matches(view: &str) -> bool {
    static RULE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(PATTERN).expect("credential transport pattern"));
    static PRIVATE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(private_commands!()).expect("private commands"));
    RULE.is_match(view)
        && (PRIVATE.is_match(view)
            || view
                .lines()
                .flat_map(segments)
                .any(|segment| RULE.is_match(segment) && argument_transport(segment, 0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_private_channels_without_confusing_wrapped_arguments() {
        for command in [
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
            assert!(matches(command), "{command}");
        }
        for command in [
            "printf '%s' '--password'",
            "printf '%s' '--password' | wc -c",
            r#"print("Usage: --password=PLACEHOLDER")"#,
            "printf '%s' 'Usage: --password=PLACEHOLDER | --token=PLACEHOLDER'",
            "sudo -s",
            "sudo -u user git log -S word",
            "sudo apt-get -s install jq",
            "gh auth status --hostname github.com",
            "git --password-store=system",
        ] {
            assert!(!matches(command), "{command}");
        }
    }
}
