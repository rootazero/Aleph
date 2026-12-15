use super::*;
use serde_json::json;
#[test]
fn model_schema_cannot_issue_control_or_mint_evidence() {
    let schema = serde_json::to_value(schemars::schema_for!(Contribution)).unwrap();
    assert!(schema.to_string().contains("finding"));
    for input in [
        json!({"kind":"confirm_experiment","id":"a","approve":true}),
        json!({"kind":"resume"}),
        json!({"kind":"question","text":"x","excerpt":"made up"}),
    ] {
        assert!(serde_json::from_value::<Contribution>(input).is_err());
    }
}
#[test]
fn observations_are_versioned_and_exclusion_survives_refetch() {
    let mut s = study();
    let observe = |s: &mut Study, text: &str| {
        s.observe(
            "file_read",
            "call",
            &json!({"success":true,"path":"/tmp/local","content":text}),
        )
    };
    observe(&mut s, "one");
    observe(&mut s, "one");
    observe(&mut s, "two");
    assert!(s.private);
    assert_eq!(s.sources.len(), 2);
    assert_ne!(s.sources[0].digest, s.sources[1].digest);
    s.control(Action::ExcludeSource {
        id: s.sources[0].id.clone(),
    })
    .unwrap();
    observe(&mut s, "three");
    assert_eq!(s.sources.len(), 2);
    assert!(s.sources.iter().all(|source| source.excluded));
}
#[test]
fn changed_document_invalidates_only_dependent_findings_and_cannot_be_recited() {
    let mut s = study();
    let read = |s: &mut Study, path: &str, text: &str| {
        s.observe(
            "file_read",
            "call",
            &json!({"success":true,"path":path,"content":text}),
        )
    };
    let q = s.questions[0].id.clone();
    let claim = |key: String| Contribution::Finding {
        question_id: q.clone(),
        text: "claim".into(),
        dependencies: vec![key],
        counterevidence: vec![],
        classification: Kind::Direct,
    };
    for path in ["/one", "/two"] {
        read(&mut s, path, "first");
        s.contribute(claim(s.sources.last().unwrap().id.clone()))
            .unwrap();
    }
    let old = s.sources[0].id.clone();
    read(&mut s, "/one", "second");
    assert!(s.findings[0].stale);
    assert!(!s.findings[1].stale);
    assert!(s.contribute(claim(old)).is_err());
    read(&mut s, "/one", "first");
    assert_eq!(s.sources.len(), 4);
    s.contribute(claim(s.sources[3].id.clone())).unwrap();
}
#[test]
fn continuing_a_partial_report_does_not_promote_it_or_export_changed_findings() {
    let mut s = study();
    let q = s.questions[0].id.clone();
    s.contribute(Contribution::Finding {
        question_id: q,
        text: "no data".into(),
        dependencies: vec![],
        counterevidence: vec![],
        classification: Kind::Insufficient,
    })
    .unwrap();
    s.report("gap".into()).unwrap();
    assert_eq!(s.state, State::Partial);
    s.control(Action::Resume).unwrap();
    s.contribute(Contribution::Question {
        text: "further work".into(),
    })
    .unwrap();
    assert!(s.reports[0].stale);
}
#[test]
fn batch_consent_binds_all_terms_and_never_approves_an_experiment() {
    let mut s = study();
    s.request("query", "first", "a");
    s.request("query", "second", "b");
    s.request("experiment", "bash", "plan");
    let decide = |ids| {
        serde_json::from_value::<Action>(
            json!({"kind":"decide_queries", "ids":ids, "approve":true}),
        )
        .unwrap()
    };
    let ids: Vec<_> = s.decisions.iter().map(|d| d.id.clone()).collect();
    assert!(s.control(decide(ids.clone())).is_err());
    assert!(s.approved_queries().is_empty());
    s.control(decide(ids[..2].to_vec())).unwrap();
    assert_eq!(s.approved_queries().len(), 2);
    assert_eq!(s.decisions[2].status, "pending");
    assert_eq!(s.state, State::AwaitingApproval);
}
#[test]
fn egress_decisions_expire_on_edit_and_denials_are_not_requeued() {
    let mut s = study();
    s.request("query", "primary", "text");
    s.request("query", "fallback", "text");
    for (i, approve) in [true, false].into_iter().enumerate() {
        s.control(Action::DecideQuery {
            id: s.decisions[i].id.clone(),
            approve,
        })
        .unwrap();
    }
    s.control(Action::Resume).unwrap();
    s.request("query", "fallback", "text");
    assert_eq!(s.decisions.len(), 2);
    assert_eq!(
        s.approved_queries(),
        vec![("primary".into(), "text".into())]
    );
    s.control(Action::AddQuestion {
        text: "changed".into(),
    })
    .unwrap();
    assert!(s.approved_queries().is_empty());
}
#[test]
fn only_the_authorized_resume_claims_a_new_run_once() {
    let mut s = study();
    assert!(s.resume_into("new", "/tmp", "owner", "wrong").is_err());
    s.owner = "owner".into();
    s.pause(false);
    s.control(Action::Resume).unwrap();
    let token = s.resume_message();
    assert!(s.resume_into("new", "/wrong", "owner", &token).is_err());
    assert!(s.resume_into("new", "/tmp", "other", &token).is_err());
    s.resume_into("new", "/tmp", "owner", &token).unwrap();
    assert_eq!(s.run_id, "new");
    assert!(
        s.private,
        "continuations use the current session transcript"
    );
    assert!(s.resume_into("again", "/tmp", "owner", &token).is_err());
}
#[test]
fn failed_launch_only_clears_the_matching_continuation() {
    let mut s = study();
    s.pause(false);
    s.control(Action::Resume).unwrap();
    let token = s.resume_message();
    s.release_resume(&token).unwrap();
    assert_eq!(s.state, State::Paused);
    s.control(Action::Resume).unwrap();
    assert!(s.release_resume(&token).is_err());
    assert_eq!(s.state, State::Running);
}
#[test]
fn restricted_search_drops_foreign_results_before_model_input() {
    let mut s = study();
    s.control(Action::SetScope {
        local_only: false,
        domains: vec!["docs.rs".into()],
    })
    .unwrap();
    let mut value = json!({"results":[{"url":"https://docs.rs/a"},{"url":"https://evildocs.rs/a"}],"answer":"outside"});
    s.filter_search(&mut value);
    assert_eq!(value["results"].as_array().unwrap().len(), 1);
    assert!(!value.to_string().contains("outside"));
}
#[test]
fn restart_never_replays_unsettled_work() {
    for dispatched in [false, true] {
        let mut s = study();
        if dispatched {
            s.reserve("read", "file_read", &json!({"path":"notes"}))
                .unwrap();
        }
        s.process = "old".into();
        s.reconcile();
        assert_eq!(s.budget.in_flight, 0);
        assert!(!s.interrupted());
        assert_eq!(s.control(Action::Resume).is_ok(), !dispatched);
    }
}
#[test]
fn source_fragment_does_not_bypass_exclusion() {
    let mut s = study();
    s.control(Action::AddSource {
        locator: "https://example.org/page#intro".into(),
    })
    .unwrap();
    s.control(Action::ExcludeSource {
        id: s.sources[0].id.clone(),
    })
    .unwrap();
    s.control(Action::Resume).unwrap();
    assert!(s
        .reserve(
            "fetch",
            "web_fetch",
            &json!({"url":"https://example.org/page"})
        )
        .is_err());
}
#[test]
fn local_only_and_domain_scope_survive_resume_and_expire_old_evidence() {
    let mut s = study();
    s.observe(
        "web_fetch",
        "c",
        &json!({"url":"https://example.org/a", "content":"text"}),
    );
    s.control(Action::SetScope {
        local_only: true,
        domains: vec![],
    })
    .unwrap();
    s.control(Action::Resume).unwrap();
    assert!(s.reserve("a", "search", &json!({"query":"abc"})).is_err());
    assert!(s
        .reserve("b", "web_fetch", &json!({"url":"https://example.org/a"}))
        .is_err());
    assert!(s
        .contribute(Contribution::Finding {
            question_id: s.questions[0].id.clone(),
            text: "claim".into(),
            dependencies: vec![s.sources[0].id.clone()],
            counterevidence: vec![],
            classification: Kind::Direct
        })
        .is_err());
    s.reserve("c", "file_read", &json!({"path":"notes"}))
        .unwrap();
    s.finish_call(s.generation, "c", "file_read", None);
    assert!(s
        .control(Action::SetScope {
            local_only: false,
            domains: vec!["example.org/other".into()]
        })
        .is_err());
    s.control(Action::SetScope {
        local_only: false,
        domains: vec!["EXAMPLE.org".into()],
    })
    .unwrap();
    s.control(Action::Resume).unwrap();
    assert!(s
        .reserve("d", "web_fetch", &json!({"url":"https://fakeexample.org/"}))
        .is_err());
    s.reserve(
        "e",
        "web_fetch",
        &json!({"url":"https://docs.example.org/"}),
    )
    .unwrap();
}
#[test]
fn edited_query_requires_new_confirmation_and_never_approves_original() {
    let mut s = study();
    s.request("query", "service", "secret");
    let id = s.decisions[0].id.clone();
    s.control(Action::EditQuery {
        id: id.clone(),
        terms: "public".into(),
    })
    .unwrap();
    assert!(s.approved_queries().is_empty());
    s.control(Action::DecideQuery { id, approve: true })
        .unwrap();
    assert_eq!(
        s.approved_queries(),
        vec![("service".into(), "public".into())]
    );
}
#[test]
fn untyped_persisted_decisions_cannot_grant_or_suppress_typed_requests() {
    let mut s = study();
    let url = "https://example.org/";
    for key in ["fetch:web_fetch", "search:alpha"] {
        s.request("query", key, url);
    }
    let mut saved = serde_json::to_value(&s).unwrap();
    for entry in saved["decisions"].as_array_mut().unwrap() {
        entry.as_object_mut().unwrap().remove("typed_destination");
        entry["status"] = "approved".into();
    }
    let mut prior: Study = serde_json::from_value(saved).unwrap();
    assert!(prior.approved_queries().is_empty());
    prior.request("query", &Destination::Fetch.key(), url);
    assert_eq!(prior.decisions.last().unwrap().status, "pending");
    prior
        .control(Action::DecideQuery {
            id: prior.decisions.last().unwrap().id.clone(),
            approve: true,
        })
        .unwrap();
    let reloaded: Study = serde_json::from_value(serde_json::to_value(&prior).unwrap()).unwrap();
    assert_eq!(
        reloaded.approved_queries(),
        [(Destination::Fetch.key(), url.into())]
    );
}
#[test]
fn search_and_fetch_are_separate_even_when_their_names_match() {
    let mut s = study();
    let url = "https://example.org";
    s.request("query", &Destination::Search("web_fetch").key(), url);
    s.request("query", &Destination::Fetch.key(), url);
    assert_eq!(s.decisions.len(), 2);
    s.control(Action::DecideQuery {
        id: s.decisions[0].id.clone(),
        approve: true,
    })
    .unwrap();
    assert_eq!(
        s.approved_queries(),
        [(Destination::Search("web_fetch").key(), url.into())]
    );
    assert_ne!(s.approved_queries()[0].0, Destination::Fetch.key());
}
#[test]
fn windows_of_one_file_version_remain_citable_together() {
    let mut s = study();
    for (call, text, version) in [
        ("1", "1 first", "one"),
        ("2", "2 last", "one"),
        ("3", "2 last", "two"),
    ] {
        s.observe(
            "file_read",
            call,
            &json!({"success":true,"path":"/tmp/example","content":text,"file_version":version}),
        );
        if call == "2" {
            assert!(s.sources.iter().all(|x| !x.superseded));
        }
    }
    assert_eq!(s.sources.len(), 3);
    assert!(s.sources[0].superseded && s.sources[1].superseded && !s.sources[2].superseded);
}

#[test]
fn follow_up_requires_the_exact_finished_study_without_reusing_consent() {
    let mut old = study();
    old.observe(
        "web_fetch",
        "call",
        &json!({"success":true,"url":"https://example.org","content":"body"}),
    );
    old.request("query", "search:test", "private");
    old.control(Action::DecideQuery {
        id: old.decisions[0].id.clone(),
        approve: true,
    })
    .unwrap();
    let mut next = Study::new("session", "new", "check again", "/tmp", true);
    next.offer_reference(&old);
    assert!(next.reference.is_none());
    old.state = State::Partial;
    next.offer_reference(&old);
    let snapshot = || serde_json::from_value::<Study>(serde_json::to_value(&old).unwrap()).unwrap();
    let mut stale = snapshot();
    stale.revision = "7".into();
    assert!(next.follow_up(stale).is_err());
    let mut other = snapshot();
    other.session_key = "other".into();
    assert!(next.follow_up(other).is_err());
    next.follow_up(snapshot()).unwrap();
    assert_eq!(next.questions[1].id, old.questions[0].id);
    assert!(next.decisions.is_empty() && next.private);
    assert!(next.follow_up(old).is_err());
}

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
