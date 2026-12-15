use super::*;
use crate::research::state::{Action, Contribution};
use serde_json::json;

#[test]
fn approved_plan_executes_once_in_order_with_observed_metrics() {
    let mut s = Study::new("s", "r", "compare", "/tmp", false);
    let plan=serde_json::from_value(json!({"baseline":"printf 10","candidate":"printf 8","cwd":"/tmp","inputs":[],"metric":"n","direction":"lower"})).unwrap();
    let a = json!({"cmd":"printf 10"});
    let b = json!({"cmd":"printf 8"});
    s.contribute(Contribution::Experiment { plan }).unwrap();
    assert!(s.reserve("a", "bash", &a).is_err());
    assert_eq!(s.budget.experiments, 0);
    s.control(Action::ConfirmExperiment {
        id: s.decisions[0].id.clone(),
        approve: true,
    })
    .unwrap();
    s.control(Action::Resume).unwrap();
    assert!(s.reserve("b", "bash", &b).is_err());
    for field in [
        "allow_network",
        "background",
        "process_action",
        "extra_writable_paths",
        "timeout",
    ] {
        let mut modified = a.clone();
        modified[field] = json!(true);
        assert!(s.reserve("a", "bash", &modified).is_err(), "{field}");
    }
    for (id, args, output) in [("a", a, "10"), ("b", b, "8")] {
        if id == "b" {
            s.control(Action::AddQuestion {
                text: "check again".into(),
            })
            .unwrap();
            s.control(Action::Resume).unwrap();
            assert!(s.reserve("unconfirmed", "bash", &args).is_err());
            let plan = s.receipt.as_ref().unwrap().plan.clone();
            s.contribute(Contribution::Experiment { plan }).unwrap();
            s.control(Action::ConfirmExperiment {
                id: s.decisions.last().unwrap().id.clone(),
                approve: true,
            })
            .unwrap();
            s.control(Action::Resume).unwrap();
            assert!(s
                .reserve("replay", "bash", &json!({"cmd":"printf 10"}))
                .is_err());
        }
        s.reserve(id, "bash", &args).unwrap();
        assert!(s.reserve(id, "bash", &args).is_err());
        s.finish_call(
            s.generation,
            id,
            "bash",
            Some(&json!({"success":true,"exit_code":0,"stdout":output,"duration_ms":3})),
        );
        assert!(s.reserve(id, "bash", &args).is_err());
    }
    assert_eq!(s.budget.in_flight, 0);
    assert!(s.sources.iter().any(|source| source.private
        && source.locator.starts_with("experiment:")
        && source.excerpt.contains("Candidate")));
    assert_eq!(
        s.receipt.unwrap().compare().unwrap(),
        super::super::experiment::Comparison::Candidate
    );
}

#[test]
fn switching_mode_is_available_without_charging_or_disclosing_a_query() {
    let mut s = Study::new("s", "r", "read", "/tmp", false);
    s.reserve("change", "session_set_mode", &json!({"mode":"chat"}))
        .unwrap();
    assert!(!s.private);
    assert_eq!(s.budget.queries, 0);
    assert!(s
        .reserve("publish", "artifact_publish", &json!({"title":"private"}))
        .is_err());
}

#[test]
fn publication_is_bound_to_one_exact_current_public_report() {
    let mut study = Study::new("s", "r", "verify", "/tmp", false);
    study
        .contribute(Contribution::Finding {
            question_id: study.questions[0].id.clone(),
            text: "gap".into(),
            dependencies: vec![],
            counterevidence: vec![],
            classification: crate::research::state::Kind::Insufficient,
        })
        .unwrap();
    study.report("Evidence".into()).unwrap();
    let data = json!({"title":"Evidence", "content":study.reports[0].content});
    for (field, value) in [
        ("content", json!("modified")),
        ("title", json!("other")),
        ("figures", json!(["other"])),
        ("diagram", json!("graph TD")),
    ] {
        let mut changed = data.clone();
        changed[field] = value;
        assert!(study.reserve("x", "artifact_publish", &changed).is_err());
    }
    study.private = true;
    assert!(study.reserve("x", "artifact_publish", &data).is_err());
    study.private = false;
    study.reports[0].stale = true;
    assert!(study.reserve("x", "artifact_publish", &data).is_err());
    study.reports[0].stale = false;
    study.reserve("x", "artifact_publish", &data).unwrap();
    assert_eq!(study.budget.in_flight, 1);
    study.finish_call(
        study.generation,
        "x",
        "artifact_publish",
        Some(&json!({"artifact_id":"a"})),
    );
    assert_eq!(study.budget.in_flight, 0);
    assert!(!study.private);
    assert!(study.reserve("y", "artifact_publish", &data).is_err());
}

#[test]
fn local_read_turns_private_before_another_call_can_start() {
    let mut s = Study::new("s", "r", "read", "/tmp", false);
    s.reserve("one", "file_read", &json!({"path":"private"}))
        .unwrap();
    assert!(s.private);
    let generation = s.generation;
    s.pause(false);
    s.finish_call(
        generation,
        "one",
        "file_read",
        Some(&json!({"success":true,"path":"p","content":"late"})),
    );
    assert!(s.sources.is_empty());
    assert_eq!(s.state, State::Paused);
}
