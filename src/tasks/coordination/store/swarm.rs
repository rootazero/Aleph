//! Decisions and claims share the coordination database and its write lock.
use super::{
    crud::{insert_run_task, workflow_task_id},
    helpers::{db_err, now_epoch},
    row_decode::load_task,
    runs_graph::dispatcher_for,
    SqliteCoordTaskStore,
};
use crate::{
    error::{AlephError, Result},
    swarm::{Budget, Change, Outcome, Proposal, Snapshot},
    tasks::coordination::{
        child_run::{
            declared_swarms, pinned_child, BudgetDecision, ChildSpec, Control, VerifiedControl,
            CHILD_OWNER,
        },
        run::{RunKind, RunSpec, RunTarget},
        CoordTaskStatus as Status, NewCoordTask, Priority,
    },
    workflow::{
        clarify::{CLARIFY_META_KEY, CLARIFY_OWNER},
        WORKFLOW_STEP_KEY,
    },
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::collections::HashSet;

fn invalid(s: &str) -> AlephError {
    AlephError::invalid_input(s.to_owned())
}
pub(super) fn migrate(db: &Connection) -> Result<()> {
    let migration = db.unchecked_transaction().map_err(db_err)?;
    migration.execute_batch("CREATE TABLE IF NOT EXISTS coord_swarm(
 run_id TEXT PRIMARY KEY REFERENCES coord_runs(run_id), version INTEGER NOT NULL DEFAULT 1,
 state TEXT NOT NULL DEFAULT 'ready', rounds INTEGER NOT NULL, dispatches INTEGER NOT NULL,
 rounds_used INTEGER NOT NULL DEFAULT 0, dispatches_used INTEGER NOT NULL DEFAULT 0, feedback TEXT, summary TEXT);
 CREATE TABLE IF NOT EXISTS coord_swarm_proposals(run_id TEXT REFERENCES coord_swarm(run_id), id TEXT, body TEXT NOT NULL, reason TEXT NOT NULL, evidence TEXT NOT NULL, version INTEGER NOT NULL, PRIMARY KEY(run_id,id));
 CREATE TABLE IF NOT EXISTS coord_swarm_resolutions(run_id TEXT REFERENCES coord_swarm(run_id), failed_step TEXT, replacement TEXT NOT NULL, PRIMARY KEY(run_id,failed_step));
 CREATE TABLE IF NOT EXISTS coord_children(
 parent TEXT NOT NULL REFERENCES coord_runs(run_id), step TEXT NOT NULL, child TEXT UNIQUE REFERENCES coord_runs(run_id),
 spec TEXT NOT NULL, state TEXT NOT NULL, PRIMARY KEY(parent,step));
 CREATE TABLE IF NOT EXISTS coord_swarm_controls(request TEXT PRIMARY KEY, run_id TEXT NOT NULL, body TEXT NOT NULL);
 INSERT OR IGNORE INTO coord_run_controls(run_id,request_id,action)
 SELECT s.run_id,s.request,s.body FROM coord_swarm_controls s JOIN coord_runs USING(run_id);
 -- Old databases allowed two different actions under the same key. Keep the
 -- unified write constraint and expose only the legacy receipt lost on copy.
 CREATE VIEW IF NOT EXISTS coord_control_receipts AS
 SELECT run_id,request_id,action FROM coord_run_controls
 UNION ALL
 SELECT c.run_id,c.request_id,s.body FROM coord_run_controls c
 JOIN coord_swarm_controls s ON s.request=c.request_id AND s.run_id=c.run_id
 WHERE s.body<>c.action;
 CREATE VIEW IF NOT EXISTS coord_child_tree AS
 WITH RECURSIVE tree(task_id,run_id) AS (
   SELECT s.task_id,c.child FROM coord_children c JOIN coord_run_steps s ON s.run_id=c.parent AND s.step_id=c.step WHERE c.state='running'
   UNION SELECT t.task_id,c.child FROM tree t JOIN coord_children c ON c.parent=t.run_id WHERE c.state='running'
 ) SELECT * FROM tree;
 CREATE TABLE IF NOT EXISTS coord_child_pauses(parent_task TEXT,task_id TEXT,PRIMARY KEY(parent_task,task_id));
 DROP TRIGGER IF EXISTS coord_child_control;
 CREATE TRIGGER coord_child_control AFTER UPDATE OF status ON coord_tasks
 WHEN OLD.status!=NEW.status AND NEW.status IN ('paused','cancelled','pending','failed','skipped')
 AND EXISTS(SELECT 1 FROM coord_child_tree WHERE task_id=NEW.id)
 BEGIN
   UPDATE coord_swarm SET version=version+1,state=CASE WHEN NEW.status IN ('cancelled','failed','skipped') THEN 'cancelled' WHEN state='deciding' THEN 'ready' ELSE state END
   WHERE run_id IN (SELECT run_id FROM coord_child_tree WHERE task_id=NEW.id) AND state NOT IN ('failed','completed','partial','cancelled');
   INSERT OR IGNORE INTO coord_child_pauses(parent_task,task_id)
   SELECT NEW.id,id FROM coord_tasks
   WHERE NEW.status='paused' AND status IN ('pending','in_progress') AND id IN
    (SELECT task_id FROM coord_run_steps WHERE run_id IN (SELECT run_id FROM coord_child_tree WHERE task_id=NEW.id));
   UPDATE coord_tasks SET status=CASE WHEN NEW.status='paused' THEN 'paused' ELSE 'cancelled' END,claim_id=NULL,locked_by=NULL,locked_at=NULL
   WHERE NEW.status!='pending' AND (status IN ('pending','in_progress') OR (NEW.status!='paused' AND status IN ('paused','waiting_review')))
    AND id IN (SELECT task_id FROM coord_run_steps WHERE run_id IN (SELECT run_id FROM coord_child_tree WHERE task_id=NEW.id));
   UPDATE coord_tasks SET status='pending',started_at=NULL
   WHERE NEW.status='pending' AND status='paused' AND id IN
     (SELECT task_id FROM coord_child_pauses WHERE parent_task=NEW.id)
     AND NOT EXISTS (SELECT 1 FROM coord_child_pauses other WHERE other.task_id=coord_tasks.id AND other.parent_task!=NEW.id);
   DELETE FROM coord_child_pauses WHERE parent_task=NEW.id AND NEW.status!='paused';
 END;
 DROP TRIGGER IF EXISTS coord_swarm_feedback;
 CREATE TRIGGER coord_swarm_feedback AFTER UPDATE OF status,result ON coord_tasks
 WHEN (NEW.status IS NOT OLD.status OR OLD.result IS NOT NEW.result) AND NEW.status!='in_progress'
 AND NOT EXISTS(SELECT 1 FROM coord_child_tree WHERE task_id=NEW.id AND NEW.status IN ('pending','paused'))
 BEGIN UPDATE coord_swarm SET version=version+1,state=CASE WHEN state='budget' THEN state ELSE 'ready' END
 WHERE run_id=(SELECT run_id FROM coord_run_steps WHERE task_id=NEW.id) AND state IN ('ready','waiting','deciding','budget'); END;").map_err(db_err)?;
    super::schema::add_column_if_missing(&migration, "coord_swarm", "model_binding", "TEXT")?;
    super::schema::add_column_if_missing(
        &migration,
        "coord_swarm",
        "interruptions",
        "INTEGER NOT NULL DEFAULT 0",
    )?;
    super::schema::add_column_if_missing(
        &migration,
        "coord_swarm",
        "decision_started_at",
        "INTEGER",
    )?;
    migration.commit().map_err(db_err)
}
pub(super) fn initialize(db: &Connection, id: &str, spec: &RunSpec) -> Result<()> {
    let b: Budget = serde_json::from_value(spec.snapshot["budget"].clone()).map_err(db_err)?;
    db.execute(
        "INSERT INTO coord_swarm(run_id,rounds,dispatches) VALUES(?1,?2,?3)",
        params![id, b.rounds, b.dispatches],
    )
    .map_err(db_err)?;
    Ok(())
}
fn snapshot(db: &Connection, id: &str) -> Result<Snapshot> {
    let (spec,version,budget,state,feedback)=db.query_row("SELECT spec,version,rounds,dispatches,rounds_used,dispatches_used,state,feedback FROM coord_swarm JOIN coord_runs USING(run_id) WHERE run_id=?1",[id],|r|Ok((r.get::<_,String>(0)?,r.get(1)?,Budget{rounds:r.get(2)?,dispatches:r.get(3)?,rounds_used:r.get(4)?,dispatches_used:r.get(5)?},r.get(6)?,r.get(7)?))).map_err(db_err)?;
    let mut stmt = db
        .prepare("SELECT task_id FROM coord_run_steps WHERE run_id=?1 ORDER BY position")
        .map_err(db_err)?;
    let ids = stmt
        .query_map([id], |r| r.get::<_, String>(0))
        .map_err(db_err)?;
    let mut tasks = Vec::new();
    for key in ids {
        tasks.push(
            load_task(db, &key.map_err(db_err)?)
                .map_err(db_err)?
                .ok_or_else(|| invalid("Missing Swarm task"))?,
        );
    }
    let (binding, interruptions, decision_started_at): (Option<String>, u32, Option<u64>) = db
        .query_row(
            "SELECT model_binding, interruptions, decision_started_at FROM coord_swarm WHERE run_id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(db_err)?;
    Ok(Snapshot {
        interruptions,
        decision_started_at,
        model_binding: binding
            .map(|json| serde_json::from_str(&json).map_err(db_err))
            .transpose()?,
        run_id: id.into(),
        spec: serde_json::from_str(&spec).map_err(db_err)?,
        version,
        budget,
        state,
        feedback,
        tasks,
    })
}
// The caller holds the same IMMEDIATE transaction as the claim or decision.
fn charge(db: &Connection, id: &str, round: bool) -> Result<bool> {
    let mut ids = Vec::new();
    let mut current = id.to_string();
    loop {
        let row:Option<(String,bool)>=db.query_row("SELECT state,CASE WHEN ?2 THEN rounds_used<rounds ELSE dispatches_used<dispatches END FROM coord_swarm WHERE run_id=?1",params![current,round],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(db_err)?;
        if let Some((state, available)) = row {
            if !matches!(state.as_str(), "ready" | "waiting" | "deciding") {
                return Ok(false);
            }
            if !available {
                db.execute(
                    "UPDATE coord_swarm SET state='budget',version=version+1 WHERE run_id=?1",
                    [&current],
                )
                .map_err(db_err)?;
                return Ok(false);
            }
            ids.push(current.clone());
        }
        let parent: Option<(String, String)> = db
            .query_row(
                "SELECT parent,step FROM coord_children WHERE child=?1 AND state='running'",
                [&current],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        let Some((parent, step)) = parent else {
            if db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM coord_children WHERE child=?1)",
                    [&current],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(db_err)?
            {
                return Ok(false);
            }
            break;
        };
        if !load_task(db, &workflow_task_id(&parent, &step))
            .map_err(db_err)?
            .is_some_and(|t| t.status == Status::Pending)
        {
            return Ok(false);
        }
        current = parent;
    }
    for key in ids {
        let sql = if round {
            "UPDATE coord_swarm SET rounds_used=rounds_used+1 WHERE run_id=?1"
        } else {
            "UPDATE coord_swarm SET dispatches_used=dispatches_used+1 WHERE run_id=?1"
        };
        db.execute(sql, [key]).map_err(db_err)?;
    }
    Ok(true)
}
pub(super) fn charge_claim(db: &Connection, task: &str) -> Result<bool> {
    let id: Option<String> = db
        .query_row(
            "SELECT run_id FROM coord_run_steps WHERE task_id=?1",
            [task],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    let Some(id) = id else { return Ok(true) };
    if db.query_row("SELECT EXISTS(SELECT 1 FROM coord_children c JOIN coord_run_steps s ON c.parent=s.run_id AND c.step=s.step_id WHERE task_id=?1)",[task],|r|r.get::<_,bool>(0)).map_err(db_err)?{return Ok(false)}
    charge(db, &id, false)
}
impl SqliteCoordTaskStore {
    pub(crate) async fn wait_for_authority(&self, id: &str, version: Option<u64>) -> Result<bool> {
        let changed=self.conn.lock().await.execute(
            "UPDATE coord_swarm SET state='authority',version=version+1,feedback='Coordinator or executor authorization changed' WHERE run_id=?1 AND (?2 IS NULL OR version=?2) AND state IN ('ready','waiting','deciding')",
            params![id,version],
        ).map_err(db_err)?;
        Ok(changed == 1)
    }
    pub(crate) async fn wait_for_budget(&self, id: &str, version: Option<u64>) -> Result<()> {
        self.conn
            .lock()
            .await
            .execute(
                "UPDATE coord_swarm SET state='budget',feedback='Session budget unreadable, exhausted or billing unavailable' WHERE run_id=?1 AND (?2 IS NULL OR version=?2) AND state IN ('ready','waiting','deciding')",
                params![id,version],
            )
            .map_err(db_err)?;
        Ok(())
    }
    pub(crate) async fn swarm_snapshot(&self, id: &str) -> Result<Snapshot> {
        let db = self.conn.lock().await;
        snapshot(&db, id)
    }
    // A stopped coordinator may have spent a round without committing a proposal.
    // Invalidate that version only after its model call has been drained.
    pub(crate) async fn interrupt_decisions(&self, teams_only: bool) -> Result<()> {
        self.conn
            .lock()
            .await
            .execute(
                "UPDATE coord_swarm SET interruptions=interruptions+1,version=version+1,state=CASE WHEN rounds_used>=rounds THEN 'budget' ELSE 'ready' END WHERE state='deciding'
             AND (NOT ?1 OR run_id IN (SELECT run_id FROM coord_runs
                  WHERE json_type(spec,'$.target.team')='object'))",
                [teams_only],
            )
            .map_err(db_err)?;
        Ok(())
    }
    #[cfg(test)]
    pub(crate) async fn next_decision(&self) -> Result<Option<Snapshot>> {
        self.next_available_decision(true).await
    }
    #[cfg(test)]
    pub(crate) async fn next_available_decision(
        &self,
        teams_enabled: bool,
    ) -> Result<Option<Snapshot>> {
        let Some(mut s) = self.pending_decision(teams_enabled).await? else {
            return Ok(None);
        };
        Ok(self.begin_decision(&mut s).await?.then_some(s))
    }
    pub(crate) async fn bind_decision_model(
        &self,
        s: &Snapshot,
        provider: &str,
        model: &str,
    ) -> Result<bool> {
        let binding = serde_json::to_string(&(provider, model)).map_err(db_err)?;
        let db = self.conn.lock().await;
        db.execute(
            "UPDATE coord_swarm SET model_binding=?3 WHERE run_id=?1 AND version=?2
                    AND state='deciding' AND (model_binding IS NULL OR model_binding=?3)",
            params![s.run_id, s.version, binding],
        )
        .map(|n| n == 1)
        .map_err(db_err)
    }
    pub(crate) async fn begin_decision(&self, s: &mut Snapshot) -> Result<bool> {
        let mut db = self.conn.lock().await;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let changed = tx
            .execute(
                "UPDATE coord_swarm SET state='deciding',
             decision_started_at=CASE WHEN interruptions=0 THEN ?3 ELSE decision_started_at END
             WHERE run_id=?1 AND version=?2 AND state='ready'",
                params![s.run_id, s.version, now_epoch()],
            )
            .map_err(db_err)?;
        if changed == 1 && !charge(&tx, &s.run_id, true)? {
            tx.execute(
                "UPDATE coord_swarm SET state='ready' WHERE run_id=?1 AND state='deciding'",
                [&s.run_id],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            return Ok(false);
        }
        tx.commit().map_err(db_err)?;
        if changed == 1 {
            s.budget.rounds_used += 1;
            s.state = "deciding".into();
        }
        Ok(changed == 1)
    }
    #[cfg(test)]
    pub(crate) async fn pending_decision(&self, teams_enabled: bool) -> Result<Option<Snapshot>> {
        self.pending_with_sources(teams_enabled, true).await
    }
    pub(crate) async fn pending_with_sources(
        &self,
        teams_enabled: bool,
        workflow_enabled: bool,
    ) -> Result<Option<Snapshot>> {
        let mut db = self.conn.lock().await;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        tx.execute(
            "UPDATE coord_swarm SET state='budget' WHERE state='ready' AND rounds_used>=rounds",
            [],
        )
        .map_err(db_err)?;
        let id: Option<String> = tx
            .query_row(
                "SELECT run_id FROM coord_swarm s JOIN coord_runs USING(run_id)
             WHERE state='ready' AND (?1 OR json_type(spec,'$.target.personal')='object') AND (?2 OR json_extract(spec,'$.parent_run') IS NULL)
             AND NOT EXISTS(SELECT 1 FROM coord_child_tree tree JOIN coord_tasks t ON t.id=tree.task_id WHERE tree.run_id=s.run_id AND t.status!='pending')
             AND NOT EXISTS(SELECT 1 FROM coord_child_tree tree JOIN coord_run_steps st USING(task_id) JOIN coord_swarm a ON a.run_id=st.run_id WHERE tree.run_id=s.run_id AND a.state NOT IN ('ready','waiting','deciding'))
             ORDER BY rounds_used,s.rowid LIMIT 1",
                params![teams_enabled,workflow_enabled],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let result = if let Some(id) = id {
            Some(snapshot(&tx, &id)?)
        } else {
            None
        };
        tx.commit().map_err(db_err)?;
        Ok(result)
    }
    pub(crate) async fn decision_failed(&self, id: &str, version: u64, error: &str) -> Result<()> {
        self.conn.lock().await.execute("UPDATE coord_swarm SET state=CASE WHEN dispatches_used>=dispatches OR rounds_used>=rounds THEN 'budget' ELSE 'ready' END,feedback=?3,version=version+1 WHERE run_id=?1 AND version=?2 AND state='deciding'",params![id,version,error]).map_err(db_err)?;
        Ok(())
    }
    pub(crate) async fn apply_proposal(&self, run_id: &str, proposal: Proposal) -> Result<u64> {
        self.apply_proposal_at(run_id, proposal, &crate::workflow::store::workflow_dir())
            .await
    }
    pub(crate) async fn apply_proposal_at(
        &self,
        run_id: &str,
        proposal: Proposal,
        dir: &std::path::Path,
    ) -> Result<u64> {
        let saved = match proposal.changes.as_slice() {
            [Change::Workflow { name, .. }] => Some(crate::workflow::store::load_at(dir, name)),
            _ => None,
        };
        let mut db = self.conn.lock().await;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        use sha2::{Digest, Sha256};
        let body = hex::encode(Sha256::digest(
            serde_json::to_vec(&proposal).map_err(db_err)?,
        ));
        let prev: Option<(String, u64)> = tx
            .query_row(
                "SELECT body,version FROM coord_swarm_proposals WHERE run_id=?1 AND id=?2",
                params![run_id, proposal.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(db_err)?;
        let s = snapshot(&tx, run_id)?;
        if let Some((old, v)) = prev {
            return if old == body && s.state != "deciding" {
                Ok(v)
            } else {
                Err(invalid("Reused proposal ID"))
            };
        }
        if proposal.version != s.version || s.state != "deciding" {
            return Err(invalid(&format!(
                "Stale proposal, current version {}",
                s.version
            )));
        }
        if proposal.reason.trim().is_empty()
            || proposal.id.trim().is_empty()
            || proposal.changes.is_empty()
        {
            return Err(invalid("Missing proposal ID, changes or visible reason"));
        }
        if let [Change::Workflow { step, name, input }] = proposal.changes.as_slice() {
            let manifest = saved.ok_or_else(|| invalid("Expected saved Workflow"))??;
            if s.budget.dispatches_used >= s.budget.dispatches {
                return Err(invalid("Insufficient dispatch budget"));
            }
            if manifest.name != *name
                || s.tasks
                    .iter()
                    .any(|t| t.metadata[WORKFLOW_STEP_KEY] == *step)
            {
                return Err(invalid("Unknown template or duplicate step"));
            }
            let spec = pinned_child(
                &s.spec,
                run_id,
                step,
                ChildSpec::Workflow {
                    approval_version: Some(s.version),
                    manifest,
                    input: input.clone(),
                    budget: s.budget.bounded(s.budget),
                },
            )?;
            reserve_child(&tx, &spec, "approval")?;
            let preview = json!({"run_id":run_id,"step":step,"input":input,"manifest":spec.snapshot["manifest"],"budget":spec.snapshot["budget"],"revision":spec.snapshot["revision"],"authorization":spec.authorization_digest});
            tx.execute("UPDATE coord_swarm SET interruptions=0,state='approval',feedback=?2,version=version+1 WHERE run_id=?1",params![run_id,preview.to_string()]).map_err(db_err)?;
            tx.execute(
                "INSERT INTO coord_swarm_proposals VALUES(?1,?2,?3,?4,'[]',?5)",
                params![run_id, proposal.id, body, proposal.reason, s.version + 1],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            return Ok(s.version + 1);
        }
        let mut state = "waiting";
        let summary = proposal.delivery();
        let mut position = s.tasks.len();
        let mut changed = HashSet::new();
        if let Some(text) = &summary {
            let in_flight:bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM coord_task_runs JOIN coord_run_steps USING(task_id) WHERE run_id=?1 AND status='running')",
                [run_id],|row| row.get(0)).map_err(db_err)?;
            if in_flight || text.trim().is_empty() {
                return Err(invalid("Active attempt or missing summary"));
            }
            let mut completed = HashSet::new();
            let mut missing = HashSet::new();
            let mut cancelled = false;
            for task in &s.tasks {
                let step = task.metadata[WORKFLOW_STEP_KEY]
                    .as_str()
                    .ok_or_else(|| invalid("Missing step"))?;
                match task.status {
                    Status::Skipped => (),
                    Status::Completed
                        if task.result.as_ref().is_some_and(|v| !v.trim().is_empty()) =>
                    {
                        completed.insert(step);
                    }
                    Status::Failed
                    | Status::Cancelled
                    | Status::Completed
                    | Status::Unsatisfiable => {
                        missing.insert(step);
                        cancelled |= task.status == Status::Cancelled;
                    }
                    _ => return Err(invalid("Outstanding work or review")),
                }
            }
            match proposal.changes.as_slice() {
                [Change::Finish {
                    outcome,
                    summary,
                    gaps,
                }] => {
                    if summary.trim().is_empty()
                        || missing.is_empty()
                        || gaps.iter().map(String::as_str).collect::<HashSet<_>>() != missing
                        || !match outcome {
                            Outcome::Partial => !completed.is_empty(),
                            Outcome::Failed => completed.is_empty(),
                            Outcome::Cancelled => cancelled,
                        }
                    {
                        return Err(invalid("Outcome must match results and list every gap"));
                    }
                    state = outcome.state();
                }
                [resolutions @ .., Change::Summarize { evidence, .. }] => {
                    for resolution in resolutions {
                        let Change::Resolve { step, replacement } = resolution else {
                            return Err(invalid("Only resolutions may precede a summary"));
                        };
                        if !missing.remove(step.as_str())
                            || !completed.contains(replacement.as_str())
                            || !s.tasks.iter().any(|task| {
                                task.metadata[WORKFLOW_STEP_KEY] == step.as_str()
                                    && task.status == Status::Failed
                            })
                        {
                            return Err(invalid(
                                "Resolution needs a failed step and completed replacement",
                            ));
                        }
                        tx.execute(
                            "INSERT INTO coord_swarm_resolutions VALUES(?1,?2,?3)",
                            params![run_id, step, replacement],
                        )
                        .map_err(db_err)?;
                    }
                    if completed.is_empty()
                        || !missing.is_empty()
                        || evidence.iter().map(String::as_str).collect::<HashSet<_>>() != completed
                    {
                        return Err(invalid("Incomplete tasks or evidence"));
                    }
                    state = "completed";
                }
                _ => return Err(invalid("Invalid terminal proposal")),
            }
        }
        for change in &proposal.changes {
            if let Change::Modify { step, .. } | Change::Withdraw { step } = change {
                if s.tasks.iter().any(|t| {
                    t.owner.as_deref() == Some(CHILD_OWNER)
                        && t.metadata[WORKFLOW_STEP_KEY] == *step
                }) {
                    return Err(invalid("Cannot rewrite child step"));
                }
            }
            let (step, owner, subject, description, modify) = match change {
                Change::Wait if proposal.changes.len() == 1 => continue,
                Change::Finish { .. } | Change::Summarize { .. } | Change::Resolve { .. }
                    if summary.is_some() =>
                {
                    continue
                }
                Change::Withdraw { step } => {
                    let id = workflow_task_id(run_id, step);
                    if !changed.insert(step)||tx.execute("UPDATE coord_tasks SET status='skipped' WHERE id=?1 AND status='pending' AND started_at IS NULL AND claim_id IS NULL AND NOT EXISTS(SELECT 1 FROM coord_task_runs WHERE task_id=?1)",[id]).map_err(db_err)?!=1{return Err(invalid("Cannot withdraw started or unknown step"))}
                    continue;
                }
                Change::Add {
                    step,
                    owner,
                    task,
                    deliverable,
                    ..
                }
                | Change::Modify {
                    step,
                    owner,
                    task,
                    deliverable,
                    ..
                } => (
                    step,
                    owner.as_str(),
                    task,
                    deliverable.as_str(),
                    matches!(change, Change::Modify { .. }),
                ),
                Change::Clarify { step, question } => {
                    (step, CLARIFY_OWNER, question, "User answer", false)
                }
                _ => return Err(invalid("Wait or summarize must stand alone")),
            };
            if !changed.insert(step)
                || [step.as_str(), subject, description, owner]
                    .iter()
                    .any(|s| s.trim().is_empty())
            {
                return Err(invalid("Duplicate step or missing assignment"));
            }
            let mut metadata = json!({"swarm_run_id":run_id,WORKFLOW_STEP_KEY:step,"managed_by":dispatcher_for(&s.spec.target),"origin_session":s.spec.origin.session});
            metadata[crate::gateway::execution_engine::AUTHOR_USER_KEY] = json!(s.spec.origin.user);
            let team_id = match &s.spec.target {
                RunTarget::Personal { .. } => None,
                RunTarget::Team { team_id, .. } => Some(team_id.clone()),
            };
            if matches!(change, Change::Clarify { .. }) {
                let mut reply = s
                    .spec
                    .origin
                    .reply_to
                    .clone()
                    .filter(|v| v.is_object())
                    .ok_or_else(|| invalid("No clarification route"))?;
                reply["question"] = json!(subject);
                metadata[CLARIFY_META_KEY] = reply;
            } else if !match &s.spec.target {
                RunTarget::Personal { .. } => s.spec.snapshot["roles"].get(owner).is_some(),
                RunTarget::Team { members, .. } => members.contains_key(owner),
            } {
                return Err(invalid("Unauthorized executor"));
            }
            let id = workflow_task_id(run_id, step);
            if modify {
                if tx.execute("UPDATE coord_tasks SET subject=?2,description=?3,owner=?4,metadata=?5 WHERE id=?1 AND status='pending' AND started_at IS NULL AND claim_id IS NULL AND NOT EXISTS(SELECT 1 FROM coord_task_runs WHERE task_id=?1)",params![id,subject,description,owner,metadata.to_string()]).map_err(db_err)?!=1{return Err(invalid("Cannot modify started or unknown step"))}
                tx.execute(
                    "DELETE FROM coord_task_dependencies WHERE task_id=?1",
                    [&id],
                )
                .map_err(db_err)?;
            } else {
                insert_run_task(
                    &tx,
                    &id,
                    &NewCoordTask {
                        team_id,
                        subject: subject.clone(),
                        description: description.into(),
                        owner: Some(owner.into()),
                        priority: Priority::Normal,
                        blocked_by: vec![],
                        metadata,
                    },
                    now_epoch(),
                )?;
                tx.execute(
                    "INSERT INTO coord_run_steps VALUES(?1,?2,?3,?4)",
                    params![run_id, step, position, id],
                )
                .map_err(db_err)?;
                position += 1;
            }
        }
        for change in &proposal.changes {
            if let Change::Add {
                step, depends_on, ..
            }
            | Change::Modify {
                step, depends_on, ..
            } = change
            {
                for dep in depends_on {
                    let exists: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM coord_run_steps WHERE run_id=?1 AND step_id=?2)",
                        params![run_id, dep], |row| row.get(0),
                    ).map_err(db_err)?;
                    if !exists {
                        return Err(invalid("Unknown dependency"));
                    }
                    tx.execute(
                        "INSERT OR IGNORE INTO coord_task_dependencies VALUES(?1,?2)",
                        params![
                            workflow_task_id(run_id, step),
                            workflow_task_id(run_id, dep)
                        ],
                    )
                    .map_err(db_err)?;
                }
            }
        }
        let cycle:bool=tx.query_row("WITH RECURSIVE paths(a,b) AS (SELECT task_id,depends_on FROM coord_task_dependencies JOIN coord_run_steps USING(task_id) WHERE run_id=?1 UNION SELECT a,depends_on FROM paths JOIN coord_task_dependencies ON task_id=b) SELECT EXISTS(SELECT 1 FROM paths WHERE a=b)",[run_id],|r|r.get(0)).map_err(db_err)?;
        if cycle {
            return Err(invalid("Cyclic dependencies"));
        }
        let pending:u32=tx.query_row("SELECT count(*) FROM coord_tasks t JOIN coord_run_steps s ON t.id=s.task_id WHERE s.run_id=?1 AND t.status='pending' AND NOT EXISTS(SELECT 1 FROM coord_children c WHERE c.parent=s.run_id AND c.step=s.step_id)",[run_id],|r|r.get(0)).map_err(db_err)?;
        if summary.is_none()
            && pending > s.budget.dispatches.saturating_sub(s.budget.dispatches_used)
        {
            return Err(invalid("Insufficient dispatch budget"));
        }
        let after = snapshot(&tx, run_id)?;
        if state == "waiting"
            && !after.tasks.iter().any(|t| {
                matches!(
                    t.status,
                    Status::Pending | Status::InProgress | Status::WaitingReview
                ) || t.status == Status::Paused && t.owner.as_deref() == Some(CLARIFY_OWNER)
            })
        {
            return Err(invalid("No wake source after assignment"));
        }
        let version = s.version + 1;
        tx.execute(
            "UPDATE coord_swarm SET interruptions=0,version=?2,state=?3,summary=?4,feedback=NULL WHERE run_id=?1",
            params![run_id, version, state, summary],
        )
        .map_err(db_err)?;
        tx.execute(
            "INSERT INTO coord_swarm_proposals VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                run_id,
                proposal.id,
                body,
                proposal.reason,
                json!(s
                    .tasks
                    .iter()
                    .filter(|t| t.result.is_some())
                    .map(|t| &t.id)
                    .collect::<Vec<_>>())
                .to_string(),
                version
            ],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(version)
    }
}

pub(super) fn run_spec(db: &Connection, id: &str) -> Result<RunSpec> {
    let raw: String = db
        .query_row("SELECT spec FROM coord_runs WHERE run_id=?1", [id], |r| {
            r.get(0)
        })
        .map_err(db_err)?;
    serde_json::from_str(&raw).map_err(db_err)
}
fn reserve_child(db: &Connection, spec: &RunSpec, state: &str) -> Result<()> {
    let changed = db
        .execute(
            "INSERT INTO coord_children(parent,step,spec,state) VALUES(?1,?2,?3,?4)
         ON CONFLICT(parent,step) DO UPDATE SET spec=excluded.spec,state='approval'
         WHERE excluded.state='approval' AND coord_children.state='declined'
           AND coord_children.child IS NULL",
            params![
                spec.parent_run,
                spec.parent_step,
                json!(spec).to_string(),
                state
            ],
        )
        .map_err(db_err)?;
    if changed != 1 {
        return Err(invalid("Child step already reserved"));
    }
    Ok(())
}
// A nested Swarm keeps its approval while a pause is held by an ancestor
// wait task. Check the same tree at selection, commit and failure handling.
fn workflow_parent_ready(db: &Connection, parent: &str) -> Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM coord_swarm WHERE run_id=?1 AND state='approved')
         AND NOT EXISTS(SELECT 1 FROM coord_child_tree tree JOIN coord_tasks t ON t.id=tree.task_id
             WHERE tree.run_id=?1 AND t.status!='pending')",
        [parent],
        |row| row.get(0),
    )
    .map_err(db_err)
}

// Called in the graph transaction, before a single child task can become visible.
pub(super) fn bind_child(db: &Connection, id: &str, spec: &RunSpec) -> Result<()> {
    match (&spec.parent_run, &spec.parent_step) {
        (None, None) => (),
        (Some(parent), Some(step)) => {
            let expected:String=db.query_row("SELECT spec FROM coord_children WHERE parent=?1 AND step=?2 AND state='approved' AND child IS NULL",params![parent,step],|r|r.get(0)).map_err(db_err)?;
            if serde_json::from_str::<RunSpec>(&expected).map_err(db_err)? != *spec {
                return Err(invalid("Changed child grant"));
            }
            let task_id = workflow_task_id(parent, step);
            if spec.kind == RunKind::Workflow {
                if !workflow_parent_ready(db, parent)? {
                    return Err(AlephError::other(
                        "Child launch deferred until parent is ready",
                    ));
                }
                let current = snapshot(db, parent)?;
                let team_id = match &spec.target {
                    RunTarget::Team { team_id, .. } => Some(team_id.clone()),
                    _ => None,
                };
                let task = NewCoordTask {
                    team_id,
                    subject: spec.snapshot["manifest"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .into(),
                    description: spec.snapshot["input"].as_str().unwrap_or_default().into(),
                    owner: Some(CHILD_OWNER.into()),
                    priority: Priority::Normal,
                    blocked_by: vec![],
                    metadata: json!({"swarm_run_id":parent,WORKFLOW_STEP_KEY:step,"managed_by":dispatcher_for(&spec.target),"origin_session":spec.origin.session,crate::gateway::execution_engine::AUTHOR_USER_KEY:spec.origin.user}),
                };
                insert_run_task(db, &task_id, &task, now_epoch())?;
                db.execute(
                    "INSERT INTO coord_run_steps VALUES(?1,?2,?3,?4)",
                    params![parent, step, current.tasks.len(), task_id],
                )
                .map_err(db_err)?;
                db.execute("UPDATE coord_swarm SET state='waiting',feedback=NULL,version=version+1 WHERE run_id=?1",[parent]).map_err(db_err)?;
            }
            let t = load_task(db, &task_id)
                .map_err(db_err)?
                .ok_or_else(|| invalid("Missing parent step"))?;
            if t.status == Status::Paused || t.status.is_blocked_like() {
                return Err(AlephError::other(
                    "Child launch deferred until parent step is ready",
                ));
            }
            if t.status != Status::Pending || t.owner.as_deref() != Some(CHILD_OWNER) {
                return Err(invalid("Parent step unavailable"));
            }
            db.execute(
                "UPDATE coord_children SET child=?3,state='running' WHERE parent=?1 AND step=?2",
                params![parent, step, id],
            )
            .map_err(db_err)?;
        }
        _ => return Err(invalid("Incomplete parent binding")),
    }
    for child in declared_swarms(spec, id)? {
        reserve_child(db, &child, "approved")?;
    }
    Ok(())
}
// Successful waits already contain their child's output. Descend through failed
// waits to recover individual deliverables and gaps before cancelling open work.
fn finish_evidence(db: &Connection, id: &str) -> Result<(bool, Value)> {
    let mut rows = db
        .prepare(
            "WITH RECURSIVE subtree(run_id) AS (
        SELECT ?1
        UNION
        SELECT c.child FROM coord_children c
        JOIN subtree s ON c.parent=s.run_id
        JOIN coord_run_steps w ON w.run_id=c.parent AND w.step_id=c.step
        JOIN coord_tasks t ON t.id=w.task_id
        WHERE c.child IS NOT NULL AND (c.state='running' OR
          (c.state='settled' AND t.status='failed')))
        SELECT s.run_id,s.step_id,s.task_id FROM subtree JOIN coord_run_steps s USING(run_id)
        ORDER BY s.run_id,s.position",
        )
        .map_err(db_err)?;
    let mut results = Vec::new();
    let mut gaps = Vec::new();
    for row in rows
        .query_map([id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(db_err)?
    {
        let (run, step, task) = row.map_err(db_err)?;
        let task = load_task(db, &task)
            .map_err(db_err)?
            .ok_or_else(|| invalid("Missing nested task"))?;
        let mut source = json!({"run_id":run,"step":step,"status":task.status});
        if task.status == Status::Completed
            && task.result.as_deref().is_some_and(|r| !r.trim().is_empty())
        {
            source["result"] = json!(task.result);
            results.push(source);
        } else if task.status != Status::Skipped {
            gaps.push(source);
        }
    }
    Ok((!results.is_empty(), json!({"results":results,"gaps":gaps})))
}
fn workflow_result(db: &Connection, id: &str) -> Result<Option<(bool, String)>> {
    let mut stmt = db
        .prepare("SELECT task_id FROM coord_run_steps WHERE run_id=?1 ORDER BY position")
        .map_err(db_err)?;
    let mut outputs = vec![];
    let mut success = true;
    for row in stmt
        .query_map([id], |r| r.get::<_, String>(0))
        .map_err(db_err)?
    {
        let t = load_task(db, &row.map_err(db_err)?)
            .map_err(db_err)?
            .ok_or_else(|| invalid("Missing child task"))?;
        if !t.status.is_settled() {
            return Ok(None);
        }
        success &= matches!(t.status, Status::Completed | Status::Skipped);
        outputs.push(json!({"task":t.subject,"status":t.status,"result":t.result}));
    }
    Ok(Some((success, json!(outputs).to_string())))
}
impl SqliteCoordTaskStore {
    pub(crate) async fn child_parent(&self, id: &str) -> Result<RunSpec> {
        let db = self.conn.lock().await;
        run_spec(&db, id)
    }
    pub(crate) async fn fail_child_start(&self, spec: &RunSpec, error: &str) -> Result<()> {
        let mut db = self.conn.lock().await;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let parent = spec
            .parent_run
            .as_deref()
            .ok_or_else(|| invalid("Missing parent"))?;
        let step = spec
            .parent_step
            .as_deref()
            .ok_or_else(|| invalid("Missing child step"))?;
        let feedback = format!("Child {step} failed to start: {error}");
        let task_id = workflow_task_id(parent, step);
        // Selection and graph insertion use separate transactions. Do not retire
        // the grant if the parent stopped being runnable between them.
        if spec.kind == RunKind::Workflow && !workflow_parent_ready(&tx, parent)? {
            return Ok(());
        }
        if spec.kind == RunKind::Swarm
            && !load_task(&tx, &task_id)
                .map_err(db_err)?
                .is_some_and(|task| task.status == Status::Pending)
        {
            return Ok(());
        }
        let changed = tx
            .execute(
                "UPDATE coord_children SET state='failed'
             WHERE parent=?1 AND step=?2 AND child IS NULL AND state='approved'
               AND json_extract(spec,'$.authorization_digest')=?3",
                params![parent, step, spec.authorization_digest],
            )
            .map_err(db_err)?;
        if changed == 1 {
            let notified = match spec.kind {
                RunKind::Workflow => tx.execute(
                    "UPDATE coord_swarm SET state='ready',feedback=?2,version=version+1
                     WHERE run_id=?1 AND state='approved'",
                    params![parent, feedback],
                ),
                RunKind::Swarm => tx.execute(
                    "UPDATE coord_tasks SET status='failed',result=?2,completed_at=?3
                     WHERE id=?1 AND status='pending'",
                    params![task_id, feedback, now_epoch()],
                ),
            }
            .map_err(db_err)?;
            if notified != 1 {
                return Ok(());
            }
        }
        tx.commit().map_err(db_err)
    }
    pub(crate) async fn ready_children(&self) -> Result<Vec<RunSpec>> {
        let mut db = self.conn.lock().await;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let entries=tx.prepare("SELECT spec,child FROM coord_children WHERE state IN ('approved','running') ORDER BY rowid DESC").map_err(db_err)?.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?))).map_err(db_err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)?;
        let mut ready = vec![];
        for (raw, child) in entries {
            let spec: RunSpec = serde_json::from_str(&raw).map_err(db_err)?;
            let parent = spec
                .parent_run
                .as_deref()
                .ok_or_else(|| invalid("Missing parent"))?;
            let step = spec
                .parent_step
                .as_deref()
                .ok_or_else(|| invalid("Missing step"))?;
            let task = workflow_task_id(parent, step);
            if child.is_none() && spec.kind == RunKind::Workflow {
                if workflow_parent_ready(&tx, parent)? {
                    ready.push(spec)
                }
                continue;
            }
            let current = load_task(&tx, &task)
                .map_err(db_err)?
                .ok_or_else(|| invalid("Missing child wait"))?;
            if current.status != Status::Pending {
                continue;
            }
            let Some(child) = child else {
                ready.push(spec);
                continue;
            };
            if spec.kind == RunKind::Swarm {
                let (state, feedback): (String, Option<String>) = tx
                    .query_row(
                        "SELECT state,feedback FROM coord_swarm WHERE run_id=?1",
                        [&child],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .map_err(db_err)?;
                if matches!(state.as_str(), "budget" | "approval" | "authority") {
                    let status =
                        json!({"child_run":child,"state":state,"feedback":feedback}).to_string();
                    tx.execute(
                        "UPDATE coord_tasks SET result=?2 WHERE id=?1 AND result IS NOT ?2",
                        params![task, status],
                    )
                    .map_err(db_err)?;
                } else if current.result.is_some() {
                    tx.execute("UPDATE coord_tasks SET result=NULL WHERE id=?1", [&task])
                        .map_err(db_err)?;
                }
            }
            let result=match spec.kind{
                RunKind::Workflow=>workflow_result(&tx,&child)?,
                RunKind::Swarm=>tx.query_row("SELECT state='completed',COALESCE(summary,state) FROM coord_swarm WHERE run_id=?1 AND state IN ('completed','partial','failed','cancelled')",[&child],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(db_err)?,
            };
            if let Some((ok, result)) = result {
                tx.execute(
                    "UPDATE coord_children SET state='settled' WHERE child=?1",
                    [&child],
                )
                .map_err(db_err)?;
                tx.execute("UPDATE coord_tasks SET status=?2,result=?3,completed_at=?4 WHERE id=?1 AND status='pending'",params![task,if ok{"completed"}else{"failed"},result,now_epoch()]).map_err(db_err)?;
            }
        }
        tx.commit().map_err(db_err)?;
        Ok(ready)
    }
}
impl SqliteCoordTaskStore {
    pub(crate) async fn apply_control(&self, c: &VerifiedControl) -> Result<Value> {
        let mut db = self.conn.lock().await;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let id = &c.id;
        let s = snapshot(&tx, id)?;
        if s.spec.origin != c.origin
            || s.spec.snapshot["access"] != c.access
            || c.request.is_empty()
        {
            return Err(invalid("Only the original requester may control this run"));
        }
        if c.action != Control::Status {
            let body = json!(c.action).to_string();
            let fresh = tx
                .execute(
                    "INSERT OR IGNORE INTO coord_run_controls(run_id,request_id,action) VALUES(?2,?1,?3)",
                    params![c.request, id, body],
                )
                .map_err(db_err)?;
            if fresh == 0 {
                let same: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM coord_control_receipts
                            WHERE request_id=?1 AND run_id=?2 AND action=?3)",
                        params![c.request, id, body],
                        |r| r.get(0),
                    )
                    .map_err(db_err)?;
                if !same {
                    return Err(invalid("Reused control message"));
                }
            } else {
                // A child may have settled or been paused since the gateway read it.
                if let (Some(parent), Some(step)) = (&s.spec.parent_run, &s.spec.parent_step) {
                    let live:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM coord_children c
                        JOIN coord_run_steps r ON r.run_id=c.parent AND r.step_id=c.step
                        JOIN coord_tasks t ON t.id=r.task_id
                        WHERE c.child=?1 AND c.parent=?2 AND c.step=?3 AND c.state='running'
                        AND t.status='pending' AND t.owner=?4 AND json_extract(c.spec,'$.authorization_digest')=?5)",
                        params![id,parent,step,CHILD_OWNER,s.spec.authorization_digest],|r|r.get(0)).map_err(db_err)?;
                    if !live {
                        return Err(invalid("Child no longer active"));
                    }
                }
                match &c.action {
                    Control::Approve(token) | Control::Decline(token) => {
                        let accepted = matches!(c.action, Control::Approve(_));
                        let state = if accepted { "approved" } else { "declined" };
                        if s.state != "approval"
                            || tx
                                .execute(
                                    "UPDATE coord_children SET state=?3
                             WHERE parent=?1 AND state='approval' AND child IS NULL
                               AND json_extract(spec,'$.authorization_digest')=?2",
                                    params![id, token, state],
                                )
                                .map_err(db_err)?
                                != 1
                        {
                            return Err(invalid("Stale child approval"));
                        }
                        tx.execute("UPDATE coord_swarm SET state=?2,version=version+1,feedback=?3 WHERE run_id=?1",params![id,if accepted{"approved"}else{"ready"},if accepted{"Approved"}else{"User declined workflow"}]).map_err(db_err)?;
                    }
                    Control::Budget(BudgetDecision::Increase { rounds, dispatches }) => {
                        if s.state != "budget" || *rounds == 0 && *dispatches == 0 {
                            return Err(invalid("Expected positive increase for waiting budget"));
                        }
                        let r = s
                            .budget
                            .rounds
                            .checked_add(*rounds)
                            .ok_or_else(|| invalid("Round overflow"))?;
                        let d = s
                            .budget
                            .dispatches
                            .checked_add(*dispatches)
                            .ok_or_else(|| invalid("Dispatch overflow"))?;
                        tx.execute("UPDATE coord_swarm SET rounds=?2,dispatches=?3,version=version+1,state=CASE WHEN EXISTS(SELECT 1 FROM coord_children WHERE parent=?1 AND state='running') THEN 'waiting' ELSE 'ready' END WHERE run_id=?1",params![id,r,d]).map_err(db_err)?;
                    }
                    Control::Budget(choice) => {
                        let cancel = *choice == BudgetDecision::Cancel;
                        if matches!(
                            s.state.as_str(),
                            "completed" | "cancelled" | "failed" | "partial"
                        ) || !cancel && s.state != "budget"
                        {
                            return Err(invalid("Run cannot be closed"));
                        }
                        let (usable, evidence) = finish_evidence(&tx, id)?;
                        let state = if cancel {
                            "cancelled"
                        } else if !usable {
                            "failed"
                        } else {
                            "partial"
                        };
                        tx.execute("UPDATE coord_swarm SET state=?2,version=version+1,summary=?3 WHERE run_id=?1",params![id,state,format!("{state}: {evidence}")]).map_err(db_err)?;
                        tx.execute("UPDATE coord_tasks SET status='cancelled',completed_at=?2 WHERE id IN (SELECT task_id FROM coord_run_steps WHERE run_id=?1) AND status IN ('pending','in_progress','paused','waiting_review')",params![id,now_epoch()]).map_err(db_err)?;
                        tx.execute("UPDATE coord_children SET state='declined' WHERE parent=?1 AND child IS NULL",[id]).map_err(db_err)?;
                    }
                    Control::Status => unreachable!(),
                }
            }
        }
        let s = snapshot(&tx, id)?;
        let tasks=s.tasks.iter().map(|t|json!({"step":t.metadata[WORKFLOW_STEP_KEY],"status":t.status,"result":t.result})).collect::<Vec<_>>();
        let gaps = s
            .tasks
            .iter()
            .filter(|t| {
                !matches!(t.status, Status::Skipped)
                    && !(t.status == Status::Completed
                        && t.result.as_deref().is_some_and(|r| !r.trim().is_empty()))
            })
            .map(|t| &t.metadata[WORKFLOW_STEP_KEY])
            .collect::<Vec<_>>();
        let summary: Option<String> = tx
            .query_row(
                "SELECT summary FROM coord_swarm WHERE run_id=?1",
                [id],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let wait_reason = if s.state != "budget" {
            None
        } else if s.budget.rounds_used >= s.budget.rounds {
            Some("rounds")
        } else if s.budget.dispatches_used >= s.budget.dispatches {
            Some("dispatches")
        } else {
            Some("session")
        };
        let children=tx.prepare("SELECT step,child,state FROM coord_children WHERE parent=?1").map_err(db_err)?.query_map([id],|r|Ok(json!({"step":r.get::<_,String>(0)?,"id":r.get::<_,Option<String>>(1)?,"state":r.get::<_,String>(2)?}))).map_err(db_err)?.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(
            json!({"run_id":id,"state":s.state,"budget":s.budget,"tasks":tasks,"children":children,"feedback":s.feedback,"gaps":gaps,"summary":summary,"wait_reason":wait_reason}),
        )
    }
}
