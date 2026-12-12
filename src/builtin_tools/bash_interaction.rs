//! Typed inputs for supervised Bash jobs. Never derive Debug or Serialize on private inputs.

use serde_json::Value;

pub(crate) const PROFILE: &str = "git_object_type";
const INVALID: &str = "invalid protected Bash request";

#[derive(PartialEq, Eq)]
pub(crate) enum Interaction {
    Start,
    Answer {
        id: u64,
        prompt_id: String,
        answer: Answer,
    },
    Close {
        id: u64,
    },
    Install {
        source: String,
        package: String,
        version: String,
    },
    Login {
        account: String,
    },
    Unlock {
        purpose: String,
    },
}

#[derive(PartialEq, Eq)]
pub(crate) enum Answer {
    Choice(String),
    Boolean(bool),
    Line(String),
}

fn identifier(value: &Value) -> Result<String, &'static str> {
    value
        .as_str()
        .filter(|s| {
            s.len() <= 128
                && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._+".contains(&b))
        })
        .map(str::to_owned)
        .ok_or(INVALID)
}

impl Answer {
    fn parse(value: &Value) -> Result<Self, &'static str> {
        let fields = value.as_object().filter(|f| f.len() == 1).ok_or(INVALID)?;
        if let Some(choice) = fields.get("choice") {
            return identifier(choice).map(Self::Choice);
        }
        if let Some(b) = value["boolean"].as_bool() {
            return Ok(Self::Boolean(b));
        }
        value["line"]
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.len() < 4096
                    && !s.contains(char::is_control)
                    && !s.contains(['\u{2028}', '\u{2029}'])
            })
            .map(|s| Self::Line(s.to_owned()))
            .ok_or(INVALID)
    }
}

impl Interaction {
    pub(crate) fn parse(args: Value) -> Result<Self, &'static str> {
        let n = args.as_object().ok_or(INVALID)?.len();
        let id = || {
            args["process_id"]
                .as_u64()
                .filter(|id| *id > 0)
                .ok_or(INVALID)
        };
        match (
            n,
            args["process_action"].as_str(),
            args["native_action"].as_str(),
        ) {
            (1, None, None) if args["stdin_profile"] == PROFILE => Ok(Self::Start),
            (2, Some("close_stdin"), None) => Ok(Self::Close { id: id()? }),
            (4, Some("write_stdin"), None) => {
                let prompt_id = args["prompt_id"]
                    .as_str()
                    .filter(|p| p.len() == 32 && p.bytes().all(|b| b.is_ascii_hexdigit()))
                    .ok_or(INVALID)?;
                Ok(Self::Answer {
                    id: id()?,
                    prompt_id: prompt_id.to_owned(),
                    answer: Answer::parse(&args["answer"])?,
                })
            }
            (4, None, Some("install")) => Ok(Self::Install {
                source: identifier(&args["source"])?,
                package: identifier(&args["package"])?,
                version: identifier(&args["version"])?,
            }),
            (3, None, Some("github_login")) if args["host"] == "github.com" => Ok(Self::Login {
                account: identifier(&args["account"])?,
            }),
            (2, None, Some("unlock")) => Ok(Self::Unlock {
                purpose: identifier(&args["purpose"])?,
            }),
            _ => Err(INVALID),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_complete_typed_requests_parse() {
        let prompt = "abc1234567890abc1234567890abcdef";
        for value in [
            json!({"stdin_profile":"git_object_type"}),
            json!({"process_action":"write_stdin", "process_id":1, "prompt_id":prompt, "answer":{"line":"a".repeat(40)}}),
            json!({"process_action":"write_stdin", "process_id":1, "prompt_id":prompt, "answer":{"boolean":false}}),
            json!({"process_action":"write_stdin", "process_id":1, "prompt_id":prompt, "answer":{"choice":"first"}}),
            json!({"process_action":"close_stdin", "process_id":1}),
            json!({"native_action":"install", "package":"jq", "source":"system", "version":"1.7.1"}),
            json!({"native_action":"github_login", "account":"alice", "host":"github.com"}),
            json!({"native_action":"unlock", "purpose":"git-read"}),
        ] {
            assert!(Interaction::parse(value.clone()).is_ok());
            let mut mixed = value;
            mixed["cmd"] = json!("pwd");
            assert!(Interaction::parse(mixed).is_err());
        }
    }

    #[test]
    fn no_implicit_prompt_or_opaque_input() {
        let prompt = "abc1234567890abc1234567890abcdef";
        for answer in [
            json!("yes"),
            json!({"line":"yes\n"}),
            json!({"line":"\u{1b}"}),
            json!({"line":"a".repeat(4096)}),
            json!({"line":"yes","boolean":false}),
            json!({"password":"CANARY"}),
            json!({"boolean":"false"}),
        ] {
            assert!(Interaction::parse(json!({"process_action":"write_stdin", "process_id":1, "prompt_id":prompt, "answer":answer})).is_err());
        }
        for value in [
            json!({"process_action":"write_stdin", "process_id":1, "answer":"yes"}),
            json!({"process_action":"close_stdin", "process_id":0}),
            json!({"native_action":"github_login", "account":"alice", "host":"github.com.attacker.invalid"}),
            json!({"native_action":"install", "package":"--script", "source":"system", "version":"1"}),
            json!({"native_action":"unlock", "purpose":"../file"}),
        ] {
            assert!(Interaction::parse(value).is_err());
        }
    }
}
