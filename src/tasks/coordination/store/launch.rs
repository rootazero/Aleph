//! Atomic session workflow launch. Legacy team runs retain their original rows.
use super::{
    crud,
    helpers::{db_err, now_epoch},
    row_decode::load_task,
    SqliteCoordTaskStore,
};
use crate::error::{AlephError, Result};
use crate::tasks::coordination::{stamp_task_author, task_execution_mode, CoordTask, NewCoordTask};
use crate::workflow::compile::{
    WORKFLOW_DEFINITION_REVISION_KEY, WORKFLOW_RUN_ID_KEY, WORKFLOW_STEP_KEY,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterializedWorkflow {
    pub run_id: String,
    pub task_ids: Vec<String>,
}

pub struct CompiledLaunch {
    pub(crate) run_id: String,
    pub(crate) root: String,
    principal: String,
    scope: String,
    message_id: String,
    pub(crate) revision: String,

    write_id: String,
    archive_enabled: bool,
    pub(crate) snapshot: Value,
    pub(crate) tasks: Vec<NewCoordTask>,
}

fn stable_id(key: Value) -> String {
    let digest = Sha256::digest(key.to_string());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(bytes)
        .into_uuid()
        .to_string()
}

pub(crate) fn step_id(run: &str, step: &str) -> String {
    stable_id(json!(["aleph.workflow.task.v1", run, step]))
}

impl CompiledLaunch {
    pub(crate) fn new(
        root: &str,
        principal: &str,
        scope: &str,
        message_id: &str,
        revision: &str,
        archive: (&str, bool),
        mut snapshot: Value,
    ) -> Result<Self> {
        if [root, principal, scope, message_id, revision]
            .iter()
            .any(|s| s.trim().is_empty())
            || !snapshot.is_object()
        {
            return Err(AlephError::invalid_input(
                "Missing workflow launch identity or snapshot",
            ));
        }
        snapshot.sort_all_objects();
        let run_id = stable_id(json!([
            "aleph.workflow.run.v1",
            root,
            principal,
            scope,
            message_id
        ]));
        Ok(Self {
            run_id,
            root: root.into(),
            principal: principal.into(),
            scope: scope.into(),
            message_id: message_id.into(),
            revision: revision.into(),

            write_id: archive.0.into(),
            archive_enabled: archive.1,
            snapshot,
            tasks: Vec::new(),
        })
    }

    fn resolve(&self) -> Result<(Vec<String>, Vec<NewCoordTask>)> {
        let mut steps = HashMap::<&str, String>::with_capacity(self.tasks.len());
        let mut ids = Vec::with_capacity(self.tasks.len());
        let mut tasks = self.tasks.clone();
        if tasks.is_empty() {
            return Err(AlephError::invalid_input("Empty workflow"));
        }
        for (source, task) in self.tasks.iter().zip(&mut tasks) {
            let step = source.metadata[WORKFLOW_STEP_KEY]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| AlephError::invalid_input("Missing workflow step"))?;
            if task.team_id.is_some()
                || task.metadata[WORKFLOW_RUN_ID_KEY] != self.run_id
                || task.metadata[WORKFLOW_DEFINITION_REVISION_KEY] != self.revision
                || steps.contains_key(step)
            {
                return Err(AlephError::invalid_input(
                    "Inconsistent workflow step identity",
                ));
            }
            task_execution_mode(&task.metadata)?;
            stamp_task_author(&mut task.metadata);
            for dep in &mut task.blocked_by {
                *dep = steps
                    .get(dep.as_str())
                    .ok_or_else(|| {
                        AlephError::invalid_input(
                            "Workflow dependency is outside the preceding graph",
                        )
                    })?
                    .clone();
            }
            let id = step_id(&self.run_id, step);
            steps.insert(step, id.clone());
            ids.push(id);
        }
        Ok((ids, tasks))
    }
}

pub(super) fn load_all(conn: &Connection, ids: &[String]) -> Result<Vec<CoordTask>> {
    ids.iter()
        .map(|id| {
            load_task(conn, id)
                .map_err(db_err)?
                .ok_or_else(|| db_err(format!("Missing workflow task {id}")))
        })
        .collect()
}

pub(super) fn replay(
    conn: &Connection,
    root: &str,
    principal: &str,
    scope: &str,
    message_id: &str,
    created_at: i64,
    plan_digest: &str,
) -> Result<Option<MaterializedWorkflow>> {
    let saved = conn.query_row(
        "SELECT run_id, task_ids, json_extract(snapshot,'$.session_created_at'), json_extract(snapshot,'$.digest')
         FROM coord_workflow_runs WHERE root=?1 AND principal=?2 AND scope=?3 AND message_id=?4",
        params![root, principal, scope, message_id],
        |r| Ok((r.get::<_,String>(0)?, r.get::<_,String>(1)?, r.get::<_,Option<i64>>(2)?, r.get::<_,Option<String>>(3)?)),
    ).optional().map_err(db_err)?;
    let Some((run_id, ids, created, digest)) = saved else {
        return Ok(None);
    };
    if created != Some(created_at) || digest.as_deref() != Some(plan_digest) {
        return Err(AlephError::invalid_input(
            "This message already admitted a different workflow",
        ));
    }
    let task_ids = serde_json::from_str(&ids).map_err(db_err)?;
    Ok(Some(MaterializedWorkflow { run_id, task_ids }))
}

pub(super) async fn commit(
    store: &SqliteCoordTaskStore,
    g: &CompiledLaunch,
) -> Result<MaterializedWorkflow> {
    let (ids, tasks) = g.resolve()?;
    crate::session::continuity::export::mark_source(
        &g.root,
        crate::session::continuity::Source::Task,
    )
    .map_err(db_err)?;
    // The immutable request determines identity. Strategy and other generated
    // task annotations belong to the first successful commit only.
    let identity = match (
        g.snapshot["digest"].as_str(),
        g.snapshot["session_created_at"].as_i64(),
    ) {
        (Some(plan), Some(created)) => json!([plan, created]),
        _ => g.snapshot.clone(),
    };
    let digest = Sha256::digest(json!([g.revision, identity, ids]).to_string());
    let created = {
        let mut conn = store.conn.lock().await;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let inserted = tx
            .execute(
                "INSERT INTO coord_workflow_runs(
                run_id, request_digest, root, principal, scope, message_id,
                revision, snapshot, task_ids, awaiting_loop
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) ON CONFLICT(run_id) DO NOTHING",
                params![
                    g.run_id,
                    digest.as_slice(),
                    g.root,
                    g.principal,
                    g.scope,
                    g.message_id,
                    g.revision,
                    g.snapshot.to_string(),
                    json!(ids).to_string(),
                    g.snapshot["ordered"] == true
                ],
            )
            .map_err(db_err)?;
        if inserted == 1 {
            super::archive::ArchiveTarget::admit(
                &tx,
                &g.run_id,
                &g.root,
                &g.write_id,
                g.archive_enabled,
            )?;
            let now = now_epoch();
            for (id, task) in ids.iter().zip(&tasks) {
                let scope = crate::tasks::coordination::TaskScope::Workflow {
                    root: g.root.clone(),
                    run: g.run_id.clone(),
                    step: task.metadata[WORKFLOW_STEP_KEY]
                        .as_str()
                        .expect("validated step id")
                        .to_owned(),
                };
                crud::insert_task(&tx, id, &scope, task, now)?;
            }
        } else if !tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM coord_workflow_runs
             WHERE run_id=?1 AND request_digest=?2 AND root=?3
               AND principal=?4 AND scope=?5 AND message_id=?6)",
                params![
                    g.run_id,
                    digest.as_slice(),
                    g.root,
                    g.principal,
                    g.scope,
                    g.message_id
                ],
                |r| r.get::<_, bool>(0),
            )
            .map_err(db_err)?
        {
            return Err(AlephError::invalid_input(
                "This message already admitted a different workflow",
            ));
        }
        let rows = load_all(&tx, &ids)?;
        tx.commit().map_err(db_err)?;
        (inserted == 1).then_some(rows)
    };
    if let Some(rows) = created {
        for row in rows {
            store.emit_task_topic(&row, None, "created").await;
        }
    }
    Ok(MaterializedWorkflow {
        run_id: g.run_id.clone(),
        task_ids: ids,
    })
}

pub(super) async fn rows(
    store: &SqliteCoordTaskStore,
    root: &str,
    actor: Option<(&str, &str)>,
    run: Option<&str>,
) -> Result<Vec<CoordTask>> {
    let mut conn = store.conn.lock().await;
    let tx = conn.transaction().map_err(db_err)?;
    let (sql, args): (&str, Vec<&str>) = match (actor, run) {
        (Some((principal, scope)), Some(id)) => (
            "SELECT task_ids FROM coord_workflow_runs
             WHERE root=? AND principal=? AND scope=? AND run_id=?",
            vec![root, principal, scope, id],
        ),
        (Some((principal, scope)), None) => (
            "SELECT task_ids FROM coord_workflow_runs
             WHERE root=? AND principal=? AND scope=? ORDER BY rowid",
            vec![root, principal, scope],
        ),
        (None, Some(id)) => (
            "SELECT task_ids FROM coord_workflow_runs WHERE root=? AND run_id=?",
            vec![root, id],
        ),
        (None, None) => {
            return Err(AlephError::invalid_input(
                "A workflow subscription must identify its run",
            ))
        }
    };
    let mut stmt = tx.prepare_cached(sql).map_err(db_err)?;
    let mut tasks = Vec::new();
    for row in stmt
        .query_map(rusqlite::params_from_iter(args), |row| {
            row.get::<_, String>(0)
        })
        .map_err(db_err)?
    {
        let ids: Vec<String> = serde_json::from_str(&row.map_err(db_err)?).map_err(db_err)?;
        tasks.extend(load_all(&tx, &ids)?);
    }
    // Only history spans both schedulers. Replay and ordered watches use the original launch.
    if let (Some((principal, scope)), None) = (actor, run) {
        let shared = super::runs_graph::personal_workflow_history(&tx, root, principal, scope)?;
        tasks.extend(shared);
        let mut seen = std::collections::HashSet::new();
        tasks.retain(|task| seen.insert(task.id.clone()));
    }
    Ok(tasks)
}
