//! Decisions and claims share the coordination database and its write lock.
use super::{
    crud::{insert_task, workflow_task_id},
    helpers::{db_err, now_epoch},
    row_decode::load_task,
    SqliteCoordTaskStore,
};
use crate::{
    error::{AlephError, Result},
    swarm::{Budget, Change, Proposal, Snapshot},
    tasks::coordination::{
        run::{RunSpec, RunTarget},
        CoordTaskStatus as Status, NewCoordTask, Priority,
    },
    workflow::{
        clarify::{CLARIFY_META_KEY, CLARIFY_OWNER},
        WORKFLOW_STEP_KEY,
    },
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::json;
use std::collections::HashSet;

fn invalid(s: &str) -> AlephError {
    AlephError::invalid_input(s.to_owned())
}
pub(super) fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS coord_swarm(
 run_id TEXT PRIMARY KEY REFERENCES coord_runs(run_id), version INTEGER NOT NULL DEFAULT 1,
 state TEXT NOT NULL DEFAULT 'ready', rounds INTEGER NOT NULL, dispatches INTEGER NOT NULL,
 rounds_used INTEGER NOT NULL DEFAULT 0, dispatches_used INTEGER NOT NULL DEFAULT 0, feedback TEXT, summary TEXT);
 CREATE TABLE IF NOT EXISTS coord_swarm_proposals(run_id TEXT REFERENCES coord_swarm(run_id), id TEXT, body TEXT NOT NULL, reason TEXT NOT NULL, evidence TEXT NOT NULL, version INTEGER NOT NULL, PRIMARY KEY(run_id,id));
 CREATE TRIGGER IF NOT EXISTS coord_swarm_feedback AFTER UPDATE OF status,result ON coord_tasks
 WHEN (NEW.status IS NOT OLD.status OR OLD.result IS NOT NEW.result) AND NEW.status!='in_progress'
 BEGIN UPDATE coord_swarm SET version=version+1,state=CASE WHEN state='budget' THEN state ELSE 'ready' END
 WHERE run_id=(SELECT run_id FROM coord_run_steps WHERE task_id=NEW.id) AND state!='completed'; END;").map_err(db_err)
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
    Ok(Snapshot {
        run_id: id.into(),
        spec: serde_json::from_str(&spec).map_err(db_err)?,
        version,
        budget,
        state,
        feedback,
        tasks,
    })
}
pub(super) fn charge_claim(db: &Connection, task: &str) -> Result<bool> {
    let id: Option<String> = db
        .query_row(
            "SELECT run_id FROM coord_swarm JOIN coord_run_steps USING(run_id) WHERE task_id=?1",
            [task],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    let Some(id) = id else { return Ok(true) };
    let ok=db.execute("UPDATE coord_swarm SET dispatches_used=dispatches_used+1 WHERE run_id=?1 AND state NOT IN ('budget','completed') AND dispatches_used<dispatches",[&id]).map_err(db_err)?==1;
    if !ok {
        db.execute(
            "UPDATE coord_swarm SET state='budget' WHERE run_id=?1 AND state!='completed'",
            [&id],
        )
        .map_err(db_err)?;
    }
    Ok(ok)
}
impl SqliteCoordTaskStore {
    pub(crate) async fn wait_for_budget(&self, id: &str) -> Result<()> {
        self.conn
            .lock()
            .await
            .execute(
                "UPDATE coord_swarm SET state='budget' WHERE run_id=?1 AND state!='completed'",
                [id],
            )
            .map_err(db_err)?;
        Ok(())
    }
    #[cfg(test)]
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
                "UPDATE coord_swarm SET version=version+1,state='ready' WHERE state='deciding'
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
    pub(crate) async fn next_available_decision(
        &self,
        teams_enabled: bool,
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
             WHERE state='ready' AND (?1 OR json_type(spec,'$.target.personal')='object')
             ORDER BY rounds_used,s.rowid LIMIT 1",
                [teams_enabled],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        let result = if let Some(id) = id {
            tx.execute(
                "UPDATE coord_swarm SET state='deciding',rounds_used=rounds_used+1 WHERE run_id=?1",
                [&id],
            )
            .map_err(db_err)?;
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
        if let Some((old, v)) = prev {
            return if old == body {
                Ok(v)
            } else {
                Err(invalid("Reused proposal ID"))
            };
        }
        let s = snapshot(&tx, run_id)?;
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
        let mut state = "waiting";
        let mut summary = None;
        let mut position = s.tasks.len();
        let mut changed = HashSet::new();
        for change in &proposal.changes {
            let (step, owner, subject, description, modify) = match change {
                Change::Wait if proposal.changes.len() == 1 => continue,
                Change::Summarize {
                    summary: text,
                    evidence,
                } if proposal.changes.len() == 1 => {
                    let completed: HashSet<_> = s
                        .tasks
                        .iter()
                        .filter(|t| {
                            t.status == Status::Completed
                                && t.result.as_ref().is_some_and(|v| !v.trim().is_empty())
                        })
                        .filter_map(|t| t.metadata[WORKFLOW_STEP_KEY].as_str())
                        .collect();
                    let in_flight:bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM coord_task_runs JOIN coord_run_steps USING(task_id) WHERE run_id=?1 AND status='running')",
                        [run_id],|row| row.get(0)).map_err(db_err)?;
                    if in_flight
                        || text.trim().is_empty()
                        || completed.is_empty()
                        || completed.len()
                            != s.tasks
                                .iter()
                                .filter(|t| t.status != Status::Skipped)
                                .count()
                        || evidence.iter().map(String::as_str).collect::<HashSet<_>>() != completed
                    {
                        return Err(invalid("Incomplete tasks or evidence"));
                    }
                    state = "completed";
                    summary = Some(text);
                    continue;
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
            let mut metadata = json!({"swarm_run_id":run_id,WORKFLOW_STEP_KEY:step,"managed_by":"dispatcher","origin_session":s.spec.origin.session});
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
                insert_task(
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
        let pending:u32=tx.query_row("SELECT count(*) FROM coord_tasks t JOIN coord_run_steps s ON t.id=s.task_id WHERE s.run_id=?1 AND t.status='pending'",[run_id],|r|r.get(0)).map_err(db_err)?;
        if pending > s.budget.dispatches.saturating_sub(s.budget.dispatches_used) {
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
            "UPDATE coord_swarm SET version=?2,state=?3,summary=?4,feedback=NULL WHERE run_id=?1",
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
