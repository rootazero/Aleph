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
        && source.excerpt.contains("Unverified")));
    assert_eq!(
        s.receipt.as_ref().unwrap().compare().unwrap(),
        super::super::experiment::Comparison::Unverified {
            baseline_mean: 10.,
            candidate_mean: 8.
        }
    );
    let source_id = s.sources[0].id.clone();
    for i in 0..s.questions.len() {
        s.contribute(Contribution::Finding {
            question_id: s.questions[i].id.clone(),
            text: "Observed values from the recorded commands".into(),
            dependencies: vec![source_id.clone()],
            counterevidence: vec![],
            classification: crate::research::state::Kind::Direct,
        })
        .unwrap();
    }
    s.report("Measurements".into()).unwrap();
    assert_eq!(s.state, crate::research::state::State::Partial);
    let measured = &s.reports[0];
    assert!(measured.private);
    assert!(measured.content.contains("Baseline mean 10"));
    assert!(measured.content.contains("Candidate mean 8"));
    assert!(measured.content.contains("No winner established"));
    s.check_export().unwrap();
    s.control(Action::ExcludeSource { id: source_id }).unwrap();
    s.control(Action::Resume).unwrap();
    s.contribute(Contribution::Finding {
        question_id: s.questions[0].id.clone(),
        text: "insufficient".into(),
        dependencies: vec![],
        counterevidence: vec![],
        classification: crate::research::state::Kind::Insufficient,
    })
    .unwrap();
    s.report("Revised".into()).unwrap();
    assert!(s.reports[0].stale);
    assert!(!s.reports[1].content.contains("## Experiment"));
}

#[test]
fn approved_inputs_must_still_match_the_observed_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input");
    std::fs::write(&path, "10").unwrap();
    let mut s = Study::new("s", "r", "compare", dir.path().to_str().unwrap(), false);
    let plan=serde_json::from_value(json!({"baseline":"cat input","candidate":"head input","cwd":dir.path(),"inputs":[path],"metric":"n","direction":"lower"})).unwrap();
    use sha2::Digest;
    s.observe("file_read","read",&json!({"success":true,"path":path,"content":"10","file_version":hex::encode(sha2::Sha256::digest(b"10"))}));
    s.contribute(Contribution::Experiment { plan }).unwrap();
    s.control(Action::ConfirmExperiment {
        id: s.decisions[0].id.clone(),
        approve: true,
    })
    .unwrap();
    s.control(Action::Resume).unwrap();
    s.reserve("one", "bash", &json!({"cmd":"cat input"}))
        .unwrap();
    s.finish_call(
        s.generation,
        "one",
        "bash",
        Some(&json!({"success":true,"exit_code":0,"stdout":"10","duration_ms":3})),
    );
    std::fs::write(&path, "11").unwrap();
    assert!(s
        .reserve("two", "bash", &json!({"cmd":"head input"}))
        .is_err());
    assert_eq!(s.budget.experiments, 1);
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
    study.reserve("first", "artifact_publish", &data).unwrap();
    study.finish_call(study.generation, "first", "artifact_publish", None);
    assert!(study.reserve("unknown", "artifact_publish", &data).is_err());
    study.publication_rolled_back("first");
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
    study.publication_rolled_back("first");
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
