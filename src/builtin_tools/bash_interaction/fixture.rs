//! Test-only receiver. Its grammar is fixed here, never learned from stdout.
use super::*;
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

#[derive(Clone, Copy)]
enum Field {
    Boolean,
    Colour,
    Text,
}
impl Field {
    fn value(self, answer: &Answer) -> Result<&str, &'static str> {
        match (self, answer) {
            (Self::Boolean, Answer::Boolean(b)) => Ok(if *b { "yes" } else { "no" }),
            (Self::Colour, Answer::Choice(c)) if matches!(c.as_str(), "red" | "blue") => Ok(c),
            (Self::Text, Answer::Line(line)) if line.len() <= 128 => Ok(line),
            _ => Err(INVALID),
        }
    }
}

#[test]
fn typed_calls_drive_one_receiver_until_eof() {
    let mut child = Command::new(if cfg!(windows) { "python" } else { "python3" })
        .args(["-I", "qa/sandbox/interaction_fixture.py", "dialogue"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let next_line = || rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    let mut previous = String::new();
    for (field, label, payload, expected) in [
        (
            Field::Boolean,
            "boolean",
            json!({"boolean": false}),
            "boolean no",
        ),
        (
            Field::Colour,
            "choice red blue",
            json!({"choice": "blue"}),
            "choice blue",
        ),
        (Field::Text, "line", json!({"line": "first"}), "line first"),
        (Field::Text, "line", json!({"line": "雪"}), "line 雪"),
    ] {
        assert_eq!(next_line(), format!("prompt {label}"));
        let prompt = Prompt::issue(field);
        let call = json!({"process_action":"write_stdin", "process_id":1, "prompt_id":prompt.id, "answer":payload});
        let Interaction::Answer {
            id: 1,
            prompt_id,
            answer,
        } = Interaction::parse(call).unwrap()
        else {
            panic!()
        };
        assert!(prompt.frame(&previous, &answer, Field::value).is_err());
        assert!(prompt
            .frame(&prompt_id, &Answer::Choice("green".into()), Field::value)
            .is_err());
        input
            .write_all(&prompt.frame(&prompt_id, &answer, Field::value).unwrap())
            .unwrap();
        assert_eq!(next_line(), format!("answer {expected}"));
        previous = prompt_id;
    }
    assert_eq!(next_line(), "prompt line");
    assert!(matches!(
        Interaction::parse(json!({"process_action":"close_stdin", "process_id":1})),
        Ok(Interaction::Close { id: 1 })
    ));
    drop(input);
    assert_eq!(next_line(), "eof line");
    assert!(child.wait().unwrap().success());
    reader.join().unwrap();
    assert!(rx.try_recv().is_err());
}

#[test]
fn shell_policy_frame_boundaries() {
    assert!(TerminalFrame::parse(&"界".repeat(1366)).is_err());
    assert!(TerminalFrame::parse(&format!("{}\n", "界".repeat(1365))).is_ok());
    assert!(TerminalFrame::parse("a\nb").is_err());
    let full = "x".repeat(4096);
    assert_eq!(
        TerminalFrame::parse(&full).unwrap().as_bytes(),
        full.as_bytes()
    );
    assert!(TerminalFrame::parse(&format!("{full}\n")).is_err());
    for invalid in [
        "", "\0", "\t", "\r\n", "\n\n", "\x03", "\x1b", "\u{85}", "\u{2028}", "\u{2029}",
    ] {
        assert!(TerminalFrame::parse(invalid).is_err());
    }
}

#[test]
fn shell_policy_frame_exact_launch_and_actions() {
    assert!(terminal_commands(&[]).is_empty());
    assert_eq!(
        terminal_commands(&[TerminalAdapter::GitObjectType]),
        [GIT_COMMAND]
    );
    let start = json!({"command":"example-cli","interactive":true,"yield_ms":500});
    assert!(matches!(
        Interaction::parse(start.clone()),
        Ok(Interaction::TerminalStart {
            adapter: TerminalAdapter::DialogueFixture,
            yield_ms: Some(500)
        })
    ));
    assert!(matches!(
        Interaction::parse(json!({"cmd":GIT_COMMAND,"interactive":true})),
        Ok(Interaction::TerminalStart {
            adapter: TerminalAdapter::GitObjectType,
            ..
        })
    ));
    for (key, value) in [
        ("command", json!("example-cli && pwd")),
        ("cmd", json!("pwd")),
        ("command", json!("python")),
        ("interactive", json!(false)),
        ("stdin_profile", json!(PROFILE)),
        ("stdin_profile", json!("jsonl_inspect")),
        ("yield_ms", json!(0)),
        ("native_action", json!("unlock")),
        ("process_action", json!("list")),
    ] {
        let mut bad = start.clone();
        bad[key] = value;
        assert!(Interaction::parse(bad).is_err());
    }
    assert!(matches!(
        Interaction::parse(json!({"process_action":"interrupt","process_id":7})),
        Ok(Interaction::Interrupt { id: 7 })
    ));
    for bad in [
        json!({"process_action":"write_stdin","process_id":7,"input":"blue"}),
        json!({"process_action":"interrupt","process_id":7,"input":""}),
        json!({"process_action":"write_stdin","process_id":7,"input":"","answer":null}),
        json!({"process_action":"write_stdin","process_id":7,"input":"","record":null}),
    ] {
        assert!(Interaction::parse(bad).is_err());
    }
}

#[test]
fn shell_policy_frame_observation_and_replay() {
    let binding = TerminalBinding {
        consumer: 42,
        generation: 1,
        sequence: 1,
    };
    let mut prompts = TerminalPrompts::new(7, TerminalAdapter::DialogueFixture);
    assert!(prompts
        .update(binding, TerminalState::FixtureColour)
        .is_ok());
    let first = prompts.input_id().unwrap().to_owned();
    for with_id in [false, true] {
        let mut call = json!({"process_action":"write_stdin","process_id":7,"input":""});
        if with_id {
            call["input_id"] = json!(first);
        }
        assert!(matches!(
            Interaction::parse(call),
            Ok(Interaction::Observe { id: 7 })
        ));
        assert_eq!(prompts.input_id(), Some(first.as_str()));
    }
    let call =
        json!({"process_action":"write_stdin","process_id":7,"input":"blue\n","input_id":first});
    let Interaction::Input {
        id,
        input_id,
        frame,
    } = Interaction::parse(call).unwrap()
    else {
        panic!()
    };
    assert_eq!(frame.as_bytes(), b"blue\n");
    assert!(prompts.consume(id + 1, &input_id, binding).is_err());
    assert!(prompts.consume(id, &input_id, binding).is_ok());
    assert!(prompts.consume(id, &input_id, binding).is_err());
    assert!(prompts
        .update(binding, TerminalState::FixtureColour)
        .is_err());
    let next = TerminalBinding {
        sequence: 2,
        ..binding
    };
    prompts.update(next, TerminalState::FixtureColour).unwrap();
    assert_ne!(prompts.input_id(), Some(first.as_str()));
    assert!(prompts.consume(id, &input_id, next).is_err());
    let protected = TerminalBinding {
        sequence: 3,
        ..next
    };
    prompts.update(protected, TerminalState::Protected).unwrap();
    assert!(prompts.input_id().is_none());
    assert!(prompts.update(next, TerminalState::FixtureColour).is_err());
    assert!(prompts.input_id().is_none());
}
