use super::*;
use crate::tasks::coordination::{run::*, store::SqliteCoordTaskStore, *};
use serde_json::json;

async fn setup(limit: u32) -> (SqliteCoordTaskStore, String) {
    setup_db(limit, rusqlite::Connection::open_in_memory().unwrap()).await
}
async fn setup_db(limit: u32, db: rusqlite::Connection) -> (SqliteCoordTaskStore, String) {
    let store = SqliteCoordTaskStore::new(db);
    store.migrate().await.unwrap();
    let spec = RunSpec {
        kind: RunKind::Swarm,
        target: RunTarget::Team {
            team_id: "t".into(),
            members: [("research".into(), "research".into())].into(),
        },
        origin: RunOrigin {
            user: "u".into(),
            session: "s".into(),
            project: None,
            reply_to: Some(json!({"channel_id":"test","conversation_id":"c","session_key":"s"})),
        },
        request_id: "request".into(),
        authorization_digest: "proof".into(),
        snapshot: json!({"launch_version":1,"budget":Budget::new(8,limit),"goal":"compare"}),
        parent_run: None,
        parent_step: None,
    };
    store
        .record_launch(&spec, LaunchAction::Prepare)
        .await
        .unwrap();
    let receipt = store.commit_run(&spec, vec![]).await.unwrap();
    (store, receipt.run_id)
}
fn add(id: &str) -> Change {
    Change::Add {
        step: id.into(),
        owner: "research".into(),
        task: "compare".into(),
        deliverable: "report".into(),
        depends_on: vec![],
    }
}
fn proposal(version: u64, changes: Vec<Change>) -> Proposal {
    Proposal {
        id: format!("p{version}"),
        version,
        changes,
        reason: "compare the supplied reports".into(),
    }
}
async fn finish(store: &SqliteCoordTaskStore, task: &CoordTask, result: &str) -> CoordTask {
    let claim = store
        .claim_scheduled_task(task, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    settle(store, &claim, result, false).await
}
async fn settle(
    store: &SqliteCoordTaskStore,
    claim: &ClaimedTask,
    result: &str,
    retry: bool,
) -> CoordTask {
    let status = if retry {
        TaskRunStatus::Failed
    } else {
        TaskRunStatus::Completed
    };
    let task_status = if retry {
        CoordTaskStatus::Pending
    } else {
        CoordTaskStatus::Completed
    };
    let outcome = ScheduledRunOutcome {
        status,
        summary: (!retry).then(|| result.to_owned()),
        error: retry.then(|| result.to_owned()),
        update: CoordTaskUpdate {
            status: Some(task_status),
            result: Some(result.into()),
            ..Default::default()
        },
    };
    assert_eq!(
        store.settle_scheduled_run(claim, outcome).await.unwrap(),
        SettlementDisposition::Applied
    );
    store.get_task(&claim.id).await.unwrap().unwrap()
}
#[tokio::test]
async fn swarm_adapts_once_to_conflicting_evidence() {
    let (store, id) = setup(4).await;
    let decision = store.next_decision().await.unwrap().unwrap();
    let p = proposal(decision.version, vec![add("a"), add("b")]);
    let v = store.apply_proposal(&id, p.clone()).await.unwrap();
    assert_eq!(store.apply_proposal(&id, p).await.unwrap(), v);
    let snapshot = store.swarm_snapshot(&id).await.unwrap();
    let mut fixed = snapshot.spec.clone();
    fixed.kind = RunKind::Workflow;
    fixed.request_id = "fixed".into();
    fixed.snapshot = json!({});
    let steps = snapshot
        .tasks
        .iter()
        .enumerate()
        .map(|(i, t)| StepDraft {
            step_id: i.to_string(),
            task: NewCoordTask {
                team_id: t.team_id.clone(),
                owner: t.owner.clone(),
                subject: t.subject.clone(),
                description: t.description.clone(),
                priority: Priority::Normal,
                blocked_by: vec![],
                metadata: json!({}),
            },
            depends_on: vec![],
        })
        .collect();
    let receipt = store.commit_run(&fixed, steps).await.unwrap();
    for (i, result) in ["yes", "no"].iter().enumerate() {
        finish(&store, &snapshot.tasks[i], result).await;
        finish(
            &store,
            &store.get_task(&receipt.task_ids[i]).await.unwrap().unwrap(),
            result,
        )
        .await;
    }
    let feedback = store.next_decision().await.unwrap().unwrap();
    assert_eq!(feedback.tasks[1].result.as_deref(), Some("no"));
    let model = ConflictModel(proposal(feedback.version, vec![add("verify")]));
    let verify = super::coordinator::ask(&model, "test", &feedback, json!(["research"]), 10)
        .await
        .unwrap();
    let verify: Proposal = serde_json::from_str(&verify.text_content()).unwrap();
    store.apply_proposal(&id, verify.clone()).await.unwrap();
    store.apply_proposal(&id, verify).await.unwrap();
    let workflow_extra = store
        .list_tasks(CoordTaskFilter::default())
        .await
        .unwrap()
        .iter()
        .filter(|t| t.metadata.get("workflow_run_id").is_some())
        .count()
        - 2;
    let swarm_extra = store.swarm_snapshot(&id).await.unwrap().tasks.len() - 2;
    assert_eq!((workflow_extra, swarm_extra), (0, 1));
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn swarm_last_credit_is_atomic() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("coord.db");
    let (store, id) = setup_db(2, rusqlite::Connection::open(&path).unwrap()).await;
    let second = SqliteCoordTaskStore::new(rusqlite::Connection::open(&path).unwrap());
    second.migrate().await.unwrap();
    let d = store.next_decision().await.unwrap().unwrap();
    store
        .apply_proposal(&id, proposal(d.version, vec![add("a"), add("b")]))
        .await
        .unwrap();
    let s = store.swarm_snapshot(&id).await.unwrap();
    let first = finish(&store, &s.tasks[0], "yes").await;
    let retry = store.retry_task(&first).await.unwrap().unwrap();
    let gate = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let start = gate.clone();
    let other = s.tasks[1].clone();
    let race = tokio::spawn(async move {
        start.wait().await;
        second
            .claim_scheduled_task(&other, ScheduledClaim::Run)
            .await
    });
    gate.wait().await;
    let a = store
        .claim_scheduled_task(&retry, ScheduledClaim::Run)
        .await;
    let b = race.await.unwrap();
    assert_ne!(a.unwrap().is_some(), b.unwrap().is_some());
    assert_eq!(
        store
            .swarm_snapshot(&id)
            .await
            .unwrap()
            .budget
            .dispatches_used,
        2
    );
}
#[tokio::test]
async fn swarm_workload_counts() {
    for (name, width, verify, retry, expected) in [
        ("single", 1, false, false, (2, 1)),
        ("parallel", 3, false, false, (2, 3)),
        ("conflict", 2, true, false, (3, 3)),
        ("retry", 1, false, true, (2, 2)),
    ] {
        let (store, id) = setup(8).await;
        let start = store.next_decision().await.unwrap().unwrap();
        let mut evidence = (0..width).map(|i| format!("task{i}")).collect::<Vec<_>>();
        store
            .apply_proposal(
                &id,
                proposal(start.version, evidence.iter().map(|s| add(s)).collect()),
            )
            .await
            .unwrap();
        assert!(store.next_decision().await.unwrap().is_none());
        let tasks = store.swarm_snapshot(&id).await.unwrap().tasks;
        for (i, task) in tasks.iter().enumerate() {
            if retry {
                let claim = store
                    .claim_scheduled_task(task, ScheduledClaim::Run)
                    .await
                    .unwrap()
                    .unwrap();
                let pending = settle(&store, &claim, "transient failure", true).await;
                finish(&store, &pending, "recovered").await;
            } else {
                finish(&store, task, if i == 0 { "yes" } else { "no" }).await;
            }
        }
        if verify {
            let d = store.next_decision().await.unwrap().unwrap();
            store
                .apply_proposal(&id, proposal(d.version, vec![add("verify")]))
                .await
                .unwrap();
            evidence.push("verify".into());
            let s = store.swarm_snapshot(&id).await.unwrap();
            finish(&store, s.tasks.last().unwrap(), "verified").await;
        }
        let d = store.next_decision().await.unwrap().unwrap();
        store
            .apply_proposal(
                &id,
                proposal(
                    d.version,
                    vec![Change::Summarize {
                        summary: "report".into(),
                        evidence,
                    }],
                ),
            )
            .await
            .unwrap();
        let result = store.swarm_snapshot(&id).await.unwrap();
        assert_eq!(result.state, "completed");
        let counts = (result.budget.rounds_used, result.budget.dispatches_used);
        println!("{name} rounds={} dispatches={}", counts.0, counts.1);
        assert_eq!(counts, expected);
    }
    assert_eq!(Budget::default(), Budget::new(8, 8));
    assert_eq!(
        Budget::default().bounded(Budget::new(2, 3)),
        Budget::new(2, 3)
    );
}
#[tokio::test]
async fn swarm_invalid_changes_rollback_and_wait_requires_source() {
    let (store, id) = setup(2).await;
    let d = store.next_decision().await.unwrap().unwrap();
    let mut cycle = add("a");
    if let Change::Add { depends_on, .. } = &mut cycle {
        depends_on.push("a".into())
    }
    let mut missing = add("missing");
    if let Change::Add { depends_on, .. } = &mut missing {
        depends_on.push("outside".into());
    }
    for changes in [
        vec![missing],
        vec![Change::Wait],
        vec![cycle],
        vec![add("a"), add("b"), add("c")],
        vec![Change::Summarize {
            summary: "done".into(),
            evidence: vec![],
        }],
    ] {
        assert!(store
            .apply_proposal(&id, proposal(d.version, changes))
            .await
            .is_err());
        let snapshot = store.swarm_snapshot(&id).await.unwrap();
        assert_eq!(snapshot.version, d.version);
        assert!(snapshot.tasks.is_empty());
    }
    store
        .apply_proposal(&id, proposal(d.version, vec![add("a"), add("b")]))
        .await
        .unwrap();
    let s = store.swarm_snapshot(&id).await.unwrap();
    let _claim = store
        .claim_scheduled_task(&s.tasks[0], ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    finish(&store, &s.tasks[1], "done").await;
    let next = store.next_decision().await.unwrap().unwrap();
    assert!(store
        .apply_proposal(&id, proposal(next.version - 1, vec![Change::Wait]))
        .await
        .is_err());
    for changes in [
        vec![Change::Withdraw { step: "a".into() }],
        vec![Change::Modify {
            step: "a".into(),
            owner: "research".into(),
            task: "changed".into(),
            deliverable: "x".into(),
            depends_on: vec![],
        }],
        vec![Change::Summarize {
            summary: "done".into(),
            evidence: vec!["b".into()],
        }],
    ] {
        assert!(store
            .apply_proposal(&id, proposal(next.version, changes))
            .await
            .is_err());
    }
    store
        .apply_proposal(&id, proposal(next.version, vec![Change::Wait]))
        .await
        .unwrap();
    assert!(store.next_decision().await.unwrap().is_none());
}
#[test]
fn swarm_and_workflow_are_independent() {
    let mut c = crate::config::types::ExecutionConfig::default();
    c.workflow_enabled = false;
    assert_eq!(c.collaboration_tool_enabled("swarm", None), Some(true));
    c.workflow_enabled = true;
    c.swarm_enabled = false;
    assert_eq!(
        c.collaboration_tool_enabled("workflow", Some("run")),
        Some(true)
    );
    assert_eq!(c.collaboration_tool_enabled("swarm", None), Some(false));
}
#[tokio::test]
async fn swarm_requires_attested_human_goal_and_pins_personal_roles() {
    use crate::{builtin_tools::swarm::launch, workflow::launch::tests::human_turn};
    let store = SqliteCoordTaskStore::new(rusqlite::Connection::open_in_memory().unwrap());
    store.migrate().await.unwrap();
    let args = json!({"goal":"compare"});
    assert!(launch(&store, None, args.clone()).await.is_err());
    assert!(
        human_turn("/swarm different", true, launch(&store, None, args.clone()))
            .await
            .is_err()
    );
    assert!(
        human_turn("compare", false, launch(&store, None, args.clone()))
            .await
            .is_err()
    );
    let launch = human_turn("/swarm compare", true, launch(&store, None, args))
        .await
        .unwrap();
    let s = store.next_decision().await.unwrap().unwrap();
    assert_eq!(launch["run_id"], s.run_id);
    assert_eq!(s.spec.snapshot["goal"], "compare");
    assert!(matches!(s.spec.target, RunTarget::Personal { .. }));
    assert!(!s.spec.snapshot["roles"].as_object().unwrap().is_empty());
}

struct ConflictModel(Proposal);
impl crate::providers::AiProvider for ConflictModel {
    fn process<'a>(
        &'a self,
        p: crate::providers::adapter::RequestPayload<'a>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = crate::error::Result<crate::providers::adapter::ProviderResponse>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            let prompt = format!("{:?}", p.messages);
            if self.0.version == 1 {
                assert_eq!(p.model.as_deref(), Some("vendor/model"));
            } else {
                assert!(prompt.contains("yes") && prompt.contains("no"));
            }
            assert!(p.tools.is_none());
            Ok(crate::providers::adapter::ProviderResponse::text_only(
                serde_json::to_string(&self.0).unwrap(),
            ))
        })
    }
    fn name(&self) -> &str {
        "test"
    }
    fn color(&self) -> &str {
        "blue"
    }
}

#[tokio::test]
async fn swarm_review_and_answer_wake_once_per_commit() {
    let (store, id) = setup(3).await;
    let decision = store.next_decision().await.unwrap().unwrap();
    store
        .apply_proposal(&id, proposal(decision.version, vec![add("report")]))
        .await
        .unwrap();
    let task = store.swarm_snapshot(&id).await.unwrap().tasks.remove(0);
    let claim = store
        .claim_scheduled_task(&task, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    let outcome = ScheduledRunOutcome {
        status: TaskRunStatus::Completed,
        summary: Some("report".into()),
        error: None,
        update: CoordTaskUpdate {
            status: Some(CoordTaskStatus::WaitingReview),
            result: Some("report".into()),
            ..Default::default()
        },
    };
    store.settle_scheduled_run(&claim, outcome).await.unwrap();
    let review = store.next_decision().await.unwrap().unwrap();
    assert!(store
        .apply_proposal(
            &id,
            proposal(
                review.version,
                vec![Change::Summarize {
                    summary: "done".into(),
                    evidence: vec!["report".into()]
                }]
            )
        )
        .await
        .is_err());
    store
        .apply_proposal(&id, proposal(review.version, vec![Change::Wait]))
        .await
        .unwrap();
    assert!(store.next_decision().await.unwrap().is_none());
    store
        .update_task(
            &task.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Completed),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let approved = store.next_decision().await.unwrap().unwrap();
    assert!(approved.version > review.version);
    store
        .apply_proposal(
            &id,
            proposal(
                approved.version,
                vec![Change::Clarify {
                    step: "choice".into(),
                    question: "Which scope?".into(),
                }],
            ),
        )
        .await
        .unwrap();
    let question = store.swarm_snapshot(&id).await.unwrap().tasks.remove(1);
    assert!(crate::workflow::clarify::is_clarify_task(&question));
    let parked = store
        .claim_scheduled_task(&question, ScheduledClaim::Clarification)
        .await
        .unwrap()
        .unwrap();
    let waiting = store.next_decision().await.unwrap().unwrap();
    store
        .apply_proposal(&id, proposal(waiting.version, vec![Change::Wait]))
        .await
        .unwrap();
    store
        .complete_claim(
            &parked,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Completed),
                result: Some("local".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    let answer = store.next_decision().await.unwrap().unwrap();
    assert_eq!(answer.tasks[1].result.as_deref(), Some("local"));
    assert!(store.next_decision().await.unwrap().is_none());
}
#[tokio::test]
async fn swarm_exhausted_decisions_stop_without_terminal_summary() {
    let (store, id) = setup(4).await;
    for n in 1..=8 {
        let d = store.next_decision().await.unwrap().unwrap();
        assert_eq!(d.budget.rounds_used, n);
        store
            .decision_failed(&id, d.version, "invalid response")
            .await
            .unwrap();
    }
    assert!(store.next_decision().await.unwrap().is_none());
    let snapshot = store.swarm_snapshot(&id).await.unwrap();
    assert_eq!(snapshot.state, "budget");
    assert!(snapshot.tasks.is_empty());
}

#[tokio::test]
async fn swarm_team_stop_invalidates_in_flight_proposal_without_refunding_round() {
    let (store, id) = setup(3).await;
    assert!(store
        .next_available_decision(false)
        .await
        .unwrap()
        .is_none());
    let first = store.next_decision().await.unwrap().unwrap();
    store.interrupt_decisions(true).await.unwrap();
    assert!(store
        .next_available_decision(false)
        .await
        .unwrap()
        .is_none());
    let resumed = store.next_decision().await.unwrap().unwrap();
    assert_eq!(resumed.version, first.version + 1);
    assert_eq!(resumed.budget.rounds_used, 2);
    assert!(store
        .apply_proposal(&id, proposal(first.version, vec![add("stale")]))
        .await
        .is_err());
    assert!(store.swarm_snapshot(&id).await.unwrap().tasks.is_empty());
}

#[tokio::test]
async fn swarm_replay_cannot_strand_later_decision() {
    let (db, id) = setup(4).await;
    let s = db.next_decision().await.unwrap().unwrap();
    let first = proposal(s.version, vec![add("one")]);
    db.apply_proposal(&id, first.clone()).await.unwrap();
    let task = db.swarm_snapshot(&id).await.unwrap().tasks.remove(0);
    finish(&db, &task, "evidence").await;
    let current = db.next_decision().await.unwrap().unwrap();
    assert!(
        db.apply_proposal(&id, first).await.is_err(),
        "historical success must not consume the current request"
    );
    db.decision_failed(&id, current.version, "old response")
        .await
        .unwrap();
    assert!(db.next_decision().await.unwrap().is_some());
}

#[tokio::test]
async fn swarm_model_preserves_wire_id() {
    let (db, _) = setup(2).await;
    let s = db.next_decision().await.unwrap().unwrap();
    let model = ConflictModel(proposal(s.version, vec![add("wire")]));
    super::coordinator::ask(&model, "vendor/model", &s, json!(["research"]), 10)
        .await
        .unwrap();
}

#[tokio::test]
async fn swarm_failed_task_can_finish_with_explicit_gaps() {
    let (db, id) = setup(2).await;
    let s = db.next_decision().await.unwrap().unwrap();
    db.apply_proposal(&id, proposal(s.version, vec![add("lost")]))
        .await
        .unwrap();
    let task = db.swarm_snapshot(&id).await.unwrap().tasks.remove(0);
    db.update_task(
        &task.id,
        CoordTaskUpdate {
            status: Some(CoordTaskStatus::Failed),
            result: Some("no source".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let s = db.next_decision().await.unwrap().unwrap();
    let change: Change = serde_json::from_value(
        json!({"action":"finish","outcome":"failed","summary":"missing report","gaps":["lost"]}),
    )
    .unwrap();
    db.apply_proposal(&id, proposal(s.version, vec![change]))
        .await
        .unwrap();
    assert_eq!(db.swarm_snapshot(&id).await.unwrap().state, "failed");
    assert!(db.next_decision().await.unwrap().is_none());
}

#[tokio::test]
async fn swarm_unreadable_parent_session_denies_spend() {
    use crate::gateway::session_store::{
        sqlite_backend::{SqliteSessionStore, SqliteSessionStoreConfig},
        SessionStore,
    };
    let tmp = tempfile::tempdir().unwrap();
    let sessions: std::sync::Arc<dyn SessionStore> = std::sync::Arc::new(
        SqliteSessionStore::new(SqliteSessionStoreConfig {
            db_path: tmp.path().join("session.db"),
            ..Default::default()
        })
        .unwrap(),
    );
    let key = crate::routing::session_key::SessionKey::main("absent");
    assert!(
        !crate::gateway::goal_budget::swarm_budget_available(&sessions, &key.to_key_string()).await
    );
}

#[tokio::test]
async fn swarm_terminal_outcomes_preserve_failure_history_and_cannot_reopen() {
    for (outcome, failed, expected) in [
        (Some(Outcome::Partial), CoordTaskStatus::Failed, "partial"),
        (
            Some(Outcome::Cancelled),
            CoordTaskStatus::Cancelled,
            "cancelled",
        ),
        (None, CoordTaskStatus::Failed, "completed"),
    ] {
        let (db, id) = setup(4).await;
        let s = db.next_decision().await.unwrap().unwrap();
        db.apply_proposal(
            &id,
            proposal(s.version, vec![add("lost"), add("replacement")]),
        )
        .await
        .unwrap();
        let tasks = db.swarm_snapshot(&id).await.unwrap().tasks;
        db.update_task(
            &tasks[0].id,
            CoordTaskUpdate {
                status: Some(failed),
                result: Some("no source".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        finish(&db, &tasks[1], "valid evidence").await;
        let s = db.next_decision().await.unwrap().unwrap();
        let summary = Change::Summarize {
            summary: "checked".into(),
            evidence: vec!["replacement".into()],
        };
        assert!(db
            .apply_proposal(&id, proposal(s.version, vec![summary.clone()]))
            .await
            .is_err());
        assert!(db
            .apply_proposal(
                &id,
                proposal(
                    s.version,
                    vec![Change::Finish {
                        outcome: Outcome::Partial,
                        summary: "missing".into(),
                        gaps: vec![]
                    }]
                )
            )
            .await
            .is_err());
        let changes = match outcome {
            Some(outcome) => vec![Change::Finish {
                outcome,
                summary: "missing".into(),
                gaps: vec!["lost".into()],
            }],
            None => vec![
                Change::Resolve {
                    step: "lost".into(),
                    replacement: "replacement".into(),
                },
                summary,
            ],
        };
        let p = proposal(s.version, changes);
        if outcome.is_some() {
            assert!(p.delivery().unwrap().contains("lost"));
        }
        let v = db.apply_proposal(&id, p.clone()).await.unwrap();
        assert_eq!(db.apply_proposal(&id, p).await.unwrap(), v);
        let final_state = db.swarm_snapshot(&id).await.unwrap();
        assert_eq!(final_state.tasks[0].status, failed);
        assert_eq!(final_state.state, expected);
        db.update_task(
            &tasks[0].id,
            CoordTaskUpdate {
                result: Some("late".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(db.next_decision().await.unwrap().is_none());
        assert_eq!(db.swarm_snapshot(&id).await.unwrap().state, expected);
    }
}

#[tokio::test]
async fn swarm_wait_transitions_only_affect_the_observed_decision() {
    let (db, id) = setup(4).await;
    let first = db.next_decision().await.unwrap().unwrap();
    db.apply_proposal(&id, proposal(first.version, vec![add("one"), add("two")]))
        .await
        .unwrap();
    let tasks = db.swarm_snapshot(&id).await.unwrap().tasks;
    finish(&db, &tasks[0], "first").await;
    let older = db.next_decision().await.unwrap().unwrap();
    finish(&db, &tasks[1], "second").await;
    let newer = db.next_decision().await.unwrap().unwrap();
    db.wait_for_budget(&id, Some(older.version)).await.unwrap();
    assert!(!db
        .wait_for_authority(&id, Some(older.version))
        .await
        .unwrap());
    let live = db.swarm_snapshot(&id).await.unwrap();
    assert_eq!(live.state, "deciding");
    assert_eq!(live.version, newer.version);
    let (response, claim) = tokio::join!(
        db.wait_for_authority(&id, Some(newer.version)),
        db.wait_for_authority(&id, None)
    );
    assert_ne!(response.unwrap(), claim.unwrap());
    assert_eq!(db.swarm_snapshot(&id).await.unwrap().state, "authority");
}
