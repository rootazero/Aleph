use super::*;
use crate::tasks::coordination::{run::*, store::SqliteCoordTaskStore, *};
use serde_json::json;

async fn setup(limit: u32) -> (SqliteCoordTaskStore, String) {
    setup_db(limit, rusqlite::Connection::open_in_memory().unwrap()).await
}
async fn setup_db(limit: u32, db: rusqlite::Connection) -> (SqliteCoordTaskStore, String) {
    let store = SqliteCoordTaskStore::new(db);
    store.migrate().await.unwrap();
    let id = start_team_swarm(&store, limit).await;
    (store, id)
}
async fn start_team_swarm(store: &SqliteCoordTaskStore, limit: u32) -> String {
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
    receipt.run_id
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

#[tokio::test]
async fn budget_pause_survives_restart() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let open = || rusqlite::Connection::open(file.path()).unwrap();
    let (store, id) = setup_db(8, open()).await;
    for _ in 1..8 {
        let s = store.next_decision().await.unwrap().unwrap();
        store
            .decision_failed(&id, s.version, "invalid response")
            .await
            .unwrap();
    }
    assert_eq!(
        store
            .next_decision()
            .await
            .unwrap()
            .unwrap()
            .budget
            .rounds_used,
        8
    );
    drop(store);
    let store = SqliteCoordTaskStore::new(open());
    store.migrate().await.unwrap();
    store.interrupt_decisions(false).await.unwrap();
    let s = store.swarm_snapshot(&id).await.unwrap();
    assert_eq!(s.state, "budget");
    assert_eq!(s.budget.rounds_used, 8);
    assert!(store.next_decision().await.unwrap().is_none());
    let (new_dispatches, final_notices): (u32, u32) = open()
        .query_row(
            "SELECT dispatches_used,summary IS NOT NULL FROM coord_swarm WHERE run_id=?1",
            [&id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((new_dispatches, final_notices), (0, 0));
    let increase = verified(
        &s,
        "add",
        Control::Budget(BudgetDecision::Increase {
            rounds: 1,
            dispatches: 0,
        }),
    );
    store.control_swarm(&increase).await.unwrap();
    drop(store);
    let store = SqliteCoordTaskStore::new(open());
    store.migrate().await.unwrap();
    store.control_swarm(&increase).await.unwrap();
    let resumed = store.next_decision().await.unwrap().unwrap();
    assert_eq!((resumed.budget.rounds, resumed.budget.rounds_used), (9, 9));
    assert_eq!(resumed.run_id, id);
    assert_eq!(
        store
            .control_swarm(&verified(
                &s,
                "cancel",
                Control::Budget(BudgetDecision::Cancel)
            ))
            .await
            .unwrap()["state"],
        "cancelled"
    );
}

use crate::tasks::coordination::child_run::{BudgetDecision, Control, VerifiedControl};
fn verified(s: &Snapshot, request: &str, action: Control) -> VerifiedControl {
    VerifiedControl {
        origin: s.spec.origin.clone(),
        access: s.spec.snapshot["access"].clone(),
        id: s.run_id.clone(),
        request: request.into(),
        action,
    }
}

#[tokio::test]
async fn downgrade_marker_covers_personal_swarm_and_nested_workflow() {
    use crate::{
        builtin_tools::swarm::launch,
        workflow::{launch::tests::human_turn, store::save_at, WorkflowDef, WorkflowManifest},
    };
    let db = SqliteCoordTaskStore::new(rusqlite::Connection::open_in_memory().unwrap());
    db.migrate().await.unwrap();
    human_turn(
        "/swarm compare",
        true,
        launch(&db, None, json!({"goal":"compare"})),
    )
    .await
    .unwrap();
    let s = db.next_decision().await.unwrap().unwrap();
    let mut add = add("investigate");
    if let Change::Add { owner, .. } = &mut add {
        *owner = "researcher".into();
    }
    let proposal1 = proposal(s.version, vec![add]);
    let version = db
        .apply_proposal(&s.run_id, proposal1.clone())
        .await
        .unwrap();
    assert_eq!(
        db.apply_proposal(&s.run_id, proposal1).await.unwrap(),
        version
    );
    let first = db.swarm_snapshot(&s.run_id).await.unwrap().tasks.remove(0);
    finish(&db, &first, "evidence").await;

    let files = tempfile::tempdir().unwrap();
    let def: WorkflowDef = serde_json::from_value(json!({
        "name":"fixed", "binding":"roles",
        "steps":[{"id":"work","agent":"researcher","prompt":"compare {input}"}]
    }))
    .unwrap();
    save_at(files.path(), &WorkflowManifest::from_def(&def)).unwrap();
    let next = db.next_decision().await.unwrap().unwrap();
    db.apply_proposal_at(
        &s.run_id,
        proposal(
            next.version,
            vec![Change::Workflow {
                step: "fixed1".into(),
                name: "fixed".into(),
                input: "scope".into(),
            }],
        ),
        files.path(),
    )
    .await
    .unwrap();
    let pending = db.swarm_snapshot(&s.run_id).await.unwrap();
    let preview: serde_json::Value =
        serde_json::from_str(pending.feedback.as_deref().unwrap()).unwrap();
    let token = preview["authorization"].as_str().unwrap().to_owned();
    db.control_swarm(&verified(&pending, "approved", Control::Approve(token)))
        .await
        .unwrap();
    db.advance_children(false).await.unwrap();
    let tasks = db.list_tasks(Default::default()).await.unwrap();
    assert_eq!(tasks.len(), 3);
    assert!(tasks
        .iter()
        .all(crate::teams::dispatcher::is_dispatcher_managed));
    let conn = db.connection_handle();
    let conn = conn.lock().await;
    // The original Swarm task, its wait step and the Workflow child are all hidden from older dispatchers.
    let count: i64 = conn.query_row("SELECT count(*) FROM coord_tasks WHERE json_extract(metadata,'$.managed_by')='personal_dispatcher'", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 3);
}

#[tokio::test]
async fn nested_runs_stay_in_scope_saved_workflow() {
    use crate::workflow::{store::save_at, WorkflowDef, WorkflowManifest};
    let files = tempfile::tempdir().unwrap();
    let template = |prompt: &str| {
        let def: WorkflowDef = serde_json::from_value(
            json!({"name":"fixed","steps":[{"id":"work","agent":"research","prompt":prompt}]}),
        )
        .unwrap();
        save_at(files.path(), &WorkflowManifest::from_def(&def)).unwrap();
    };
    template("original {input}");
    let (db, id) = setup(1).await;
    let mut previous = None;
    for (n, accept) in [false, true].into_iter().enumerate() {
        let d = db.next_decision().await.unwrap().unwrap();
        let change = Change::Workflow {
            step: "fixed1".into(),
            name: "fixed".into(),
            input: if accept { "scope" } else { "rejected" }.into(),
        };
        db.apply_proposal_at(&id, proposal(d.version, vec![change]), files.path())
            .await
            .unwrap();
        let s = db.swarm_snapshot(&id).await.unwrap();
        let preview: serde_json::Value =
            serde_json::from_str(s.feedback.as_deref().unwrap()).unwrap();
        let token = preview["authorization"].as_str().unwrap().to_string();
        if let Some(old) = previous.take() {
            assert_ne!(old, token);
            assert!(db
                .control_swarm(&verified(&s, "stale", Control::Approve(old)))
                .await
                .is_err());
        }
        previous = Some(token.clone());
        let mut wrong = verified(&s, "wrong", Control::Approve(token.clone()));
        wrong.origin.user = "outsider".into();
        assert!(db.control_swarm(&wrong).await.is_err());
        assert!(db
            .control_swarm(&verified(&s, "wrong", Control::Approve("stale".into())))
            .await
            .is_err());
        let control = verified(
            &s,
            &format!("decision{n}"),
            if accept {
                Control::Approve(token)
            } else {
                Control::Decline(token)
            },
        );
        db.control_swarm(&control).await.unwrap();
        db.control_swarm(&control).await.unwrap();
        if accept {
            template("changed");
        }
        db.advance_children(true).await.unwrap();
        db.advance_children(true).await.unwrap();
        if !accept {
            assert!(db.list_tasks(Default::default()).await.unwrap().is_empty())
        }
    }
    let s = db.swarm_snapshot(&id).await.unwrap();
    assert_eq!(s.tasks.len(), 1);
    let wait = &s.tasks[0];
    let t = db
        .list_tasks(Default::default())
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.id != wait.id)
        .unwrap();
    assert_eq!(t.description, "original scope");
    let binding = db.task_run(&t.id).await.unwrap().unwrap();
    assert_eq!(binding.parent_run.as_ref(), Some(&id));
    assert_eq!(binding.parent_step.as_deref(), Some("fixed1"));
    assert_eq!(binding.origin, s.spec.origin);
    db.control_task(&wait.id, TaskControl::Pause).await.unwrap();
    assert_eq!(
        db.get_task(&t.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Paused
    );
    db.control_task(&wait.id, TaskControl::Resume)
        .await
        .unwrap();
    let done = finish(&db, &db.get_task(&t.id).await.unwrap().unwrap(), "report").await;
    let retry = db.retry_task(&done).await.unwrap().unwrap();
    assert!(db
        .claim_scheduled_task(&retry, ScheduledClaim::Run)
        .await
        .unwrap()
        .is_none());
    let paused = db.swarm_snapshot(&id).await.unwrap();
    assert_eq!(paused.state, "budget");
    let increase = verified(
        &paused,
        "more",
        Control::Budget(BudgetDecision::Increase {
            rounds: 0,
            dispatches: 1,
        }),
    );
    db.control_swarm(&increase).await.unwrap();
    db.control_swarm(&increase).await.unwrap();
    finish(&db, &retry, "report").await;
    db.advance_children(true).await.unwrap();
    let after = db.swarm_snapshot(&id).await.unwrap();
    assert_eq!(
        (
            after.budget.rounds_used,
            after.budget.dispatches_used,
            after.budget.dispatches
        ),
        (2, 2, 2)
    );
    assert_eq!(after.tasks[0].status, CoordTaskStatus::Completed);
    db.wait_for_budget(&id, None).await.unwrap();
    assert_eq!(
        db.control_swarm(&verified(
            &after,
            "finish",
            Control::Budget(BudgetDecision::Finish)
        ))
        .await
        .unwrap()["state"],
        "partial"
    );
}

async fn nested_swarm(files: &std::path::Path) -> (SqliteCoordTaskStore, String, Change) {
    use crate::workflow::{store::save_at, WorkflowDef, WorkflowManifest};
    let path = files.join("coord.db");
    let def:WorkflowDef=serde_json::from_value(json!({"name":"review","steps":[{"id":"investigate","kind":{"swarm":{"rounds":20,"dispatches":20}},"prompt":"verify"}]})).unwrap();
    save_at(files, &WorkflowManifest::from_def(&def)).unwrap();
    let (db, id) = setup_db(8, rusqlite::Connection::open(&path).unwrap()).await;
    let root = db.next_decision().await.unwrap().unwrap();
    let request = Change::Workflow {
        step: "nested".into(),
        name: "review".into(),
        input: "scope".into(),
    };
    db.apply_proposal_at(&id, proposal(root.version, vec![request.clone()]), files)
        .await
        .unwrap();
    let pending = db.swarm_snapshot(&id).await.unwrap();
    let preview: serde_json::Value =
        serde_json::from_str(pending.feedback.as_deref().unwrap()).unwrap();
    db.control_swarm(&verified(
        &pending,
        "ok",
        Control::Approve(preview["authorization"].as_str().unwrap().into()),
    ))
    .await
    .unwrap();
    drop(db);
    let db = SqliteCoordTaskStore::new(rusqlite::Connection::open(path).unwrap());
    db.migrate().await.unwrap();
    for _ in 0..2 {
        db.advance_children(true).await.unwrap();
    }
    (db, id, request)
}

#[tokio::test]
async fn admin_stop_approved_workflow_nested_parent_wait() {
    let files = tempfile::tempdir().unwrap();
    let (db, root, _) = nested_swarm(files.path()).await;
    let inner = db.pending_decision(true).await.unwrap().unwrap();
    approve_pair(&db, &inner.run_id).await;
    let selected = db.ready_children().await.unwrap().remove(0);
    db.pause_source("workflow").await.unwrap();
    assert!(db.ready_children().await.unwrap().is_empty());
    try_selected_workflow(&db, &selected).await;
    db.control_run("u", &root, "resume", RunControl::Resume)
        .await
        .unwrap();
    assert_eq!(db.ready_children().await.unwrap(), vec![selected]);
    db.advance_children(true).await.unwrap();
    assert_eq!(
        db.swarm_snapshot(&inner.run_id).await.unwrap().tasks.len(),
        1
    );
}

#[tokio::test]
async fn nested_runs_stay_in_scope_charge_ancestors_and_reject_recursion() {
    let files = tempfile::tempdir().unwrap();
    let (db, id, request) = nested_swarm(files.path()).await;
    let inner = db.next_decision().await.unwrap().unwrap();
    assert_eq!((inner.budget.rounds, inner.budget.dispatches), (7, 8));
    assert_ne!(inner.run_id, id);
    assert!(db
        .apply_proposal_at(
            &inner.run_id,
            proposal(inner.version, vec![request]),
            files.path()
        )
        .await
        .is_err());
    db.apply_proposal(&inner.run_id, proposal(inner.version, vec![add("one")]))
        .await
        .unwrap();
    let assigned = db.swarm_snapshot(&inner.run_id).await.unwrap();
    finish(&db, &assigned.tasks[0], "done").await;
    let summarize = |step: &str| Change::Summarize {
        summary: "delivered".into(),
        evidence: vec![step.into()],
    };
    let next = db.next_decision().await.unwrap().unwrap();
    db.apply_proposal(
        &inner.run_id,
        proposal(next.version, vec![summarize("one")]),
    )
    .await
    .unwrap();
    db.advance_children(true).await.unwrap();
    let outer = db.next_decision().await.unwrap().unwrap();
    assert_eq!(outer.run_id, id);
    assert_eq!(outer.tasks[0].status, CoordTaskStatus::Completed);
    db.apply_proposal(&id, proposal(outer.version, vec![summarize("nested")]))
        .await
        .unwrap();
    let result = db.swarm_snapshot(&id).await.unwrap();
    assert_eq!(result.state, "completed");
    assert_eq!(
        (result.budget.rounds_used, result.budget.dispatches_used),
        (4, 1)
    );
    assert_eq!(
        db.swarm_snapshot(&inner.run_id)
            .await
            .unwrap()
            .budget
            .dispatches_used,
        1
    );
}

async fn approve_pair(db: &SqliteCoordTaskStore, id: &str) {
    let files = tempfile::tempdir().unwrap();
    let personal = matches!(
        db.swarm_snapshot(id).await.unwrap().spec.target,
        RunTarget::Personal { .. }
    );
    let agent = if personal { "researcher" } else { "research" };
    let def: crate::workflow::WorkflowDef = serde_json::from_value(json!({
        "name":"pair", "binding":"roles", "steps":[
            {"id":"a","agent":agent,"prompt":"first"},
            {"id":"b","agent":agent,"prompt":"second"}]
    }))
    .unwrap();
    crate::workflow::store::save_at(
        files.path(),
        &crate::workflow::WorkflowManifest::from_def(&def),
    )
    .unwrap();
    let d = db.next_decision().await.unwrap().unwrap();
    assert_eq!(d.run_id, id);
    db.apply_proposal_at(
        id,
        proposal(
            d.version,
            vec![Change::Workflow {
                step: "pair".into(),
                name: "pair".into(),
                input: "scope".into(),
            }],
        ),
        files.path(),
    )
    .await
    .unwrap();
    let s = db.swarm_snapshot(id).await.unwrap();
    let preview: serde_json::Value = serde_json::from_str(s.feedback.as_deref().unwrap()).unwrap();
    db.control_swarm(&verified(
        &s,
        id,
        Control::Approve(preview["authorization"].as_str().unwrap().into()),
    ))
    .await
    .unwrap();
}
async fn pair(limit: u32) -> (SqliteCoordTaskStore, Snapshot, CoordTask, CoordTask) {
    let (db, id) = setup(limit).await;
    approve_pair(&db, &id).await;
    db.advance_children(true).await.unwrap();
    let s = db.swarm_snapshot(&id).await.unwrap();
    let tasks = db.list_tasks(Default::default()).await.unwrap();
    let task = |name: &str| {
        tasks
            .iter()
            .find(|t| t.description == name)
            .unwrap()
            .clone()
    };
    (db, s, task("first"), task("second"))
}
async fn try_selected_workflow(db: &SqliteCoordTaskStore, spec: &RunSpec) {
    let snapshot = &spec.snapshot;
    let child = child_run::ChildSpec::Workflow {
        approval_version: snapshot["approval_version"].as_u64(),
        manifest: serde_json::from_value(snapshot["manifest"].clone()).unwrap(),
        input: snapshot["input"].as_str().unwrap().into(),
        budget: serde_json::from_value(snapshot["budget"].clone()).unwrap(),
    };
    assert!(db
        .start_child(
            spec.parent_run.as_ref().unwrap(),
            spec.parent_step.as_ref().unwrap(),
            child
        )
        .await
        .is_err());
    db.fail_child_start(spec, "delayed failure").await.unwrap();
}

#[tokio::test]
async fn admin_stop_approved_workflow_requires_owner_after_reopen() {
    use crate::tasks::coordination::runtime::runtime_stop_tests::{cycle, mounted};
    for personal in [false, true] {
        for source in ["tasks", "swarm", "workflow", "teams"] {
            let files = tempfile::tempdir().unwrap();
            let runtime = mounted(files.path());
            let (id, selected) = {
                let slot = runtime.swarm_store().await.unwrap();
                let db = slot.as_ref().unwrap();
                let id = if personal {
                    let launch = crate::workflow::launch::tests::human_turn(
                        "/swarm compare",
                        true,
                        crate::builtin_tools::swarm::launch(db, None, json!({"goal":"compare"})),
                    )
                    .await
                    .unwrap();
                    launch["run_id"].as_str().unwrap().to_owned()
                } else {
                    start_team_swarm(db, 8).await
                };
                approve_pair(db, &id).await;
                let selected = db.ready_children().await.unwrap().remove(0);
                db.record_launch(&selected, LaunchAction::Prepare)
                    .await
                    .unwrap();
                (id, selected)
            };
            cycle(&runtime, source).await;
            {
                let slot = runtime.swarm_store().await.unwrap();
                let db = slot.as_ref().unwrap();
                if personal && source == "teams" {
                    db.advance_children(false).await.unwrap();
                    assert_eq!(db.swarm_snapshot(&id).await.unwrap().tasks.len(), 1);
                    continue;
                }
                try_selected_workflow(db, &selected).await;
                db.advance_children(true).await.unwrap();
                assert!(db.swarm_snapshot(&id).await.unwrap().tasks.is_empty());
            }
            drop(runtime);
            let reopened = mounted(files.path());
            let slot = reopened.swarm_store().await.unwrap();
            let db = slot.as_ref().unwrap();
            let owner = &selected.origin.user;
            db.advance_children(true).await.unwrap();
            assert!(db.ready_children().await.unwrap().is_empty());
            assert_eq!(db.swarm_snapshot(&id).await.unwrap().state, "paused");
            assert!(
                db.run_records(owner, RunQuery::Run(id.clone()))
                    .await
                    .unwrap()[0]
                    .can_resume
            );
            assert!(db
                .control_run("stranger", &id, "resume", RunControl::Resume)
                .await
                .is_err());
            assert!(db.list_tasks(Default::default()).await.unwrap().is_empty());
            db.connection_handle().lock().await.execute(
                "UPDATE coord_launch_requests SET expires_at=0 WHERE request_id=?1 AND state='pending'",
                [&selected.request_id],
            ).unwrap();
            db.control_run(owner, &id, "resume", RunControl::Resume)
                .await
                .unwrap();
            assert_eq!(db.ready_children().await.unwrap(), vec![selected.clone()]);
            for _ in 0..2 {
                db.advance_children(!personal).await.unwrap();
                db.control_run(owner, &id, "resume", RunControl::Resume)
                    .await
                    .unwrap();
            }
            assert_eq!(db.list_tasks(Default::default()).await.unwrap().len(), 3);
        }
    }
}

#[tokio::test]
async fn admin_stop_approved_workflow_last_round() {
    let (db, id) = setup(8).await;
    db.connection_handle()
        .lock()
        .await
        .execute("UPDATE coord_swarm SET rounds=1", [])
        .unwrap();
    approve_pair(&db, &id).await;
    db.pause_source("workflow").await.unwrap();
    db.control_run("u", &id, "resume", RunControl::Resume)
        .await
        .unwrap();
    assert_eq!(db.swarm_snapshot(&id).await.unwrap().state, "approved");
    db.advance_children(true).await.unwrap();
    assert_eq!(db.swarm_snapshot(&id).await.unwrap().tasks.len(), 1);
}

#[tokio::test]
async fn admin_stop_approved_workflow_invalidated_while_paused() {
    let (db, id) = setup(8).await;
    approve_pair(&db, &id).await;
    db.pause_source("swarm").await.unwrap();
    db.connection_handle()
        .lock()
        .await
        .execute("UPDATE coord_children SET state='failed'", [])
        .unwrap();
    assert!(
        !db.run_records("u", RunQuery::Run(id.clone()))
            .await
            .unwrap()[0]
            .can_resume
    );
    assert!(db
        .control_run("u", &id, "resume", RunControl::Resume)
        .await
        .is_err());
    assert_eq!(db.swarm_snapshot(&id).await.unwrap().state, "paused");
    assert!(db.next_decision().await.unwrap().is_none());
    assert!(db.ready_children().await.unwrap().is_empty());
}

#[tokio::test]
async fn admin_stop_nested_workflow_only_restores_unclaimed_children() {
    let (db, parent, a, b) = pair(3).await;
    let old = db
        .claim_scheduled_task(&a, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    db.begin_dispatch(&old).await.unwrap();
    db.pause_source("workflow").await.unwrap();
    let id = &parent.run_id;
    assert_eq!(db.swarm_snapshot(id).await.unwrap().state, "paused");
    assert!(db.next_decision().await.unwrap().is_none());
    for task in [&a, &b] {
        assert_eq!(
            db.get_task(&task.id).await.unwrap().unwrap().status,
            CoordTaskStatus::Paused
        );
    }
    db.control_run("u", id, "resume", RunControl::Resume)
        .await
        .unwrap();
    assert_eq!(db.swarm_snapshot(id).await.unwrap().state, "waiting");
    assert_eq!(
        db.get_task(&b.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Pending
    );
    let unknown = db.get_task(&a.id).await.unwrap().unwrap();
    assert_eq!(unknown.status, CoordTaskStatus::Paused);
    assert!(unknown.result.unwrap().contains(old.claim_id().as_str()));
    assert!(!db.begin_dispatch(&old).await.unwrap());
}

#[tokio::test]
async fn nested_runs_stay_in_scope_pause_in_flight() {
    let (db, s, a, b) = pair(3).await;
    let wait = &s.tasks[0].id;
    db.control_task(&b.id, TaskControl::Pause).await.unwrap();
    let old = db
        .claim_scheduled_task(&a, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    db.begin_dispatch(&old).await.unwrap();
    db.control_task(wait, TaskControl::Pause).await.unwrap();
    db.control_task(wait, TaskControl::Resume).await.unwrap();
    let resumed = db.get_task(&a.id).await.unwrap().unwrap();
    assert_eq!(resumed.status, CoordTaskStatus::Pending);
    assert_eq!(
        db.get_task(&b.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Paused
    );
    assert!(!db.begin_dispatch(&old).await.unwrap());
    let fresh = db
        .claim_scheduled_task(&resumed, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(old.claim_id(), fresh.claim_id());
    assert!(db
        .claim_scheduled_task(&resumed, ScheduledClaim::Run)
        .await
        .unwrap()
        .is_none());
    let late = ScheduledRunOutcome {
        status: TaskRunStatus::Completed,
        summary: Some("old".into()),
        error: None,
        update: CoordTaskUpdate {
            status: Some(CoordTaskStatus::Completed),
            result: Some("old".into()),
            ..Default::default()
        },
    };
    assert_eq!(
        db.settle_scheduled_run(&old, late).await.unwrap(),
        SettlementDisposition::Stale
    );
    assert_eq!(
        settle(&db, &fresh, "new", false).await.result.as_deref(),
        Some("new")
    );
}
#[tokio::test]
async fn nested_runs_stay_in_scope_finish_partial_child() {
    let (db, s, a, b) = pair(1).await;
    finish(&db, &a, "first deliverable").await;
    assert!(db
        .claim_scheduled_task(&b, ScheduledClaim::Run)
        .await
        .unwrap()
        .is_none());
    let end = db
        .control_swarm(&verified(
            &s,
            "finish",
            Control::Budget(BudgetDecision::Finish),
        ))
        .await
        .unwrap();
    assert_eq!(end["state"], "partial");
    let child = a.metadata["workflow_run_id"].as_str().unwrap();
    for text in ["first deliverable", child, "\"a\"", "\"b\""] {
        assert!(end["summary"].as_str().unwrap().contains(text), "{end}")
    }
    assert_eq!(
        db.get_task(&b.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Cancelled
    );
    let status = db
        .control_swarm(&verified(&s, "check", Control::Status))
        .await
        .unwrap();
    assert_eq!(status["summary"], end["summary"]);
}
#[tokio::test]
async fn nested_runs_stay_in_scope_isolate_failed_grant() {
    let (db, id) = setup(8).await;
    approve_pair(&db, &id).await;
    let mut another = db.swarm_snapshot(&id).await.unwrap().spec;
    another.request_id = "other".into();
    db.record_launch(&another, LaunchAction::Prepare)
        .await
        .unwrap();
    let bad = db.commit_run(&another, vec![]).await.unwrap().run_id;
    approve_pair(&db, &bad).await;
    db.connection_handle().lock().await.execute("UPDATE coord_children SET spec=json_set(spec,'$.snapshot.input','changed') WHERE parent=?1",[&bad]).unwrap();
    for _ in 0..2 {
        let _ = db.advance_children(true).await;
    }
    assert_eq!(db.swarm_snapshot(&id).await.unwrap().tasks.len(), 1);
    let rejected = db.swarm_snapshot(&bad).await.unwrap();
    assert_ne!(rejected.state, "approved");
    assert!(rejected.feedback.unwrap().contains("pair"));
    assert!(rejected.tasks.is_empty());
}

#[tokio::test]
async fn nested_runs_stay_in_scope_finish_settled_children() {
    for (first_ok, second_ok) in [(true, true), (false, false), (true, false)] {
        let (db, s, a, b) = pair(3).await;
        let child = a.metadata["workflow_run_id"].as_str().unwrap();
        for (task, ok, output) in [
            (&a, first_ok, "unique-first"),
            (&b, second_ok, "unique-second"),
        ] {
            if ok {
                finish(&db, task, output).await;
            } else {
                db.update_task(
                    &task.id,
                    CoordTaskUpdate {
                        status: Some(CoordTaskStatus::Failed),
                        result: Some("error only".into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            }
        }
        db.advance_children(true).await.unwrap();
        let current = db.swarm_snapshot(&s.run_id).await.unwrap();
        assert_eq!(
            current.tasks[0].status,
            if second_ok {
                CoordTaskStatus::Completed
            } else {
                CoordTaskStatus::Failed
            }
        );
        for _ in 1..8 {
            let d = db.next_decision().await.unwrap().unwrap();
            db.decision_failed(&s.run_id, d.version, "no summary")
                .await
                .unwrap();
        }
        assert_eq!(db.swarm_snapshot(&s.run_id).await.unwrap().state, "budget");
        let end = db
            .control_swarm(&verified(
                &s,
                "finish",
                Control::Budget(BudgetDecision::Finish),
            ))
            .await
            .unwrap();
        assert_eq!(end["state"], if first_ok { "partial" } else { "failed" });
        let summary = end["summary"].as_str().unwrap();
        assert_eq!(
            summary.matches("unique-first").count(),
            usize::from(first_ok)
        );
        assert_eq!(
            summary.matches("unique-second").count(),
            usize::from(second_ok)
        );
        if first_ok && !second_ok {
            let evidence: serde_json::Value =
                serde_json::from_str(summary.split_once(": ").unwrap().1).unwrap();
            assert_eq!(evidence["results"][0]["run_id"], child);
            assert_eq!(evidence["results"][0]["step"], "a");
            assert!(evidence["gaps"]
                .as_array()
                .unwrap()
                .iter()
                .any(|g| g["run_id"] == child && g["step"] == "b" && g["status"] == "failed"));
        }
    }
}

#[tokio::test]
async fn interrupted_decision_keeps_its_model_and_rejects_stale_binding() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let open = || rusqlite::Connection::open(file.path()).unwrap();
    let (store, _) = setup_db(4, open()).await;
    let before = store.next_decision().await.unwrap().unwrap();
    assert!(store
        .bind_decision_model(&before, "alpha", "model-a")
        .await
        .unwrap());
    drop(store);
    let store = SqliteCoordTaskStore::new(open());
    store.migrate().await.unwrap();
    store.interrupt_decisions(false).await.unwrap();
    let after = store.next_decision().await.unwrap().unwrap();
    assert_eq!(after.interruptions, 1);
    assert!(after.decision_started_at.is_some());
    assert_eq!(
        after.model_binding,
        Some(("alpha".into(), "model-a".into()))
    );
    assert!(!store
        .bind_decision_model(&before, "alpha", "model-a")
        .await
        .unwrap());
    assert!(!store
        .bind_decision_model(&after, "beta", "model-b")
        .await
        .unwrap());
    assert!(store
        .bind_decision_model(&after, "alpha", "model-a")
        .await
        .unwrap());
}
