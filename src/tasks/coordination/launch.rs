//! Only an attested parent invocation can issue a launch proof.
use crate::error::{AlephError, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum RunCommand {
    Workflow {
        name: String,
        team: Option<String>,
        input: String,
        args: HashMap<String, String>,
        role_mapping: HashMap<String, String>,
    },
    Control {
        id: String,
        team: Option<String>,
        action: super::child_run::Control,
    },
    Swarm {
        goal: String,
        team: Option<String>,
    },
}
impl RunCommand {
    pub(crate) fn arguments(&self) -> Result<Value> {
        match self {
            Self::Workflow {
                name,
                team,
                input,
                args,
                role_mapping,
            } => Ok(
                json!({"action":"run","name":name,"team_id":team.as_deref().unwrap_or_default(),"input":input,"args":args,"role_mapping":role_mapping}),
            ),
            Self::Control { id, team, action } => {
                Ok(json!({"control":action,"run_id":id,"team_id":team}))
            }
            Self::Swarm { goal, team } => Ok(json!({"goal":goal,"team_id":team})),
        }
    }
}
fn usage() -> AlephError {
    AlephError::invalid_input(format!(
        "Use /workflow run <name> [--input <text>] [--team <id>] or {}",
        crate::swarm::help()
    ))
}

pub(crate) fn parse_run_command(text: &str) -> Result<Option<RunCommand>> {
    let mut fields = text.split_whitespace();
    let swarm = match fields.next() {
        Some("/swarm") => true,
        Some("/workflow") => false,
        _ => return Ok(None),
    };
    let rest = text.trim_start()[if swarm { 6 } else { 9 }..].trim();
    // Plain and JSON session inputs keep the original text and named arguments.
    // Options go through the quote-aware command parser below.
    if !swarm
        && rest.split_whitespace().next() == Some("run")
        && !rest.split_whitespace().skip(2).any(|w| w.starts_with("--"))
    {
        if let Some(crate::workflow::admission::WorkflowCommand::Run { name, inputs }) =
            crate::workflow::admission::parse_command(text)?
        {
            return Ok(Some(RunCommand::Workflow {
                name,
                team: None,
                input: inputs.input,
                args: inputs.args,
                role_mapping: Default::default(),
            }));
        }
    }
    let mut chars = rest.chars().peekable();
    let mut tokens = Vec::new();
    while let Some(ch) = chars.next() {
        if ch.is_whitespace() {
            continue;
        }
        let close = match ch {
            '“' => Some('”'),
            '‘' => Some('’'),
            '"' | '\'' => Some(ch),
            _ => None,
        };
        let mut token = String::new();
        if let Some(end) = close {
            loop {
                match chars.next() {
                    Some(c) if c == end => break,
                    Some('\\') => token.push(chars.next().ok_or_else(usage)?),
                    Some(c) => token.push(c),
                    None => return Err(usage()),
                }
            }
            if chars.peek().is_some_and(|c| !c.is_whitespace()) {
                return Err(usage());
            }
        } else {
            token.push(ch);
            token.extend(chars.by_ref().take_while(|c| !c.is_whitespace()));
        }
        if token.trim().is_empty() {
            return Err(usage());
        }
        tokens.push((token, close.is_some()));
    }
    if swarm && rest.contains(['\n', '\r']) {
        return Err(usage());
    }
    if swarm
        && tokens
            .first()
            .is_some_and(|(flag, quoted)| flag == "--control" && !quoted)
    {
        use super::child_run::{BudgetDecision, Control};
        let mut args = tokens
            .iter()
            .skip(1)
            .map(|(s, _)| s.as_str())
            .collect::<Vec<_>>();
        let team = if args.len() >= 2 && args[args.len() - 2] == "--team" {
            let v = args.pop().unwrap();
            args.pop();
            Some(v.to_owned())
        } else {
            None
        };
        let Some((id, rest)) = args.split_first() else {
            return Err(usage());
        };
        let action = match rest {
            ["status"] => Control::Status,
            ["approve", token] => Control::Approve(token.to_string()),
            ["decline", token] => Control::Decline(token.to_string()),
            ["increase", rounds, dispatches] => Control::Budget(BudgetDecision::Increase {
                rounds: rounds.parse().map_err(|_| usage())?,
                dispatches: dispatches.parse().map_err(|_| usage())?,
            }),
            ["finish"] => Control::Budget(BudgetDecision::Finish),
            ["cancel"] => Control::Budget(BudgetDecision::Cancel),
            _ => return Err(usage()),
        };
        return Ok(Some(RunCommand::Control {
            id: id.to_string(),
            team,
            action,
        }));
    }
    let positional = tokens
        .first()
        .is_some_and(|(word, quoted)| !quoted && word == "run");
    let named = tokens.chunks_exact(2).any(|pair| {
        matches!(pair, [(flag, false), (action, false)] if flag == "--action" && action == "run")
    });
    if !swarm && !positional && !named {
        return Ok(None);
    }
    if rest.contains(['\n', '\r']) {
        return Err(usage());
    }
    let mut words = tokens.into_iter();
    let mut name = None;
    let mut team = None;
    let mut input = None;
    let mut run = false;
    if !swarm && positional {
        words.next();
        run = true;
    }
    if swarm || positional {
        name = words.next().map(|(name, _)| name);
    }
    while let Some((flag, quoted)) = words.next() {
        if quoted {
            return Err(usage());
        }
        let (value, quoted_value) = words
            .next()
            .filter(|(v, _)| !v.starts_with("--"))
            .ok_or_else(usage)?;
        match flag.as_str() {
            "--action" if !run && !quoted_value && value == "run" && !swarm => run = true,
            "--name" if name.is_none() && !swarm => name = Some(value),
            "--input" if input.is_none() && !swarm => input = Some(value),
            "--team" | "--team_id" if team.is_none() => team = Some(value),
            _ => return Err(usage()),
        }
    }
    if !swarm && !run {
        return Err(usage());
    }
    let name = name.filter(|v| !v.starts_with("--")).ok_or_else(usage)?;
    Ok(Some(if swarm {
        RunCommand::Swarm { goal: name, team }
    } else {
        RunCommand::Workflow {
            name,
            team,
            input: input.unwrap_or_default(),
            args: HashMap::new(),
            role_mapping: HashMap::new(),
        }
    }))
}

pub(crate) fn digest(mut value: Value) -> String {
    value.sort_all_objects();
    hex::encode(Sha256::digest(value.to_string()))
}

#[test]
fn launch_requires_original_human_command() {
    for text in [
        "example /workflow run a",
        "> /workflow run a",
        "“/workflow run a”",
        "```/workflow run a```",
        "/workflow --action status",
    ] {
        assert_eq!(parse_run_command(text).unwrap(), None)
    }
    for text in [
        "/workflow run",
        "/workflow run --team t",
        "/workflow run a --confirmed true",
        "/workflow run a --input “bad",
        "/swarm",
    ] {
        assert!(parse_run_command(text).is_err(), "{text}")
    }
    assert_eq!(
        parse_run_command("/workflow run a --input “hello 世界” --team t").unwrap(),
        parse_run_command("/workflow --action run --name a --team_id t --input \"hello 世界\"")
            .unwrap()
    );
    assert!(matches!(
        parse_run_command("/swarm “hello 世界” --team t").unwrap(),
        Some(RunCommand::Swarm { .. })
    ));
}

#[test]
fn launch_round1_requires_top_level_action() {
    for text in [
        r#"/workflow --name report --team_id team1 --input "示例 --action run 请勿执行""#,
        "/workflow --name report --team_id team1 --input “示例 --action run 请勿执行”",
        "/workflow --name report --team_id team1 --input '示例 --action run 请勿执行'",
        "/workflow --action describe --name 'example --action run here'",
        "/workflow --name report --team_id team1 '--action' run",
        "/workflow 'run' report --team team1",
    ] {
        assert_eq!(parse_run_command(text).unwrap(), None, "{text}");
    }
    let modern =
        parse_run_command("/workflow run report --team team1 --input '示例 --action run 请勿执行'")
            .unwrap();
    assert!(modern.is_some());
    assert_eq!(modern,parse_run_command("/workflow --name report --action run --team_id team1 --input '示例 --action run 请勿执行'").unwrap());
}
