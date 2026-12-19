//! The coordination transaction owns notices. Only the scheduler drains them.
use super::{helpers::db_err, SqliteCoordTaskStore};
use crate::{
    error::{AlephError, Result},
    routing::session_key::SessionKey,
    tasks::coordination::{
        run::{RunKind, RunSpec, RunTarget},
        scheduler::TaskScheduler,
    },
    teams::messages::SqliteMessageStore,
};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunRef {
    pub run_id: String,
    pub version: u64,
    pub step_id: Option<String>,
    pub task_id: Option<String>,
}

pub(crate) struct Notice {
    reference: RunRef,
    kind: String,
    target: RunSpec,
    summary: String,
}
impl Notice {
    fn key(&self) -> String {
        format!("coord:{}", json!([self.kind, self.reference]))
    }
    fn room(&self, key: &SessionKey) -> Result<Option<&str>> {
        if let SessionKey::Task {
            task_type, task_id, ..
        } = key
        {
            if task_type == crate::teams::run_mode::TEAM_CHAT_TASK_TYPE {
                if let RunTarget::Team { team_id, .. } = &self.target.target {
                    if team_id == task_id {
                        return Ok(Some(team_id));
                    }
                }
                return Err(denied());
            }
        }
        Ok(None)
    }
    fn text(&self) -> Result<String> {
        if self.kind == "clarify" {
            let meta: crate::workflow::clarify::ClarifyTaskMeta =
                serde_json::from_str(&self.summary).map_err(db_err)?;
            return Ok(meta.rendered_prompt());
        }
        if self.kind != "approval" {
            return Ok(self.summary.clone());
        }
        let preview: serde_json::Value = serde_json::from_str(&self.summary).map_err(db_err)?;
        let token = preview["authorization"].as_str().ok_or_else(denied)?;
        let team = match &self.target.target {
            RunTarget::Team { team_id, .. } => format!(" --team {team_id}"),
            _ => String::new(),
        };
        let id = &self.reference.run_id;
        Ok(format!("申请运行已保存的工作流。请核对输入、版本和预算。\n{preview}\n/swarm --control {id} approve {token}{team}\n/swarm --control {id} decline {token}{team}"))
    }
}
impl RunRef {
    pub(crate) fn from_message_id(id: &str) -> Option<Self> {
        let (_, reference): (String, Self) =
            serde_json::from_str(id.strip_prefix("coord:")?).ok()?;
        Some(reference)
    }
}
fn denied() -> AlephError {
    AlephError::invalid_input("Run notification destination unavailable")
}

// Triggers include control, recovery and review writes made outside settlement.
// Each payload is a snapshot, so a later retry cannot change an earlier result.
pub(super) fn migrate(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction().map_err(db_err)?;
    tx.execute_batch(r#"
    CREATE TABLE IF NOT EXISTS coord_notices(
      run_id TEXT NOT NULL REFERENCES coord_runs(run_id),version INTEGER NOT NULL,
      kind TEXT NOT NULL, step_id TEXT,task_id TEXT,summary TEXT NOT NULL,
      published INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(run_id,version));
    CREATE INDEX IF NOT EXISTS coord_pending_notices ON coord_notices(published) WHERE published=0;
    CREATE TRIGGER IF NOT EXISTS coord_notice_started AFTER INSERT ON coord_runs
    WHEN json_extract(NEW.spec,'$.parent_run') IS NULL AND json_extract(NEW.spec,'$.authorization_digest')<>'' BEGIN
      INSERT INTO coord_notices(run_id,version,kind,summary) VALUES(NEW.run_id,1,'started',
        json_extract(NEW.spec,'$.kind') || ' 已启动 ' || NEW.run_id);
    END;
    CREATE VIEW IF NOT EXISTS coord_notice_steps AS
      SELECT s.*,t.result,CASE WHEN t.status='pending' AND json_type(t.metadata,'$.tolerate_failed_deps') IS NOT 'true'
        AND EXISTS(SELECT 1 FROM coord_task_dependencies d JOIN coord_tasks p ON p.id=d.depends_on
          WHERE d.task_id=s.task_id AND p.status IN ('failed','cancelled')) THEN 'unsatisfiable' ELSE t.status END AS state
      FROM coord_run_steps s LEFT JOIN coord_tasks t ON t.id=s.task_id;
    CREATE TRIGGER IF NOT EXISTS coord_notice_task AFTER UPDATE OF status ON coord_tasks
    WHEN NEW.status<>OLD.status AND EXISTS(SELECT 1 FROM coord_run_steps WHERE task_id=NEW.id) BEGIN
      INSERT INTO coord_notices(run_id,version,kind,step_id,task_id,summary)
        SELECT s.run_id,1+coalesce((SELECT max(version) FROM coord_notices WHERE run_id=s.run_id),0),
          CASE WHEN json_type(NEW.metadata,'$.clarify_delivery_pending')='integer' THEN 'clarify' ELSE NEW.status END,
          s.step_id,s.task_id,CASE WHEN json_type(NEW.metadata,'$.clarify_delivery_pending')='integer'
            THEN json_extract(NEW.metadata,'$.clarify') ELSE s.step_id || ' ' || NEW.status || char(10) || coalesce(NEW.result,NEW.subject) END
        FROM coord_run_steps s JOIN coord_runs r USING(run_id) WHERE s.task_id=NEW.id
          AND json_extract(r.spec,'$.authorization_digest')<>''
          AND NEW.status IN ('paused','waiting_review');
      INSERT INTO coord_notices(run_id,version,kind,summary)
        SELECT s.run_id,1+coalesce((SELECT max(version) FROM coord_notices WHERE run_id=s.run_id),0),'summary',
          'Workflow ' || s.run_id || char(10) || (SELECT group_concat(line,char(10)) FROM
            (SELECT step_id || ' ' || state || ' ' || coalesce(result,'') AS line FROM coord_notice_steps WHERE run_id=s.run_id ORDER BY position))
        FROM coord_run_steps s JOIN coord_runs r USING(run_id) WHERE s.task_id=NEW.id
          AND json_extract(r.spec,'$.authorization_digest')<>''
          AND json_extract(r.spec,'$.kind')='workflow' AND json_extract(r.spec,'$.parent_run') IS NULL
          AND OLD.status NOT IN ('completed','failed','cancelled','skipped')
          AND NEW.status IN ('completed','failed','cancelled','skipped')
          AND NOT EXISTS(SELECT 1 FROM coord_notice_steps v WHERE v.run_id=s.run_id AND (state IS NULL OR state NOT IN ('completed','failed','cancelled','skipped','unsatisfiable')));
    END;
    CREATE TRIGGER IF NOT EXISTS coord_notice_swarm AFTER UPDATE OF state ON coord_swarm
    WHEN NEW.state<>OLD.state AND NEW.state IN ('authority','budget','approval','completed','partial','failed','cancelled') BEGIN
      INSERT INTO coord_notices(run_id,version,kind,summary)
      SELECT NEW.run_id,1+coalesce((SELECT max(version) FROM coord_notices WHERE run_id=NEW.run_id),0),
        CASE WHEN NEW.state IN ('authority','budget','approval') THEN NEW.state ELSE 'summary' END,
        CASE NEW.state WHEN 'authority' THEN 'Swarm 已暂停，协调者或执行者的授权已变更。'
          WHEN 'budget' THEN 'Swarm 已暂停，等待预算。' WHEN 'approval' THEN NEW.feedback ELSE coalesce(NEW.summary,NEW.state) END
      FROM coord_runs WHERE run_id=NEW.run_id AND (json_extract(spec,'$.parent_run') IS NULL OR NEW.state IN ('authority','budget','approval'));
    END;
    "#).map_err(db_err)?;
    // A pre-outbox database has no edge left to fire for settled runs or
    // already parked questions. Never synthesize a second launch or replay
    // an older sender's acknowledgement. Preserve all published receipts.
    tx.execute_batch(r#"
    INSERT INTO coord_notices(run_id,version,kind,summary)
      SELECT r.run_id,1,'summary','Workflow ' || r.run_id || char(10) ||
        (SELECT group_concat(line,char(10)) FROM
          (SELECT step_id || ' ' || state || ' ' || coalesce(result,'') AS line
           FROM coord_notice_steps WHERE run_id=r.run_id ORDER BY position))
      FROM coord_runs r
      WHERE json_extract(r.spec,'$.kind')='workflow'
        AND json_extract(r.spec,'$.authorization_digest')<>''
        AND json_extract(r.spec,'$.parent_run') IS NULL
        AND NOT EXISTS(SELECT 1 FROM coord_notices n WHERE n.run_id=r.run_id)
        AND EXISTS(SELECT 1 FROM coord_run_steps s WHERE s.run_id=r.run_id)
        AND NOT EXISTS(SELECT 1 FROM coord_notice_steps v LEFT JOIN coord_tasks t ON t.id=v.task_id
          WHERE v.run_id=r.run_id AND (v.state IS NULL OR v.state NOT IN ('completed','failed','cancelled','skipped','unsatisfiable')
            OR json_type(t.metadata,'$.workflow_notified') IS NOT NULL));
    INSERT INTO coord_notices(run_id,version,kind,step_id,task_id,summary)
      SELECT s.run_id, coalesce((SELECT max(version) FROM coord_notices n WHERE n.run_id=s.run_id),0)
             + row_number() OVER (PARTITION BY s.run_id ORDER BY s.position),
             'clarify',s.step_id,s.task_id,json_extract(t.metadata,'$.clarify')
      FROM coord_run_steps s JOIN coord_runs r USING(run_id) JOIN coord_tasks t ON t.id=s.task_id
      WHERE t.status='paused' AND json_extract(r.spec,'$.authorization_digest')<>''
        AND json_type(t.metadata,'$.clarify')='object'
        AND json_type(t.metadata,'$.clarify_delivery_pending')='integer'
        AND json_extract(t.metadata,'$.clarify_delivered_at') IS NULL
        AND NOT EXISTS(SELECT 1 FROM coord_notices n WHERE n.run_id=s.run_id AND n.task_id=s.task_id AND n.kind='clarify');
    "#).map_err(db_err)?;
    tx.commit().map_err(db_err)
}

impl SqliteCoordTaskStore {
    async fn pending_notices(&self) -> Result<Vec<Notice>> {
        let db = self.conn.lock().await;
        let mut stmt=db.prepare("SELECT n.run_id,n.version,n.step_id,n.task_id,n.kind,r.spec,n.summary FROM coord_notices n JOIN coord_runs r USING(run_id) WHERE n.published=0 ORDER BY n.rowid").map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    RunRef {
                        run_id: r.get(0)?,
                        version: r.get(1)?,
                        step_id: r.get(2)?,
                        task_id: r.get(3)?,
                    },
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })
            .map_err(db_err)?;
        rows.map(|row| {
            let (reference, kind, spec, summary) = row.map_err(db_err)?;
            Ok(Notice {
                reference,
                kind,
                target: serde_json::from_str(&spec).map_err(db_err)?,
                summary,
            })
        })
        .collect()
    }
    async fn mark_published(&self, n: &Notice) -> Result<()> {
        self.conn
            .lock()
            .await
            .execute(
                "UPDATE coord_notices SET published=1 WHERE run_id=?1 AND version=?2",
                params![n.reference.run_id, n.reference.version],
            )
            .map_err(db_err)?;
        Ok(())
    }
}

impl TaskScheduler {
    pub(super) async fn deliver(&self, notice: &Notice) -> Result<()> {
        let runtime = self
            .runtime
            .get()
            .and_then(|r| r.upgrade())
            .ok_or_else(denied)?;
        let spec = &notice.target;
        let key = SessionKey::from_key_string(&spec.origin.session)
            .filter(|k| k.to_key_string() == spec.origin.session)
            .ok_or_else(denied)?;
        let room = notice.room(&key)?;
        match &spec.target {
            RunTarget::Personal { .. } => {
                self.personal_authority(spec).await?;
            }
            RunTarget::Team { team_id, .. } => {
                self.origin_authority(spec, &key).await?;
                if room.is_some() || notice.kind != "authority" {
                    if !runtime.member_dispatch_available() {
                        return Err(denied());
                    }
                    let teams = self.team_store.as_ref().ok_or_else(denied)?;
                    let team = teams.get_team(team_id).await?.ok_or_else(denied)?;
                    if team.status != crate::teams::TeamStatus::Active
                        || !crate::gateway::visibility::owner_and_scope_visible_to(
                            team.owner_user_id.as_deref(),
                            team.scope_id.as_deref(),
                            &spec.origin.user,
                        )
                    {
                        return Err(denied());
                    }
                    // A changed roster is itself a reason to pause. Only the fixed,
                    // redacted authority notice may cross that change.
                    if notice.kind != "authority" {
                        let mut members = teams.get_members(team_id).await?;
                        members.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
                        if spec.snapshot["access"]["roster"]
                            != crate::tasks::coordination::launch::digest(json!([team, members]))
                        {
                            return Err(denied());
                        }
                    }
                }
            }
        }
        let id = notice.key();
        let mut text = notice.text()?;
        if let Some(team) = room {
            SqliteMessageStore::deferred(&runtime)
                .persist_run_notice(team, &id, &text)
                .await?;
            crate::gateway::event_emitter::team_fanout::publish_team_event_on(
                &runtime.bus,
                team,
                "system",
                json!({"message_id":id,"run_ref":notice.reference,"text":text}),
            );
            return Ok(());
        }
        let route = spec
            .origin
            .reply_to
            .as_ref()
            .filter(|r| r["session_key"] == spec.origin.session)
            .and_then(|r| Some((r["channel_id"].as_str()?, r["conversation_id"].as_str()?)))
            .filter(|(channel, _)| {
                !channel.is_empty() && !channel.starts_with("gui:") && notice.kind != "authority"
            });
        let mut metadata =
            json!({"notice_id":id,"run_ref":notice.reference,"notice_kind":notice.kind});
        if spec.kind == RunKind::Swarm {
            metadata["swarm_run_id"] = json!(notice.reference.run_id);
        }
        if route.is_some() {
            metadata["external_delivery"] = json!("unknown");
            text.push_str("\n外部渠道送达状态未知");
        }
        let sessions = self.context.session_store();
        let inserted = sessions
            .append_notice_once(
                &key,
                crate::gateway::session_store::types::MessageRecord {
                    id,
                    role: "assistant".into(),
                    content: text,
                    timestamp: chrono::Utc::now().timestamp_millis(),
                    metadata: Some(metadata),
                    input_tokens: 0,
                    output_tokens: 0,
                    tool_call_id: None,
                    tool_name: None,
                },
            )
            .await
            .map_err(db_err)?;
        runtime
            .bus
            .publish_frame(&crate::gateway::events::GatewayEventFrame::SessionUpdated {
                session_key: spec.origin.session.clone(),
                origin_channel: None,
                origin_run_id: Some(notice.reference.run_id.clone()),
            })
            .map_err(db_err)?;
        // An interrupted send has unknown outcome. Never resend it after local persistence.
        if inserted {
            if let (Some((channel, conversation)), Some(channels)) =
                (route, self.channels.as_ref().and_then(|c| c.get()))
            {
                use crate::gateway::channel::{ChannelId, OutboundMessage};
                if let Err(error) = channels
                    .send(
                        &ChannelId::new(channel),
                        OutboundMessage::text(conversation.to_owned(), notice.text()?),
                    )
                    .await
                {
                    tracing::warn!(%error,"External run notification unconfirmed");
                }
            }
        }
        Ok(())
    }
    pub(crate) async fn deliver_pending_notices(&self) -> Result<()> {
        let Some(runtime) = self.runtime.get().and_then(|r| r.upgrade()) else {
            return Ok(());
        };
        let guard = runtime.store(None).await?;
        let store = guard.as_ref().ok_or_else(denied)?;
        for notice in store.pending_notices().await? {
            if !(match notice.target.kind {
                RunKind::Swarm => runtime.swarm_available(),
                RunKind::Workflow => runtime.workflow_available(),
            }) {
                continue;
            }
            use crate::tasks::coordination::{CoordTaskStore, CoordTaskUpdate, TaskMetadataUpdate};
            let clarify = if notice.kind == "clarify" {
                let id = notice.reference.task_id.as_deref().ok_or_else(denied)?;
                let Some(task) = store.get_task(id).await?.filter(|t| {
                    crate::workflow::clarify::clarify_delivery_pending_at(&t.metadata).is_some()
                }) else {
                    store.mark_published(&notice).await?;
                    continue;
                };
                Some(task)
            } else {
                None
            };
            match self.deliver(&notice).await {
                Ok(()) => {
                    if let Some(task) = clarify {
                        store
                            .complete_claim(
                                &task,
                                CoordTaskUpdate {
                                    metadata: Some(TaskMetadataUpdate(json!({
                                        crate::workflow::clarify::CLARIFY_DELIVERED_AT_KEY:Self::now_epoch(),
                                        crate::workflow::CLARIFY_DELIVERY_PENDING_KEY:null
                                    }))),
                                    ..Default::default()
                                },
                            )
                            .await?;
                    }
                    store.mark_published(&notice).await?;
                }
                Err(error) => {
                    tracing::warn!(%error,run_id=%notice.reference.run_id,"Run notice pending retry")
                }
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::super::{tests::run_graph::request, SqliteCoordTaskStore};
    use crate::{
        routing::session_key::SessionKey, tasks::coordination::CoordTaskStore,
        teams::messages::SqliteMessageStore,
    };
    use rusqlite::Connection;

    #[tokio::test]
    async fn workflow_questions_require_a_published_notice_in_the_exact_origin() {
        use crate::tasks::coordination::ScheduledClaim;
        let db = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        db.migrate().await.unwrap();
        let (spec, mut steps) = request("team", "ask");
        let mut step = steps.pop().unwrap();
        step.task.owner = Some(crate::workflow::clarify::CLARIFY_OWNER.into());
        step.task.metadata =
            serde_json::json!({"managed_by":"dispatcher", "clarify":{"question":"Which?"}});
        let receipt = db.commit_run(&spec, vec![step]).await.unwrap();
        let task = db.get_task(&receipt.task_ids[0]).await.unwrap().unwrap();
        db.claim_scheduled_task(&task, ScheduledClaim::Clarification)
            .await
            .unwrap()
            .unwrap();
        assert!(db
            .workflow_questions("user", "session", None)
            .await
            .unwrap()
            .is_empty());
        let question = db
            .pending_notices()
            .await
            .unwrap()
            .into_iter()
            .find(|n| n.kind == "clarify")
            .unwrap();
        db.mark_published(&question).await.unwrap();
        assert!(db
            .workflow_questions("other", "session", None)
            .await
            .unwrap()
            .is_empty());
        assert!(db
            .workflow_questions("user", "another", None)
            .await
            .unwrap()
            .is_empty());
        let found = db
            .workflow_questions("user", "session", None)
            .await
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1.id, task.id);
    }

    #[tokio::test]
    async fn run_summary_replays_after_publish_loss() {
        use crate::{
            gateway::{
                handlers::teams::{
                    handle_chat_history,
                    tests::chat_send_gate_tests::{gateway_context, team_owned_by},
                },
                protocol::JsonRpcRequest,
                security::SecurityStore,
            },
            tasks::coordination::{
                runtime::{CoordRuntime, Source},
                scheduler::TaskScheduler,
            },
        };
        use serde_json::json;
        use std::sync::Arc;
        let (dir, context) = gateway_context();
        let user = crate::gateway::visibility::owner_or_legacy(None);
        let (teams, team) = team_owned_by(user).await;
        let key = SessionKey::task("leader", "team_chat", &team);
        let row = context.session_store().get_or_create(&key).await.unwrap();
        let roster = crate::tasks::coordination::launch::digest(json!([
            teams.get_team(&team).await.unwrap().unwrap(),
            teams.get_members(&team).await.unwrap()
        ]));
        let open =
            || SqliteCoordTaskStore::new(Connection::open(dir.path().join("coord.db")).unwrap());
        let history =
            || SqliteMessageStore::new(Connection::open(dir.path().join("teams.db")).unwrap());
        let store = open();
        store.migrate().await.unwrap();
        let messages = history();
        messages.migrate().await.unwrap();
        let (mut spec, drafts) = request(&team, "first");
        spec.origin.user = user.into();
        spec.origin.project = None;
        spec.origin.session = key.to_key_string();
        let directory = row.identity_meta.as_ref().map(|meta| {
            crate::tasks::coordination::launch::digest(json!([
                meta.custom.get(crate::projects::DIRECTORY_KEY),
                meta.custom.get("project_root")
            ]))
        });
        spec.snapshot["access"] = json!({"legacy":true,"owner":row.owner_user_id,"scope":row.scope_id,"roster":roster,"directory":directory});
        let receipt = store.commit_run(&spec, drafts.clone()).await.unwrap();
        store
            .conn
            .lock()
            .await
            .execute(
                "UPDATE coord_tasks SET status='completed',result='plain text'",
                [],
            )
            .unwrap();
        let pending = store.pending_notices().await.unwrap();
        assert_eq!(pending.len(), 2);
        let n = &pending[1];
        messages
            .persist_run_notice(&team, &n.key(), &n.summary)
            .await
            .unwrap();
        for i in 0..205 {
            messages
                .persist_run_notice(&team, &format!("old-{i}"), "old")
                .await
                .unwrap();
        }
        drop((store, messages));
        let runtime = CoordRuntime::new(
            Some(dir.path().to_owned()),
            Arc::new(crate::gateway::event_bus::GatewayEventBus::new()),
        );
        for name in ["tasks", "teams", "workflow"] {
            runtime
                .mount(
                    name,
                    Source {
                        provider: crate::capability::collaboration::ingress(name),
                        calls: Default::default(),
                        withdrawn: Default::default(),
                        retired: Default::default(),
                    },
                )
                .unwrap();
        }
        let db = runtime.acquire().await.unwrap();
        let scheduler = Arc::new(TaskScheduler::new(
            db.clone(),
            Some(teams.clone()),
            None,
            None,
            context.as_ref().clone(),
            Arc::new(crate::projects::ProjectStore::new(
                Connection::open_in_memory().unwrap(),
            )),
            Default::default(),
            Default::default(),
        ));
        runtime.install_dispatcher(&scheduler);
        let mut events = runtime.bus.subscribe();
        assert_eq!(db.commit_run(&spec, drafts).await.unwrap(), receipt);
        scheduler.dispatch_once().await;
        scheduler.dispatch_once().await;
        let mut summaries = 0;
        while let Ok(event) = events.try_recv() {
            let frame: serde_json::Value = serde_json::from_str(&event).unwrap();
            if frame["data"]["message_id"] == n.key() {
                summaries += 1;
            }
        }
        assert_eq!(summaries, 1);
        let store = open();
        assert!(store.pending_notices().await.unwrap().is_empty());
        let page = |before: Option<String>| {
            handle_chat_history(
                JsonRpcRequest::new(
                    "teams.chat.history",
                    Some(json!({"team_id":team,"before_message_id":before})),
                    Some(json!(1)),
                ),
                teams.clone(),
                Arc::new(history()),
                Arc::new(SecurityStore::in_memory().unwrap()),
            )
        };
        let latest = page(None).await.result.unwrap();
        assert_eq!(latest["items"].as_array().unwrap().len(), 200);
        let older = page(Some(
            latest["items"][0]["message_id"]
                .as_str()
                .unwrap()
                .to_owned(),
        ))
        .await
        .result
        .unwrap();
        let rows = older["items"].as_array().unwrap();
        assert_eq!(rows[0]["run_ref"]["run_id"], receipt.run_id);
        let history_rows = rows
            .iter()
            .filter(|m| m["content"].as_str().unwrap().contains("plain text"))
            .count();
        let rerun_steps: usize = store
            .conn
            .lock()
            .await
            .query_row("SELECT count(*) FROM coord_task_runs", [], |r| r.get(0))
            .unwrap();
        assert_eq!((history_rows, rerun_steps), (1, 0));
        let board_request = || {
            JsonRpcRequest::new(
                "teams.list_tasks",
                Some(json!({"team_id":team})),
                Some(json!(2)),
            )
        };
        let board = crate::gateway::handlers::teams::handle_list_tasks(
            board_request(),
            teams.clone(),
            db.clone(),
        )
        .await
        .result
        .unwrap();
        let thread = crate::gateway::handlers::teams::handle_chat_thread(
            board_request(),
            teams.clone(),
            db.clone(),
            None,
        )
        .await
        .result
        .unwrap();
        for items in [&board["tasks"], &thread["items"]] {
            assert!(items
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["task_id"] == receipt.task_ids[0]
                    && item["run_id"] == receipt.run_id
                    && item["step_id"] == "join"));
        }
        // The same workflow selected from a private conversation must not publish to the room.
        let private = SessionKey::main("leader");
        context
            .session_store()
            .get_or_create(&private)
            .await
            .unwrap();
        spec.origin.session = private.to_key_string();
        spec.origin.reply_to = Some(
            json!({"channel_id":"external","conversation_id":"private","session_key":spec.origin.session}),
        );
        let other = db
            .commit_run(&spec, request(&team, "first").1)
            .await
            .unwrap();
        assert_ne!(other.run_id, receipt.run_id);
        store.conn.lock().await.execute("UPDATE coord_tasks SET status='completed',result='private result' WHERE status='pending'",[]).unwrap();
        scheduler.dispatch_once().await;
        let private_rows = context
            .session_store()
            .get_history(&private, None)
            .await
            .unwrap();
        assert_eq!(
            private_rows
                .iter()
                .filter(|m| m.content.contains("private result")
                    && m.metadata.as_ref().unwrap()["external_delivery"] == "unknown")
                .count(),
            1
        );
        assert_eq!(page(None).await.result.unwrap(), latest);
        assert!(db
            .list_workflow_settlement_run_ids(None, std::num::NonZeroUsize::new(200).unwrap())
            .await
            .unwrap()
            .is_empty());
        runtime.stop().await.unwrap();
    }

    #[tokio::test]
    async fn legacy_materialization_keeps_one_settlement_path() {
        let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        store.migrate().await.unwrap();
        let (mut spec, mut steps) = request("team", "legacy");
        for step in &mut steps {
            step.task.metadata["managed_by"] = serde_json::json!("dispatcher");
        }
        spec.authorization_digest.clear();
        let old = store.commit_run(&spec, steps.clone()).await.unwrap();
        let (spec, _) = request("team", "new");
        let new = store.commit_run(&spec, steps).await.unwrap();
        store
            .conn
            .lock()
            .await
            .execute("UPDATE coord_tasks SET status='completed'", [])
            .unwrap();
        let ids = store
            .list_workflow_settlement_run_ids(None, std::num::NonZeroUsize::new(200).unwrap())
            .await
            .unwrap();
        assert_eq!(ids, [old.run_id]);
        let notices = store.pending_notices().await.unwrap();
        assert_eq!(notices.len(), 2);
        assert!(notices.iter().all(|n| n.reference.run_id == new.run_id));
    }

    #[tokio::test]
    async fn notice_insert_failure_rolls_back_start_review_and_summary() {
        let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        store.migrate().await.unwrap();
        let (spec, mut steps) = request("team", "rollback");
        let steps = vec![steps.pop().unwrap()];
        let fail = || async {
            store.conn.lock().await.execute_batch("CREATE TRIGGER fail_delivery BEFORE INSERT ON coord_notices BEGIN SELECT RAISE(ABORT,'queue full'); END;").unwrap()
        };
        let recover = || async {
            store
                .conn
                .lock()
                .await
                .execute_batch("DROP TRIGGER fail_delivery")
                .unwrap()
        };
        fail().await;
        assert!(store.commit_run(&spec, steps.clone()).await.is_err());
        recover().await;
        let receipt = store.commit_run(&spec, steps).await.unwrap();
        for (before, after) in [
            ("pending", "waiting_review"),
            ("waiting_review", "completed"),
        ] {
            fail().await;
            let db = store.conn.lock().await;
            assert!(db
                .execute("UPDATE coord_tasks SET status=?1", [after])
                .is_err());
            assert_eq!(
                db.query_row("SELECT status FROM coord_tasks", [], |r| r
                    .get::<_, String>(0))
                    .unwrap(),
                before
            );
            drop(db);
            recover().await;
            store
                .conn
                .lock()
                .await
                .execute("UPDATE coord_tasks SET status=?1", [after])
                .unwrap();
        }
        let notices = store.pending_notices().await.unwrap();
        assert_eq!(
            notices.iter().map(|n| n.kind.as_str()).collect::<Vec<_>>(),
            ["started", "waiting_review", "summary"]
        );
        assert_eq!(
            notices[1].reference.task_id.as_ref(),
            Some(&receipt.task_ids[0])
        );
        assert_eq!(notices[1].reference.step_id.as_deref(), Some("start"));
    }
    #[tokio::test]
    async fn notice_upgrade_recovers_only_unsent_summary_and_clarification() {
        use crate::tasks::coordination::{CoordTaskUpdate, ScheduledClaim, TaskMetadataUpdate};
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let open =
            || SqliteCoordTaskStore::new(Connection::open(dir.path().join("coord.db")).unwrap());
        let old = open();
        {
            let db = old.conn.lock().await;
            super::super::schema::migrate(&db).unwrap();
            super::super::swarm::migrate(&db).unwrap();
            super::super::observation::migrate(&db).unwrap();
            super::super::settlement::migrate(&db).unwrap();
        }
        let mut expected = vec![];
        for name in ["summary", "sent_summary", "clarify", "sent_clarify"] {
            let (spec, mut steps) = request("team", name);
            let mut step = steps.pop().unwrap();
            step.task.metadata = json!({"managed_by":"dispatcher"});
            if name.ends_with("clarify") {
                step.task.owner = Some(crate::workflow::clarify::CLARIFY_OWNER.to_owned());
                step.task.metadata["clarify"] = json!({"question":"Which report?","choices":[]});
            }
            let receipt = old.commit_run(&spec, vec![step]).await.unwrap();
            let task = old.get_task(&receipt.task_ids[0]).await.unwrap().unwrap();
            if name.ends_with("clarify") {
                let claim = old
                    .claim_scheduled_task(&task, ScheduledClaim::Clarification)
                    .await
                    .unwrap()
                    .unwrap();
                if name.starts_with("sent") {
                    old.complete_claim(
                        &claim,
                        CoordTaskUpdate {
                            metadata: Some(TaskMetadataUpdate(
                                json!({"clarify_delivery_pending":null,"clarify_delivered_at":123}),
                            )),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                }
            } else {
                old.conn.lock().await.execute("UPDATE coord_tasks SET status='completed', result='saved',metadata=json_patch(metadata,?1) WHERE id=?2",rusqlite::params![if name.starts_with("sent"){r#"{"workflow_notified":123}"#}else{"{}"},task.id]).unwrap();
            }
            if !name.starts_with("sent") {
                expected.push((receipt.run_id, name.to_owned()));
            }
        }
        drop(old);
        let store = open();
        store.migrate().await.unwrap();
        store.migrate().await.unwrap();
        let notices = store.pending_notices().await.unwrap();
        let mut actual = notices
            .iter()
            .map(|n| (n.reference.run_id.clone(), n.kind.clone()))
            .collect::<Vec<_>>();
        expected.sort();
        actual.sort();
        assert_eq!(actual, expected);
        for n in notices {
            assert!(n.text().unwrap().contains(if n.kind == "clarify" {
                "Which report?"
            } else {
                "saved"
            }));
            store.mark_published(&n).await.unwrap();
        }
        drop(store);
        let again = open();
        again.migrate().await.unwrap();
        assert!(again.pending_notices().await.unwrap().is_empty());
    }

    use crate::gateway::channel::{
        Channel, ChannelInfo, ChannelResult, ChannelState, ChannelStatus, MessageId,
        OutboundMessage, SendOperation, SendResult,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    struct LocalChannel(ChannelInfo, ChannelState, Arc<AtomicUsize>);
    #[async_trait::async_trait]
    impl Channel for LocalChannel {
        fn info(&self) -> &ChannelInfo {
            &self.0
        }
        fn state(&self) -> &ChannelState {
            &self.1
        }
        async fn start(&mut self) -> ChannelResult<()> {
            Ok(())
        }
        async fn stop(&mut self) -> ChannelResult<()> {
            Ok(())
        }
        fn send(&self, _: OutboundMessage) -> SendOperation {
            let count = self.2.clone();
            Box::pin(async move {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(SendResult {
                    message_id: MessageId::new("local"),
                    timestamp: chrono::Utc::now(),
                })
            })
        }
    }
    #[tokio::test]
    async fn notice_replay_after_external_send_and_compaction() {
        notice_recovery(Recovery::Sqlite).await;
    }
    #[tokio::test]
    async fn notice_room_revocation_checks_visibility_without_old_member_roster() {
        notice_recovery(Recovery::Room).await;
    }
    #[tokio::test]
    async fn file_notice_retries_first_send_after_receipt_creation_failure() {
        notice_recovery(Recovery::FileRetry).await;
    }
    #[tokio::test]
    async fn file_notice_adopts_legacy_history_without_resending() {
        notice_recovery(Recovery::FileLegacy).await;
    }
    #[derive(Clone, Copy, PartialEq)]
    enum Recovery {
        Sqlite,
        Room,
        FileRetry,
        FileLegacy,
    }
    async fn notice_recovery(case: Recovery) {
        use crate::gateway::session_store::file_backend::{
            FileSessionStore, FileSessionStoreConfig, FAIL_NOTICE_CREATE,
        };
        let room = case == Recovery::Room;
        let file = matches!(case, Recovery::FileRetry | Recovery::FileLegacy);
        use crate::{
            gateway::{
                channel::ChannelId,
                channel_registry::ChannelRegistry,
                handlers::teams::tests::chat_send_gate_tests::team_owned_by,
                session_store::{
                    sqlite_backend::{SqliteSessionStore, SqliteSessionStoreConfig},
                    SessionStore,
                },
            },
            tasks::coordination::{
                run::RunKind,
                runtime::{CoordRuntime, Source},
                scheduler::TaskScheduler,
            },
            teams::messages::MessageStore,
        };
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let user = crate::gateway::visibility::owner_or_legacy(None);
        let (teams, team) = team_owned_by(user).await;
        let key = if room {
            SessionKey::task("leader", "team_chat", &team)
        } else {
            SessionKey::main("leader")
        };
        let count = Arc::new(AtomicUsize::new(0));
        let channels = Arc::new(ChannelRegistry::new());
        channels
            .register(Box::new(LocalChannel(
                ChannelInfo {
                    id: ChannelId::new("rec"),
                    name: "rec".into(),
                    channel_type: "test".into(),
                    status: ChannelStatus::Connected,
                    capabilities: Default::default(),
                },
                ChannelState::new(8),
                count.clone(),
            )))
            .await;
        let cell = Arc::new(tokio::sync::OnceCell::new());
        assert!(cell.set(channels).is_ok());
        for pass in 0..if file { 3 } else { 2 } {
            let sqlite = (!file).then(|| {
                Arc::new(
                    SqliteSessionStore::new(SqliteSessionStoreConfig {
                        db_path: dir.path().join("sessions.db"),
                        compaction_keep: 1,
                        ..Default::default()
                    })
                    .unwrap(),
                )
            });
            let sessions: Arc<dyn SessionStore> = match &sqlite {
                Some(db) => db.clone(),
                None => Arc::new(
                    FileSessionStore::new(FileSessionStoreConfig {
                        base_dir: dir.path().join("files"),
                        ..Default::default()
                    })
                    .unwrap(),
                ),
            };
            let row = SessionStore::get_or_create(sessions.as_ref(), &key)
                .await
                .unwrap();
            let runtime = CoordRuntime::new(
                Some(dir.path().to_owned()),
                Arc::new(crate::gateway::event_bus::GatewayEventBus::new()),
            );
            for name in ["tasks", "teams", "workflow", "swarm"] {
                runtime
                    .mount(
                        name,
                        Source {
                            provider: crate::capability::collaboration::ingress(name),
                            calls: Default::default(),
                            withdrawn: Default::default(),
                            retired: Default::default(),
                        },
                    )
                    .unwrap();
            }
            let db = runtime.acquire().await.unwrap();
            let context = crate::gateway::GatewayContext::new(
                sessions.clone(),
                Arc::new(crate::gateway::AgentRegistry::new()),
                Arc::new(crate::gateway::handlers::teams::tests::chat_send_gate_tests::NoopAdapter),
                Arc::new(crate::gateway::inter_agent_policy::AgentToAgentPolicy::permissive()),
            );
            let scheduler = Arc::new(
                TaskScheduler::new(
                    db.clone(),
                    Some(teams.clone()),
                    None,
                    None,
                    context,
                    Arc::new(crate::projects::ProjectStore::new(
                        Connection::open_in_memory().unwrap(),
                    )),
                    Default::default(),
                    Default::default(),
                )
                .with_clarify_delivery(cell.clone()),
            );
            // Drive delivery manually across reopens. Registering the dispatcher would
            // let commit_run spawn a competing worker outside FAIL_NOTICE_CREATE.
            scheduler.runtime.set(Arc::downgrade(&runtime)).unwrap();
            let store =
                SqliteCoordTaskStore::new(Connection::open(dir.path().join("coord.db")).unwrap());
            if pass == 0 {
                let (mut spec, mut steps) = request(&team, "receipt");
                spec.origin.user = user.into();
                spec.origin.session = key.to_key_string();
                spec.origin.project = None;
                spec.origin.reply_to = Some(
                    json!({"session_key":spec.origin.session,"channel_id":"rec","conversation_id":"local"}),
                );
                if room {
                    spec.kind = RunKind::Swarm;
                    spec.snapshot["coordinator"] = json!("leader");
                    teams
                        .add_member(crate::teams::NewTeamMember {
                            team_id: team.clone(),
                            agent_id: "gone".into(),
                            role: "secret".into(),
                            ..Default::default()
                        })
                        .await
                        .unwrap();
                }
                let roster = crate::tasks::coordination::launch::digest(json!([
                    teams.get_team(&team).await.unwrap().unwrap(),
                    teams.get_members(&team).await.unwrap()
                ]));
                let directory = row.identity_meta.as_ref().map(|meta| {
                    crate::tasks::coordination::launch::digest(json!([
                        meta.custom.get(crate::projects::DIRECTORY_KEY),
                        meta.custom.get("project_root")
                    ]))
                });
                spec.snapshot["access"] = json!({"legacy":true,"owner":row.owner_user_id,"scope":row.scope_id,"directory":directory,"roster":roster});
                let receipt = db
                    .commit_run(&spec, vec![steps.pop().unwrap()])
                    .await
                    .unwrap();
                store
                    .mark_published(&store.pending_notices().await.unwrap()[0])
                    .await
                    .unwrap();
                if room {
                    store
                        .conn
                        .lock()
                        .await
                        .execute(
                            "INSERT INTO coord_swarm(run_id,rounds,dispatches) VALUES(?1,5,5)",
                            [&receipt.run_id],
                        )
                        .unwrap();
                    teams.remove_member(&team, "gone").await.unwrap();
                    assert!(scheduler.swarm_authority(&spec).await.is_err());
                    scheduler
                        .pause_unauthorized_swarm(&store, &receipt.run_id, &spec, None)
                        .await
                        .unwrap();
                    scheduler.deliver_pending_notices().await.unwrap();
                    let messages = SqliteMessageStore::deferred(&runtime)
                        .list_team_messages(&team, 100)
                        .await
                        .unwrap();
                    assert_eq!(messages.len(), 1);
                    let text = &messages[0].content;
                    assert!(
                        text.contains("授权")
                            && !text.contains("gone")
                            && !text.contains("secret")
                            && !text.contains(&team)
                    );
                    assert_eq!(count.load(Ordering::SeqCst), 0);
                    let notice = store
                        .conn
                        .lock()
                        .await
                        .execute(
                            "UPDATE coord_notices SET published=0 WHERE kind='authority'",
                            [],
                        )
                        .unwrap();
                    assert_eq!(notice, 1);
                    Connection::open(dir.path().join("sessions.db"))
                        .unwrap()
                        .execute("UPDATE sessions SET owner_user_id='other'", [])
                        .unwrap();
                } else {
                    store
                        .conn
                        .lock()
                        .await
                        .execute(
                            "UPDATE coord_tasks SET status='completed',result='original'",
                            [],
                        )
                        .unwrap();
                    let notices = store.pending_notices().await.unwrap();
                    assert_eq!(notices.len(), 1);
                    if case == Recovery::FileRetry {
                        FAIL_NOTICE_CREATE
                            .scope((), scheduler.deliver_pending_notices())
                            .await
                            .unwrap();
                        assert_eq!(store.pending_notices().await.unwrap().len(), 1);
                        assert_eq!(sessions.get_history(&key, None).await.unwrap().len(), 1);
                        assert_eq!(count.load(Ordering::SeqCst), 0);
                    } else if case == Recovery::FileLegacy {
                        let id = notices[0].key();
                        sessions
                            .append_message(
                                &key,
                                crate::gateway::session_store::types::MessageRecord {
                                    id: id.clone(),
                                    role: "assistant".into(),
                                    content: "original".into(),
                                    timestamp: chrono::Utc::now().timestamp_millis(),
                                    metadata: Some(
                                        json!({"notice_id":id,"external_delivery":"unknown"}),
                                    ),
                                    input_tokens: 0,
                                    output_tokens: 0,
                                    tool_call_id: None,
                                    tool_name: None,
                                },
                            )
                            .await
                            .unwrap();
                    } else {
                        scheduler.deliver(&notices[0]).await.unwrap();
                        assert_eq!(count.load(Ordering::SeqCst), 1);
                        let sessions = sqlite.as_ref().unwrap();
                        sessions.add_message(&key, "user", "newer").await.unwrap();
                        assert_eq!(sessions.compact_session(&key).await.unwrap(), 1);
                    }
                }
            } else if file && pass == 1 {
                let notices = store.pending_notices().await.unwrap();
                scheduler.deliver(&notices[0]).await.unwrap();
                let history = sessions.get_history(&key, None).await.unwrap();
                assert_eq!(history.len(), 1);
                assert_eq!(
                    history[0].metadata.as_ref().unwrap()["external_delivery"],
                    "unknown"
                );
                assert_eq!(
                    count.load(Ordering::SeqCst),
                    usize::from(case == Recovery::FileRetry)
                );
                // Drop the transcript before the coordination acknowledgement.
                sessions.truncate_messages(&key, 0).await.unwrap();
            } else {
                scheduler.deliver_pending_notices().await.unwrap();
                let pending = store.pending_notices().await.unwrap();
                if room {
                    // Stopping Tasks also parks the still-open step. Neither the
                    // authority notice nor this new pause may reach a reassigned room.
                    assert_eq!(
                        pending.iter().map(|n| n.kind.as_str()).collect::<Vec<_>>(),
                        ["authority", "paused"]
                    );
                    assert_eq!(
                        SqliteMessageStore::deferred(&runtime)
                            .list_team_messages(&team, 100)
                            .await
                            .unwrap()
                            .len(),
                        1
                    );
                } else {
                    assert!(pending.is_empty());
                }
                assert_eq!(
                    count.load(Ordering::SeqCst),
                    usize::from(!room && case != Recovery::FileLegacy)
                );
                assert_eq!(
                    sessions.get_history(&key, None).await.unwrap().len(),
                    usize::from(case == Recovery::Sqlite)
                );
            }
            runtime.stop().await.unwrap();
        }
    }
}
