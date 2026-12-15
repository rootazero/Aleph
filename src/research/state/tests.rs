use super::*;
use serde_json::json;
fn study() -> Study {
    Study::new("session", "run", "brief", "/tmp", false)
}
#[test]
fn research_late_result_only_settles() {
    let mut s = study();
    let g = s.generation;
    s.budget
        .reserve("web_fetch", &json!({"url":"https://example.org"}), 1)
        .unwrap();
    s.control(Action::Pause).unwrap();
    assert_eq!(s.state, State::Pausing);
    assert!(s.control(Action::Resume).is_err());
    assert!(!s.settle(g));
    assert_eq!(s.state, State::Paused);
    s.control(Action::Resume).unwrap();
    assert_ne!(s.generation, g);
    assert_eq!(s.budget.fetches, 1);
}
#[test]
fn verified_finding_requires_observation_and_exclusion_is_transitive() {
    let mut s = study();
    let q = s.questions[0].id.clone();
    let direct = |id: &str| Contribution::Finding {
        question_id: q.clone(),
        text: "claim".into(),
        dependencies: vec![id.into()],
        counterevidence: vec![],
        classification: Kind::Direct,
    };
    assert!(s.contribute(direct("fake")).is_err());
    s.control(Action::AddSource {
        locator: "https://example.org/".into(),
    })
    .unwrap();
    s.control(Action::Resume).unwrap();
    let id = s.sources[0].id.clone();
    assert!(s.contribute(direct(&id)).is_err());
    s.sources[0].lead_only = false;
    s.sources[0].excerpt = "text".into();
    s.contribute(direct(&id)).unwrap();
    s.contribute(Contribution::Finding {
        question_id: q,
        text: "derived".into(),
        dependencies: vec![s.findings[0].id.clone()],
        counterevidence: vec![],
        classification: Kind::Inference,
    })
    .unwrap();
    s.contribute(Contribution::Report {
        title: "summary".into(),
    })
    .unwrap();
    assert!(s.reports[0].content.contains("https://example.org/"));
    s.control(Action::ExcludeSource { id: id.clone() }).unwrap();
    s.control(Action::RestoreSource { id }).unwrap();
    assert!(s.findings.iter().all(|f| f.stale));
    assert!(s.reports[0].stale);
}
#[test]
fn contributions_cannot_approve_or_mint_evidence() {
    for value in [
        json!({"kind":"confirm_experiment","approve":true}),
        json!({"kind":"question","text":"x","excerpt":"fake"}),
    ] {
        assert!(serde_json::from_value::<Contribution>(value).is_err())
    }
}
