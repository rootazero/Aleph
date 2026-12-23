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
fn authority_text() -> String {
    aleph_i18n::notifications::authority_changed(crate::gateway::i18n::delivery_locale())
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
            if crate::teams::room_session::is_chat_type(task_type) {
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
        let locale = crate::gateway::i18n::delivery_locale();
        if self.kind == "started" {
            let id = &self.reference.run_id;
            return Ok(match self.target.kind {
                RunKind::Swarm => aleph_i18n::notifications::swarm_started(locale, id),
                RunKind::Workflow => aleph_i18n::notifications::workflow_started(locale, id),
            });
        }
        if self.kind == "budget" {
            return Ok(aleph_i18n::notifications::swarm_budget(locale));
        }
        if self.kind == "authority" {
            return Ok(authority_text());
        }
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
        let heading =
            aleph_i18n::notifications::workflow_approval(crate::gateway::i18n::delivery_locale());
        Ok(format!("{heading}\n{preview}\n/swarm --control {id} approve {token}{team}\n/swarm --control {id} decline {token}{team}"))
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
        NEW.run_id);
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
        CASE WHEN NEW.state IN ('authority','budget') THEN NEW.state
          WHEN NEW.state='approval' THEN NEW.feedback ELSE coalesce(NEW.summary,NEW.state) END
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
    super::schema::add_column_if_missing(&tx, "coord_notices", "superseded_by", "INTEGER")?;
    // Only the oldest eligible, unpublished version participates in scheduling. Reopening
    // a pre-queue database builds those heads without resetting existing delays.
    tx.execute_batch(r#"
    CREATE INDEX IF NOT EXISTS coord_notice_versions ON coord_notices(run_id,version) WHERE published=0 AND superseded_by IS NULL;
    CREATE TABLE IF NOT EXISTS coord_notice_queue(
      run_id TEXT PRIMARY KEY NOT NULL, version INTEGER NOT NULL,
      due INTEGER NOT NULL DEFAULT (unixepoch()), failures INTEGER NOT NULL DEFAULT 0,
      refused INTEGER NOT NULL DEFAULT 0,
      FOREIGN KEY(run_id,version) REFERENCES coord_notices(run_id,version) ON DELETE CASCADE);
    CREATE INDEX IF NOT EXISTS coord_notice_due ON coord_notice_queue(due);
    INSERT OR IGNORE INTO coord_notice_queue(run_id,version)
      SELECT run_id,min(version) FROM coord_notices WHERE published=0 AND superseded_by IS NULL GROUP BY run_id;
    CREATE TRIGGER IF NOT EXISTS coord_notice_enqueue AFTER INSERT ON coord_notices
    WHEN NEW.published=0 AND NEW.superseded_by IS NULL BEGIN
      INSERT INTO coord_notice_queue(run_id,version) VALUES(NEW.run_id,NEW.version)
        ON CONFLICT(run_id) DO NOTHING;
    END;
    CREATE TRIGGER IF NOT EXISTS coord_notice_advance AFTER UPDATE OF published,superseded_by ON coord_notices
    WHEN NEW.published<>OLD.published OR NEW.superseded_by IS NOT OLD.superseded_by BEGIN
      DELETE FROM coord_notice_queue WHERE run_id=NEW.run_id AND (version=NEW.version OR NEW.published=0);
      INSERT INTO coord_notice_queue(run_id,version)
        SELECT run_id,version FROM coord_notices WHERE run_id=NEW.run_id AND published=0 AND superseded_by IS NULL
        ORDER BY version LIMIT 1 ON CONFLICT(run_id) DO NOTHING;
    END;
    "#).map_err(db_err)?;
    tx.commit().map_err(db_err)
}

const NOTICE_BATCH: usize = 64;
const DUE_NOTICES: &str = "SELECT n.run_id,n.version,n.step_id,n.task_id,n.kind,r.spec,n.summary
    FROM coord_notice_queue q INDEXED BY coord_notice_due
    CROSS JOIN coord_notices n ON n.run_id=q.run_id AND n.version=q.version
    CROSS JOIN coord_runs r ON r.run_id=n.run_id
    WHERE q.due<=?1 ORDER BY q.due,q.rowid LIMIT ?2";

// Keep a usable key even when one payload cannot be decoded.
fn read_notice(row: &rusqlite::Row<'_>) -> rusqlite::Result<(RunRef, Result<Notice>)> {
    let reference = RunRef {
        run_id: row.get(0)?,
        version: row.get(1)?,
        step_id: None,
        task_id: None,
    };
    let notice = (|| {
        Ok(Notice {
            reference: RunRef {
                step_id: row.get(2).map_err(db_err)?,
                task_id: row.get(3).map_err(db_err)?,
                ..reference.clone()
            },
            kind: row.get(4).map_err(db_err)?,
            target: serde_json::from_str(&row.get::<_, String>(5).map_err(db_err)?)
                .map_err(db_err)?,
            summary: row.get(6).map_err(db_err)?,
        })
    })();
    Ok((reference, notice))
}

impl SqliteCoordTaskStore {
    #[cfg(test)]
    async fn pending_notices(&self) -> Result<Vec<Notice>> {
        let db = self.conn.lock().await;
        let mut stmt=db.prepare("SELECT n.run_id,n.version,n.step_id,n.task_id,n.kind,r.spec,n.summary FROM coord_notices n JOIN coord_runs r USING(run_id) WHERE n.published=0 ORDER BY n.rowid").map_err(db_err)?;
        let rows = stmt.query_map([], read_notice).map_err(db_err)?;
        rows.map(|r| r.map_err(db_err)?.1).collect()
    }

    async fn due_notices(&self, now: u64, limit: usize) -> Result<Vec<(RunRef, Result<Notice>)>> {
        let db = self.conn.lock().await;
        let mut stmt = db.prepare(DUE_NOTICES).map_err(db_err)?;
        let rows = stmt
            .query_map(params![now, limit], read_notice)
            .map_err(db_err)?;
        rows.map(|r| r.map_err(db_err)).collect()
    }

    async fn defer_notice(&self, key: &RunRef, now: u64, refused: bool) -> Result<()> {
        self.conn.lock().await.execute(
            "UPDATE coord_notice_queue SET
             due=?3+min(300,(CASE WHEN ?4 THEN 60 ELSE 5 END) << (CASE WHEN refused=?4 THEN failures ELSE 0 END)),
             failures=CASE WHEN refused=?4 THEN min(6,failures+1) ELSE 1 END, refused=?4
             WHERE run_id=?1 AND version=?2",
            params![key.run_id,key.version,now,refused]).map_err(db_err)?;
        Ok(())
    }
    // A roster mismatch is conclusive only for this snapshot. Never turn a
    // failed write, an unavailable capability or a timeout into a revocation.
    async fn supersede_revoked(&self, key: &RunRef) -> Result<()> {
        let changed=self.conn.lock().await.execute(
            "UPDATE coord_notices SET superseded_by=(SELECT min(version) FROM coord_notices
             WHERE run_id=?1 AND version>?2 AND kind='authority')
             WHERE run_id=?1 AND version=?2 AND kind<>'authority' AND published=0 AND superseded_by IS NULL
             AND EXISTS(SELECT 1 FROM coord_notices WHERE run_id=?1 AND version>?2 AND kind='authority')",
            params![key.run_id,key.version]).map_err(db_err)?;
        if changed == 0 {
            return Err(denied());
        }
        Ok(())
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

enum Delivery {
    Sent,
    RosterChanged,
}

impl TaskScheduler {
    async fn deliver(&self, notice: &Notice) -> Result<Delivery> {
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
                            .as_str()
                            .ok_or_else(denied)?
                            != crate::tasks::coordination::launch::digest(json!([team, members]))
                        {
                            return Ok(Delivery::RosterChanged);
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
            return Ok(Delivery::Sent);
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
            text.push_str(&aleph_i18n::notifications::delivery_unknown(
                crate::gateway::i18n::delivery_locale(),
            ));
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
        Ok(Delivery::Sent)
    }
    pub(crate) async fn deliver_pending_notices(&self) -> Result<()> {
        self.deliver_pending_notices_with_clock(Self::now_epoch)
            .await
            .map(|_| ())
    }

    async fn deliver_pending_notices_with_clock(&self, clock: impl Fn() -> u64) -> Result<usize> {
        let Some(runtime) = self.runtime.get().and_then(|r| r.upgrade()) else {
            return Ok(0);
        };
        let guard = runtime.store(None).await?;
        let store = guard.as_ref().ok_or_else(denied)?;
        let mut work = 0;
        while work < NOTICE_BATCH {
            // Publishing a head may expose a successor within this tick's budget.
            let batch = store.due_notices(clock(), NOTICE_BATCH - work).await?;
            if batch.is_empty() {
                return Ok(work);
            }
            work += batch.len();
            let mut write_error = None;
            for (key, notice) in batch {
                let attempt: futures::future::BoxFuture<'_, Result<()>> = Box::pin(async {
                    let notice = notice?;
                    let available = match notice.target.kind {
                        RunKind::Swarm => runtime.swarm_available(),
                        RunKind::Workflow => runtime.workflow_available(),
                    };
                    if !available {
                        return Err(denied());
                    }
                    self.publish_notice(store, &notice).await
                });
                let result = tokio::time::timeout(std::time::Duration::from_secs(30), attempt)
                    .await
                    .unwrap_or_else(|e| Err(db_err(e)));
                if let Err(error) = result {
                    // Destination and origin guards report invalid input. Storage
                    // failures use the shorter transient retry schedule.
                    let refused = matches!(error, AlephError::InvalidConfig { .. });
                    if let Err(error) = store.defer_notice(&key, clock(), refused).await {
                        write_error = Some(error);
                    }
                    tracing::warn!(%error,run_id=%key.run_id,refused,"Run notice pending retry");
                }
            }
            if let Some(error) = write_error {
                return Err(error);
            }
        }
        if store
            .conn
            .lock()
            .await
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM coord_notice_queue WHERE due<=?1)",
                [clock()],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_err)?
        {
            self.signal();
        }
        Ok(work)
    }

    async fn publish_notice(&self, store: &SqliteCoordTaskStore, notice: &Notice) -> Result<()> {
        use crate::tasks::coordination::{CoordTaskStore, CoordTaskUpdate, TaskMetadataUpdate};
        let clarify = if notice.kind == "clarify" {
            let id = notice.reference.task_id.as_deref().ok_or_else(denied)?;
            let Some(task) = store.get_task(id).await?.filter(|t| {
                crate::workflow::clarify::clarify_delivery_pending_at(&t.metadata).is_some()
            }) else {
                return store.mark_published(notice).await;
            };
            Some(task)
        } else {
            None
        };
        if let Delivery::RosterChanged = self.deliver(notice).await? {
            return store.supersede_revoked(&notice.reference).await;
        }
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
        store.mark_published(notice).await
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
    struct LocalChannel(ChannelInfo, ChannelState, Arc<AtomicUsize>, bool);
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
            let hang = self.3;
            Box::pin(async move {
                count.fetch_add(1, Ordering::SeqCst);
                if hang {
                    std::future::pending::<()>().await;
                }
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
        Capacity,
        Timeout,
        Authority,
    }
    #[tokio::test(start_paused = true)]
    async fn notice_timeout_replays_receipt_without_resending() {
        notice_recovery(Recovery::Timeout).await;
    }
    #[tokio::test]
    async fn notice_authority_supersedes_only_revoked_heads_across_restart() {
        notice_recovery(Recovery::Authority).await;
    }
    #[tokio::test]
    async fn notice_capacity() {
        notice_recovery(Recovery::Capacity).await;
    }
    #[tokio::test]
    async fn notice_legacy_queue_preserves_order_backoff_and_receipts() {
        let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        store.migrate().await.unwrap();
        let (spec, steps) = request("team", "old");
        store.commit_run(&spec, steps).await.unwrap();
        {
            let db = store.conn.lock().await;
            db.execute_batch("DROP TRIGGER coord_notice_enqueue;
                DROP TRIGGER coord_notice_advance;
                DROP TABLE coord_notice_queue;
                UPDATE coord_notices SET published=1;
                INSERT INTO coord_notices(run_id,version,kind,summary) SELECT run_id,2,'paused','pause' FROM coord_runs;
                INSERT INTO coord_notices(run_id,version,kind,summary) SELECT run_id,3,'summary','done' FROM coord_runs;").unwrap();
        }
        store.migrate().await.unwrap();
        let mut now = super::TaskScheduler::now_epoch() + 1;
        for delay in [5, 10, 20, 40, 80, 160, 300, 300] {
            let batch = store.due_notices(now, super::NOTICE_BATCH).await.unwrap();
            assert_eq!(batch.len(), 1);
            assert_eq!(batch[0].0.version, 2);
            store.defer_notice(&batch[0].0, now, false).await.unwrap();
            store.migrate().await.unwrap();
            now += delay;
            assert!(store
                .due_notices(now - 1, super::NOTICE_BATCH)
                .await
                .unwrap()
                .is_empty());
        }
        let (reference, notice) = store
            .due_notices(now, super::NOTICE_BATCH)
            .await
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(reference.version, 2);
        store.mark_published(&notice.unwrap()).await.unwrap();
        assert_eq!(
            store.due_notices(now, super::NOTICE_BATCH).await.unwrap()[0]
                .0
                .version,
            3
        );
    }
    #[tokio::test]
    async fn notice_corrupt_spec_does_not_hide_another_run() {
        let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        store.migrate().await.unwrap();
        for name in ["bad", "good"] {
            let (spec, steps) = request("team", name);
            store.commit_run(&spec, steps).await.unwrap();
        }
        store
            .conn
            .lock()
            .await
            .execute("UPDATE coord_runs SET spec='{}' WHERE request_id='bad'", [])
            .unwrap();
        let batch = store
            .due_notices(super::TaskScheduler::now_epoch() + 1, super::NOTICE_BATCH)
            .await
            .unwrap();
        assert_eq!(batch.len(), 2);
        assert!(batch[0].1.is_err());
        assert!(batch[1].1.is_ok());
    }
    async fn capacity_pass(
        store: &SqliteCoordTaskStore,
        scheduler: &Arc<super::TaskScheduler>,
        spec: &super::RunSpec,
        count: &Arc<AtomicUsize>,
        now: u64,
        pass: usize,
    ) {
        if pass == 0 {
            let mut conn = store.conn.lock().await;
            let tx = conn.transaction().unwrap();
            for i in 0..1024 {
                let id = format!("load-{i:04}");
                tx.execute(
                    "INSERT INTO coord_workflow_runs(run_id, request_digest) VALUES(?1,x'01')",
                    [&id],
                )
                .unwrap();
                tx.execute(
                    "INSERT INTO coord_runs VALUES(?1,'load','local',?1,?2)",
                    rusqlite::params![id, serde_json::to_string(spec).unwrap()],
                )
                .unwrap();
            }
            tx.execute("UPDATE coord_runs SET spec=json_set(spec,'$.snapshot.access.roster','revoked') WHERE run_id<'load-1000'", []).unwrap();
            tx.commit().unwrap();
        }
        let sweep = |time| {
            let scheduler = scheduler.clone();
            let count = count.clone();
            async move {
                let start = std::time::Instant::now();
                let work = scheduler
                    .deliver_pending_notices_with_clock(|| time)
                    .await
                    .unwrap();
                eprintln!(
                    "capacity pass={pass} time={time} work={work} elapsed={:?} sends={}",
                    start.elapsed(),
                    count.load(Ordering::SeqCst)
                );
                assert!(work <= 64);
                work
            }
        };
        if pass == 0 {
            for round in 1..=16 {
                assert_eq!(sweep(now).await, 64);
                if round == 3 {
                    assert_eq!(store.pending_notices().await.unwrap().len(), 1024);
                }
                assert_eq!(
                    count.load(Ordering::SeqCst),
                    if round == 16 { 24 } else { 0 }
                );
            }
            assert_eq!(sweep(now).await, 0);
            let conn = store.conn.lock().await;
            assert_eq!(conn.query_row("SELECT count(*) FROM coord_notice_queue WHERE refused=1 AND failures=1 AND due=?1",[now+60],|r|r.get::<_,usize>(0)).unwrap(),1000);
            conn.execute("INSERT INTO coord_notices(run_id,version,kind,summary) VALUES('load-0000',2,'summary','second')",[]).unwrap();
            return;
        }
        assert_eq!(sweep(now).await, 0);
        assert_eq!(sweep(now + 60).await, 64);
        {
            let conn = store.conn.lock().await;
            conn.execute(
                "UPDATE coord_runs SET spec=(SELECT spec FROM coord_runs WHERE run_id='load-1023')",
                [],
            )
            .unwrap();
            conn.execute("INSERT INTO coord_notices(run_id,version,kind,summary) VALUES('load-1023',2,'summary','fresh')",[]).unwrap();
            // Match SQLite's enqueue time to the simulated retry clock.
            conn.execute(
                "UPDATE coord_notice_queue SET due=?1 WHERE run_id='load-1023'",
                [now + 60],
            )
            .unwrap();
        }
        for _ in 0..14 {
            assert_eq!(sweep(now + 60).await, 64);
        }
        let fresh_published = || async {
            store
                .conn
                .lock()
                .await
                .query_row(
                    "SELECT published FROM coord_notices WHERE run_id='load-1023' AND version=2",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap()
        };
        assert!(!fresh_published().await);
        assert_eq!(sweep(now + 60).await, 41);
        assert!(fresh_published().await);
        assert_eq!(sweep(now + 60).await, 0);
        assert_eq!(sweep(now + 180).await, 64);
        assert_eq!(sweep(now + 180).await, 1);
        assert_eq!(sweep(now + 180).await, 0);
        assert!(store.pending_notices().await.unwrap().is_empty());
        assert_eq!(count.load(Ordering::SeqCst), 1026);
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
                case == Recovery::Timeout,
            )))
            .await;
        let cell = Arc::new(tokio::sync::OnceCell::new());
        assert!(cell.set(channels).is_ok());
        let capacity_now = TaskScheduler::now_epoch() + 60;
        for pass in 0..if file { 3 } else { 2 } {
            let sqlite = (!file).then(|| {
                Arc::new(
                    SqliteSessionStore::new(SqliteSessionStoreConfig {
                        db_path: dir.path().join("sessions.db"),
                        max_messages: if case == Recovery::Capacity {
                            2048
                        } else {
                            SqliteSessionStoreConfig::default().max_messages
                        },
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
            if case == Recovery::Authority && pass == 1 {
                // The roster is valid again. Only the transient failure can resume.
                let conn = store.conn.lock().await;
                conn.execute("UPDATE coord_runs SET spec=(SELECT spec FROM coord_runs WHERE run_id='healthy') WHERE run_id='revoked'",[]).unwrap();
                assert_eq!(conn.query_row("SELECT count(*) FROM coord_notices WHERE run_id='revoked' AND published=0 AND superseded_by=3",[],|r|r.get::<_,usize>(0)).unwrap(),2);
                drop(conn);
                scheduler
                    .deliver_pending_notices_with_clock(|| capacity_now + 300)
                    .await
                    .unwrap();
                let history = sessions.get_history(&key, None).await.unwrap();
                assert_eq!(history.len(), 4);
                assert!(history[2].content.contains("temporary"));
                assert_eq!(history[3].content, super::authority_text());
                assert_eq!(count.load(Ordering::SeqCst), 2);
                assert!(store
                    .due_notices(capacity_now + 600, super::NOTICE_BATCH)
                    .await
                    .unwrap()
                    .is_empty());
                return;
            }
            if pass == 0 || case == Recovery::Capacity {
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
                if case == Recovery::Authority {
                    spec.kind = RunKind::Swarm;
                    let conn = store.conn.lock().await;
                    for id in ["revoked", "temporary", "healthy"] {
                        conn.execute("INSERT INTO coord_workflow_runs(run_id, request_digest) VALUES(?1,x'01')", [id])
                            .unwrap();
                        conn.execute(
                            "INSERT INTO coord_runs VALUES(?1,'load','local',?1,?2)",
                            rusqlite::params![id, serde_json::to_string(&spec).unwrap()],
                        )
                        .unwrap();
                    }
                    conn.execute_batch("UPDATE coord_runs SET spec=json_set(spec,'$.snapshot.access.roster','revoked') WHERE run_id='revoked';
                        INSERT INTO coord_notices(run_id,version,kind,summary) VALUES
                        ('revoked',2,'summary','secret'),('revoked',3,'authority','not trusted'),('temporary',2,'authority','not trusted');").unwrap();
                    drop(conn);
                    let session_db = Connection::open(dir.path().join("sessions.db")).unwrap();
                    session_db.execute_batch("CREATE TRIGGER temporary_failure BEFORE INSERT ON messages WHEN NEW.content LIKE '%temporary%' BEGIN SELECT RAISE(ABORT,'unavailable'); END;").unwrap();
                    scheduler
                        .deliver_pending_notices_with_clock(|| capacity_now)
                        .await
                        .unwrap();
                    let history = sessions.get_history(&key, None).await.unwrap();
                    assert_eq!(history.len(), 2);
                    assert!(history[0].content.contains("healthy"));
                    assert_eq!(history[1].content, super::authority_text());
                    assert_eq!(count.load(Ordering::SeqCst), 1);
                    session_db
                        .execute_batch("DROP TRIGGER temporary_failure")
                        .unwrap();
                    continue;
                }
                if case == Recovery::Capacity {
                    capacity_pass(&store, &scheduler, &spec, &count, capacity_now, pass).await;
                    if pass == 0 {
                        // Drop this runtime and reopen both on-disk stores before retry.
                        continue;
                    }
                    let history = sessions.get_history(&key, None).await.unwrap();
                    assert_eq!(history.len(), 1026);
                    let mut expected = (0..1024)
                        .map(|i| (format!("load-{i:04}"), 1))
                        .collect::<std::collections::HashSet<_>>();
                    expected.extend([("load-0000".into(), 2), ("load-1023".into(), 2)]);
                    for message in &history {
                        let id = message.metadata.as_ref().unwrap()["notice_id"]
                            .as_str()
                            .unwrap();
                        let reference = super::RunRef::from_message_id(id).unwrap();
                        assert!(expected.remove(&(reference.run_id, reference.version)));
                    }
                    assert!(expected.is_empty());
                    assert_eq!(
                        history.last().unwrap().content,
                        "second\n外部渠道送达状态未知"
                    );
                    return;
                }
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
                    } else if case == Recovery::Timeout {
                        let start = tokio::time::Instant::now();
                        scheduler.deliver_pending_notices().await.unwrap();
                        assert!(start.elapsed() >= std::time::Duration::from_secs(30));
                        assert_eq!(count.load(Ordering::SeqCst), 1);
                        assert_eq!(store.pending_notices().await.unwrap().len(), 1);
                        assert_eq!(
                            store
                                .conn
                                .lock()
                                .await
                                .query_row("SELECT refused FROM coord_notice_queue", [], |r| r
                                    .get::<_, i64>(0))
                                .unwrap(),
                            0
                        );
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
                if matches!(case, Recovery::FileRetry | Recovery::Timeout) {
                    scheduler
                        .deliver_pending_notices_with_clock(|| TaskScheduler::now_epoch() + 5)
                        .await
                        .unwrap();
                } else {
                    scheduler.deliver_pending_notices().await.unwrap();
                }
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
                    usize::from(matches!(case, Recovery::Sqlite | Recovery::Timeout))
                );
            }
            runtime.stop().await.unwrap();
        }
    }
}
