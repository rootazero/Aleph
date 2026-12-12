//! Recognizable credential transport shared by early argument protection and the sandbox floor.

use std::sync::LazyLock;

// Stop at sudo's command operand. A wrapped command may use -S for unrelated flags.
pub(crate) const PATTERN: &str = r#"(?ix)
    \bsudo\b['"]?
      (?:[\t\x20]+['"]?-(?:(?:[a-z]*[ughpCDRTrt]|-(?:user|group|host|prompt|chdir|chroot|role|type))['"]?[\t\x20]+)?(?:'[^'\n]*'|"[^"\n]*"|[^\s;|&]+))*
      [\t\x20]+['"]?(?:--(?:stdin|askpass)\b|-[a-z]*?(?-i:[SA])[a-z]*\b)
    | \bsshpass\b['"]?(?:[\t\x20]+-v)*[\t\x20]+['"]?-[pefd]
    | \bgh(?:\.exe)?['"]?\s+['"]?auth['"]?\s+['"]?(?:login\b|token\b|status\b[^\n;|&]*?\s['"]?(?:--show-token|-[a-z]*t)\b)
    | \bsecurity['"]?\s+['"]?find-(?:generic|internet)-password\b[^\n;|&]*?\s['"]?-[gw]\b
    | \bConvertTo-SecureString\b[^\n;|&]*?\s['"]?-AsPlainText\b
    | (?:^|[\s;|&])['"]?--password(?:-stdin)?(?:=|\s|['"]|$)
"#;

pub(crate) fn protect(text: &str) -> bool {
    super::normalize::admission_view(text).is_none_or(|view| matches(&view))
}

fn matches(view: &str) -> bool {
    static RULE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(PATTERN).expect("credential transport pattern must compile")
    });
    RULE.is_match(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_private_channels_without_confusing_wrapped_arguments() {
        for command in [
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
