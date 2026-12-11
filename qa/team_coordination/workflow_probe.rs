use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as SyncMutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rusqlite::trace::{TraceEvent, TraceEventCodes};
use rusqlite::Connection;
use serde_json::{json, Value};
use tokio::sync::Mutex;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

use crate::tasks::coordination::store::SqliteCoordTaskStore;
use crate::tasks::coordination::{
    CoordTaskFilter, CoordTaskStatus, CoordTaskStore, CoordTaskUpdate, TaskMetadataUpdate,
};

#[path = "workflow_metadata.rs"]
pub mod workflow_metadata;

#[path = SETTLE_SOURCE]
mod settle;

#[allow(dead_code)]
mod select {
    use crate::tasks::coordination::{managed_by_dispatcher, CoordTask};

    pub fn is_dispatcher_managed(task: &CoordTask) -> bool {
        managed_by_dispatcher(&task.metadata)
    }
}

pub mod channel {
    use super::*;

    pub struct ChannelId(pub String);

    impl ChannelId {
        pub fn new(id: &str) -> Self {
            Self(id.to_owned())
        }
    }

    pub struct OutboundMessage {
        pub conversation: String,
        pub text: String,
    }

    impl OutboundMessage {
        pub fn text(conversation: String, text: String) -> Self {
            Self { conversation, text }
        }
    }

    #[derive(Default)]
    pub struct Recorder {
        pub fail: AtomicBool,
        pub block_next: AtomicBool,
        pub send_started: tokio::sync::Notify,
        pub resume_send: tokio::sync::Notify,
        pub messages: SyncMutex<Vec<(String, OutboundMessage)>>,
    }

    impl Recorder {
        pub fn count(&self) -> usize {
            self.messages.lock().unwrap().len()
        }

        pub async fn send(
            &self,
            channel: &ChannelId,
            message: OutboundMessage,
        ) -> Result<(), &'static str> {
            if self.block_next.swap(false, Ordering::Relaxed) {
                self.send_started.notify_one();
                self.resume_send.notified().await;
            }
            self.messages
                .lock()
                .unwrap()
                .push((channel.0.clone(), message));
            if self.fail.load(Ordering::Relaxed) {
                Err("fixture transport failure")
            } else {
                Ok(())
            }
        }
    }
}

static FALLBACKS: SyncMutex<Vec<(String, Value)>> = SyncMutex::new(Vec::new());

pub mod event_emitter {
    pub mod team_fanout {
        pub fn publish_team_event(team_id: &str, kind: &str, body: serde_json::Value) {
            assert_eq!(kind, "system");
            super::super::FALLBACKS
                .lock()
                .unwrap()
                .push((team_id.to_owned(), body));
        }
    }
}

pub struct TeamDispatcher {
    coord_store: Arc<dyn CoordTaskStore>,
    channels: Option<OnceLock<Arc<channel::Recorder>>>,
    notified_workflow_runs: Mutex<std::collections::HashSet<String>>,
}

impl TeamDispatcher {
    fn now_epoch() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }
}

async fn fixture(steps: usize, other_runs: usize, unrelated: usize) -> Arc<SqliteCoordTaskStore> {
    let store = Arc::new(SqliteCoordTaskStore::new(
        Connection::open_in_memory().unwrap(),
    ));
    store.migrate().await.unwrap();
    let handle = store.connection_handle();
    let conn = handle.lock().await;
    conn.execute(
        "WITH RECURSIVE counter(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM counter WHERE n<?1)
         INSERT INTO coord_tasks(id, subject, status, metadata, created_at)
         SELECT 'step-'||printf('%05d',n), 'Step', CASE WHEN n=?1 THEN 'pending' ELSE 'completed' END,
                '{\"workflow_run_id\":\"target\",\"managed_by\":\"dispatcher\",\"workflow_origin\":{\"channel_id\":\"test\",\"conversation_id\":\"user\"}}', n
         FROM counter",
        [steps],
    ).unwrap();
    conn.execute(
        "WITH RECURSIVE counter(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM counter WHERE n<?1)
         INSERT INTO coord_tasks(id, subject, status, metadata, created_at)
         SELECT 'other-'||n, 'Other', 'pending', json_object('workflow_run_id', 'other-'||n, 'managed_by', 'dispatcher'), 20000+n
         FROM counter WHERE n<=?1",
        [other_runs],
    ).unwrap();
    conn.execute(
        "WITH RECURSIVE counter(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM counter WHERE n<?1)
         INSERT INTO coord_tasks(id, subject, status, metadata, created_at)
         SELECT 'unrelated-'||n, 'Unrelated', 'pending', '{}', 30000+n
         FROM counter WHERE n<=?1",
        [unrelated],
    )
    .unwrap();
    store
}

fn dispatcher(store: &Arc<SqliteCoordTaskStore>) -> (Arc<TeamDispatcher>, Arc<channel::Recorder>) {
    let channel = Arc::new(channel::Recorder::default());
    let dispatcher = Arc::new(TeamDispatcher {
        coord_store: store.clone(),
        channels: Some(OnceLock::from(channel.clone())),
        notified_workflow_runs: Mutex::default(),
    });
    (dispatcher, channel)
}

async fn replay(baseline: bool) {
    let store = fixture(10_001, 0, 0).await;
    let listed = store.list_tasks(CoordTaskFilter::default()).await.unwrap();
    assert_eq!(listed.len(), 10_000);
    assert!(listed.iter().all(|task| task.status.is_settled()));
    let (sweep, channel) = dispatcher(&store);
    sweep.notify_settled_workflow_runs().await;
    let before = channel.count();
    assert_eq!(before, usize::from(baseline));
    set_status(&store, "step-10001", CoordTaskStatus::Completed).await;
    sweep.notify_settled_workflow_runs().await;
    let after = channel.count();
    assert_eq!(after, 1);
    sweep.notify_settled_workflow_runs().await;
    assert_eq!(channel.count(), after);
    let summary_steps = if baseline {
        "10000 step(s)"
    } else {
        "10001 step(s)"
    };
    assert!(channel.messages.lock().unwrap()[0]
        .1
        .text
        .contains(summary_steps));
    let restarted = dispatcher(&store);
    restarted.0.notify_settled_workflow_runs().await;
    assert_eq!(restarted.1.count(), 0);
    let notification_checks = replay_notifications().await;
    let blocked_send_deliveries = replay_reopen_while_other_send_is_blocked().await;
    let legacy_checks = replay_malformed_legacy(baseline).await;
    println!(
        "{}",
        json!({"steps": 10001, "general_list_rows": listed.len(),
        "general_list_pending": 0, "deliveries_with_pending_step": before,
        "deliveries_after_final_settlement": after, "deliveries_after_repeat_sweep": after,
        "deliveries_after_restart": restarted.1.count(), "summary_contains": summary_steps,
        "notification_checks": notification_checks, "legacy_checks": legacy_checks,
        "deliveries_after_blocked_send_and_other_run_reopen": blocked_send_deliveries})
    );
}

async fn set_status(store: &SqliteCoordTaskStore, id: &str, status: CoordTaskStatus) {
    store
        .update_task(
            id,
            CoordTaskUpdate {
                status: Some(status),
                ..Default::default()
            },
        )
        .await
        .unwrap();
}

async fn marker(store: &SqliteCoordTaskStore) -> Value {
    store
        .get_task("step-00001")
        .await
        .unwrap()
        .unwrap()
        .metadata
}

async fn replay_notifications() -> Value {
    let store = fixture(2, 0, 0).await;
    set_status(&store, "step-00002", CoordTaskStatus::Completed).await;
    let (failed, failure_channel) = dispatcher(&store);
    failure_channel.fail.store(true, Ordering::Relaxed);
    failed.notify_settled_workflow_runs().await;
    failed.notify_settled_workflow_runs().await;
    assert_eq!(failure_channel.count(), 1);
    assert!(marker(&store).await.get("workflow_notified").is_none());

    let (restart, channel) = dispatcher(&store);
    restart.notify_settled_workflow_runs().await;
    restart.notify_settled_workflow_runs().await;
    assert_eq!(channel.count(), 1);
    {
        let messages = channel.messages.lock().unwrap();
        assert_eq!(messages[0].0, "test");
        assert_eq!(messages[0].1.conversation, "user");
        assert!(messages[0].1.text.contains("2 step(s)"));
    }
    assert_eq!(marker(&store).await["workflow_notified_by"], "settle");
    assert!(store
        .get_task("step-00002")
        .await
        .unwrap()
        .unwrap()
        .metadata
        .get("workflow_notified")
        .is_none());

    let step = store.get_task("step-00002").await.unwrap().unwrap();
    assert!(store.retry_task(&step).await.unwrap().is_some());
    restart.notify_settled_workflow_runs().await;
    assert_eq!(channel.count(), 1);
    let rearmed = marker(&store).await;
    assert!(rearmed.get("workflow_notified").is_none());
    assert!(rearmed.get("workflow_notified_by").is_none());
    set_status(&store, "step-00002", CoordTaskStatus::Completed).await;
    restart.notify_settled_workflow_runs().await;
    restart.notify_settled_workflow_runs().await;
    assert_eq!(channel.count(), 2);
    assert_eq!(marker(&store).await["workflow_notified_by"], "settle");

    let cancelled = fixture(2, 0, 0).await;
    cancelled.update_task("step-00001", CoordTaskUpdate {
        metadata: Some(TaskMetadataUpdate(json!({"workflow_notified": TeamDispatcher::now_epoch(), "workflow_notified_by": "cancel"}))),
        ..Default::default()
    }).await.unwrap();
    let (sweep, cancel_channel) = dispatcher(&cancelled);
    sweep.notify_settled_workflow_runs().await;
    assert_eq!(marker(&cancelled).await["workflow_notified_by"], "cancel");
    set_status(&cancelled, "step-00002", CoordTaskStatus::Cancelled).await;
    sweep.notify_settled_workflow_runs().await;
    assert_eq!(cancel_channel.count(), 0);

    let fallback = fixture(1, 0, 0).await;
    set_status(&fallback, "step-00001", CoordTaskStatus::Completed).await;
    fallback
        .connection_handle()
        .lock()
        .await
        .execute("UPDATE coord_tasks SET team_id = 'team'", [])
        .unwrap();
    let (sweep, fallback_channel) = dispatcher(&fallback);
    fallback_channel.fail.store(true, Ordering::Relaxed);
    sweep.notify_settled_workflow_runs().await;
    sweep.notify_settled_workflow_runs().await;
    assert_eq!(fallback_channel.count(), 1);
    assert_eq!(marker(&fallback).await["workflow_notified_by"], "settle");
    assert_eq!(FALLBACKS.lock().unwrap().as_slice().len(), 1);
    let fallbacks = FALLBACKS.lock().unwrap();
    assert_eq!(fallbacks[0].0, "team");
    assert!(fallbacks[0].1["text"]
        .as_str()
        .unwrap()
        .contains("1 step(s)"));
    json!({"failure_attempts_before_restart": 1, "successful_attempts_after_restart": 1,
        "new_deliveries_after_reopen": 1, "deliveries_during_and_after_cancel": 0,
        "team_fallbacks": 1})
}

async fn replay_reopen_while_other_send_is_blocked() -> usize {
    let store = fixture(1, 1, 0).await;
    let origin = json!({"channel_id": "test", "conversation_id": "user"});
    set_status(&store, "step-00001", CoordTaskStatus::Completed).await;
    for (id, run_id) in [("step-00001", "a-ready"), ("other-1", "z-reopening")] {
        let mut patch = json!({"workflow_run_id": run_id, "workflow_origin": origin});
        if id == "other-1" {
            patch["workflow_notified"] = json!(1);
            patch["workflow_notified_by"] = json!("settle");
            set_status(&store, id, CoordTaskStatus::WaitingReview).await;
        }
        store
            .update_task(
                id,
                CoordTaskUpdate {
                    metadata: Some(TaskMetadataUpdate(patch)),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
    let (sweep, channel) = dispatcher(&store);
    channel.block_next.store(true, Ordering::Relaxed);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(sweep.notify_settled_workflow_runs(), async {
            channel.send_started.notified().await;
            set_status(&store, "other-1", CoordTaskStatus::Completed).await;
            channel.resume_send.notify_one();
        });
    })
    .await
    .expect("a-ready reached the blocked channel");
    sweep.notify_settled_workflow_runs().await;
    assert_eq!(
        channel.count(),
        2,
        "z-reopening must notify after its final settlement"
    );
    channel.count()
}

async fn insert_malformed(store: &SqliteCoordTaskStore) {
    store
        .connection_handle()
        .lock()
        .await
        .execute(
            "INSERT INTO coord_tasks (id, subject, metadata, created_at)
         VALUES ('invalid-json', 'Legacy', '{broken', 0)",
            [],
        )
        .unwrap();
}

async fn replay_malformed_legacy(baseline: bool) -> Value {
    let store = fixture(1, 129, 0).await;
    insert_malformed(&store).await;
    store
        .connection_handle()
        .lock()
        .await
        .execute_batch(
            r#"INSERT INTO coord_tasks (id, subject, status, metadata, created_at)
           VALUES ('overflow-json', 'Legacy', 'completed',
                   '{"workflow_run_id":"erroneous","managed_by":"dispatcher","other":1e999}', 1);
           UPDATE coord_tasks SET status='completed' WHERE id='other-1';"#,
        )
        .unwrap();
    let warnings_before = LEGACY_WARNINGS.load(Ordering::Relaxed);
    store.migrate().await.unwrap();
    let migration_warnings = LEGACY_WARNINGS.load(Ordering::Relaxed) - warnings_before;
    set_status(&store, "step-00001", CoordTaskStatus::Completed).await;
    let (sweep, channel) = dispatcher(&store);
    let errors_before = SWEEP_ERRORS.load(Ordering::Relaxed);
    sweep.notify_settled_workflow_runs().await;
    let sweep_errors = SWEEP_ERRORS.load(Ordering::Relaxed) - errors_before;
    assert_eq!(channel.count(), usize::from(!baseline));
    assert_eq!(migration_warnings, usize::from(!baseline));
    assert_eq!(sweep_errors, 1);
    json!({"fixture_run_ids": 131, "invalid_json_rows": 1, "migration_diagnostics": migration_warnings,
        "sweep_errors": sweep_errors, "deliveries_to_noninteractive_runs": 0,
        "deliveries_after_legacy_rows": channel.count()})
}

static LEGACY_WARNINGS: AtomicUsize = AtomicUsize::new(0);
static SWEEP_ERRORS: AtomicUsize = AtomicUsize::new(0);

struct CountWarnings;

impl<S: Subscriber> Layer<S> for CountWarnings {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let meta = event.metadata();
        if *meta.level() == Level::WARN {
            if meta.target().ends_with("::settle") && meta.fields().field("error").is_some() {
                SWEEP_ERRORS.fetch_add(1, Ordering::Relaxed);
            }
            if meta.target().ends_with("::workflow_settlement")
                && meta.fields().field("task_id").is_some()
            {
                LEGACY_WARNINGS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

static QUERIES: SyncMutex<Vec<String>> = SyncMutex::new(Vec::new());

fn capture_queries(event: TraceEvent<'_>) {
    if let TraceEvent::Stmt(statement, _) = event {
        if let Some(sql) = statement.expanded_sql() {
            QUERIES.lock().unwrap().push(sql);
        }
    }
}

async fn explain(store: &SqliteCoordTaskStore, sweep: &Arc<TeamDispatcher>) -> Value {
    let handle = store.connection_handle();
    handle
        .lock()
        .await
        .trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(capture_queries));
    sweep.notify_settled_workflow_runs().await;
    let conn = handle.lock().await;
    conn.trace_v2(TraceEventCodes::empty(), None);
    let mut queries: BTreeMap<&str, (usize, String, Vec<String>)> = BTreeMap::new();
    for sql in QUERIES.lock().unwrap().drain(..) {
        let role = if sql.trim_start().starts_with("SELECT DISTINCT") {
            "run_ids"
        } else if sql.contains("workflow_run_id") && sql.contains("FROM coord_tasks t") {
            "run_snapshot"
        } else if sql.contains("FROM coord_tasks t") {
            "general_list"
        } else {
            panic!("unexpected benchmark SQL: {sql}");
        };
        let entry = queries.entry(role).or_insert_with(|| {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let plan = stmt
                .query_map([], |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            (0, sql, plan)
        });
        entry.0 += 1;
    }
    json!(queries
        .into_iter()
        .map(|(role, (count, sql, plan))| {
            (
                role,
                json!({"calls_per_sweep": count, "sql": sql, "plan": plan}),
            )
        })
        .collect::<BTreeMap<_, _>>())
}

async fn measure(workload: &str, baseline: bool, without_index: bool) {
    let (scale, malformed) = workload
        .strip_suffix("-malformed")
        .map(|scale| (scale, true))
        .unwrap_or((workload, false));
    let (store, runs) = match scale {
        "small" => (fixture(8, 3, 100).await, 4),
        "large" => (fixture(10_001, 129, 20_000).await, 130),
        _ => panic!("unknown workload: {workload}"),
    };
    if malformed {
        insert_malformed(&store).await;
    }
    if without_index {
        store
            .connection_handle()
            .lock()
            .await
            .execute("DROP INDEX idx_coord_tasks_workflow_settlement", [])
            .unwrap();
    }
    set_status(&store, "step-00001", CoordTaskStatus::Pending).await;
    let (sweep, channel) = dispatcher(&store);
    let queries = explain(&store, &sweep).await;
    if baseline {
        assert_eq!(queries["general_list"]["calls_per_sweep"], 1);
    } else {
        assert_eq!(
            queries["run_ids"]["calls_per_sweep"],
            if runs < 128 { 1 } else { 2 }
        );
        assert_eq!(queries["run_snapshot"]["calls_per_sweep"], runs);
        for role in ["run_ids", "run_snapshot"] {
            assert_eq!(
                queries[role]["plan"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|detail| {
                        detail
                            .as_str()
                            .unwrap()
                            .contains("idx_coord_tasks_workflow_settlement")
                    }),
                !without_index,
                "{role} unexpected settlement index usage: {}",
                queries[role]["plan"]
            );
        }
    }
    for _ in 0..3 {
        sweep.notify_settled_workflow_runs().await;
    }
    let warnings_before = SWEEP_ERRORS.load(Ordering::Relaxed);
    let mut samples = Vec::new();
    for _ in 0..25 {
        let start = Instant::now();
        sweep.notify_settled_workflow_runs().await;
        samples.push(start.elapsed().as_nanos());
    }
    let failures = SWEEP_ERRORS.load(Ordering::Relaxed) - warnings_before;
    assert_eq!(
        failures,
        if baseline && malformed {
            samples.len()
        } else {
            0
        }
    );
    assert_eq!(channel.count(), 0);
    println!(
        "{}",
        json!({"ns": samples, "failures": failures, "queries": queries})
    );
}

pub async fn run() {
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(CountWarnings))
        .unwrap();
    let args: Vec<String> = std::env::args().collect();
    if args[1] == "replay" {
        replay(args[2] == "baseline").await;
    } else {
        let without_index = args.get(3).is_some_and(|arg| arg == "without-index");
        measure(&args[1], args[2] == "baseline", without_index).await;
    }
}
