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

/// A fresh prompt is created only after the preceding exchange has settled.
pub(crate) struct Prompt<F = usize> {
    pub(crate) id: String,
    pub(crate) field: F,
}

impl<F: Copy> Prompt<F> {
    fn issue(field: F) -> Self {
        Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            field,
        }
    }

    fn frame<'a>(
        &self,
        id: &str,
        answer: &'a Answer,
        value: impl FnOnce(F, &'a Answer) -> Result<&'a str, &'static str>,
    ) -> Result<Vec<u8>, &'static str> {
        if id != self.id {
            return Err(INVALID);
        }
        let line = value(self.field, answer)?;
        let mut bytes = Vec::with_capacity(line.len() + 1);
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
        Ok(bytes)
    }
}

impl Prompt {
    pub(crate) fn git(hex_len: usize) -> Result<Self, &'static str> {
        if !matches!(hex_len, 40 | 64) {
            return Err(INVALID);
        }
        Ok(Self::issue(hex_len))
    }

    pub(crate) fn encode(&self, id: &str, answer: &Answer) -> Result<Vec<u8>, &'static str> {
        let mut bytes = self.frame(id, answer, |width, answer| match answer {
            Answer::Line(line)
                if line.len() == width && line.as_bytes().iter().all(u8::is_ascii_hexdigit) =>
            {
                Ok(line)
            }
            _ => Err(INVALID),
        })?;
        bytes.make_ascii_lowercase();
        Ok(bytes)
    }
}

/// Only normalized records from the fixed Git reader can become tool output.
pub(crate) fn git_reply(data: &[u8]) -> Result<&'static str, &'static str> {
    match data {
        b"commit\n" => Ok("commit"),
        b"tree\n" => Ok("tree"),
        b"blob\n" => Ok("blob"),
        b"tag\n" => Ok("tag"),
        b"missing\n" => Ok("missing"),
        _ => Err(INVALID),
    }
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

pub(crate) fn extend_definition(definition: &mut crate::tools::service::ToolDefinition) {
    use serde_json::json;
    let Some(fields) = definition
        .input_schema
        .get_mut("properties")
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let profiles = fields
        .entry("stdin_profile")
        .or_insert_with(|| json!({"type":"string","enum":[]}));
    if let Some(values) = profiles["enum"].as_array_mut() {
        if !values.iter().any(|v| v == PROFILE) {
            values.push(json!(PROFILE));
        }
    }
    fields.insert(
        "prompt_id".into(),
        json!({"type":"string","pattern":"^[0-9a-f]{32}$"}),
    );
    fields.insert("answer".into(),json!({"type":"object","additionalProperties":false,"required":["line"],"properties":{"line":{"type":"string","pattern":"^([0-9a-fA-F]{40}|[0-9a-fA-F]{64})$"}}}));
    definition.description.push_str(" For a read-only Git object type query at the workspace root, send only stdin_profile=git_object_type. Reply with process_action=write_stdin, process_id, the latest prompt_id and answer.line containing a full object ID of the requested length. Use process_action=close_stdin with process_id to finish. Never send a command, password, key, token or login code as input. Never retry an unknown outcome.");
}

#[cfg(test)]
#[path = "bash_interaction/fixture.rs"]
mod fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn issued_prompt_round_trips_through_tool_input() {
        let prompt = Prompt::git(40).unwrap();
        let wire = json!({"process_action":"write_stdin", "process_id":1, "prompt_id":prompt.id, "answer":{"line":"1".repeat(40)}});
        assert!(Interaction::parse(wire).is_ok());
    }

    #[test]
    fn git_prompt_binds_the_question_and_the_object_format() {
        for len in [40, 64] {
            let prompt = Prompt::git(len).unwrap();
            let answer = Answer::Line("A".repeat(len));
            let data = prompt.encode(&prompt.id, &answer).unwrap();
            assert_eq!(data, format!("{}\n", "a".repeat(len)).as_bytes());
            let next = Prompt::git(len).unwrap();
            assert!(next.encode(&prompt.id, &answer).is_err());
            for bad in [
                "1".repeat(104 - len),
                "HEAD".into(),
                "g".repeat(len),
                format!("{}\nHEAD", "0".repeat(len)),
                format!("\u{feff}{}", "0".repeat(len)),
            ] {
                assert!(prompt.encode(&prompt.id, &Answer::Line(bad)).is_err());
            }
            assert!(prompt.encode(&prompt.id, &Answer::Boolean(true)).is_err());
        }
        assert!(Prompt::git(7).is_err());
    }

    #[test]
    fn git_reply_is_exactly_one_normalized_record() {
        assert_eq!(git_reply(b"tree\n"), Ok("tree"));
        for invalid in [
            b"private\n".as_slice(),
            b"tree\nblob\n",
            b"blob",
            b"tree\r\n",
        ] {
            assert!(git_reply(invalid).is_err());
        }
    }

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
