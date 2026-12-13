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
