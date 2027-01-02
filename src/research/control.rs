//! Session ownership is rechecked at the gateway and against the original study.
use super::{
    state::{Action, Study},
    store::{Command, Commit, Store},
};
use serde_json::{json, Value};

pub(super) fn notify(commit: &Commit<Study>) {
    if commit.changed {
        let s = &commit.value;
        crate::gateway::event_emitter::research::publish(&s.session_key, &s.study_id, &s.revision);
    }
}
impl Study {
    pub(super) fn snapshot(&self) -> Value {
        json!({"reference": self.reference,"source_scope": self.source_scope,"session_key": self.session_key,"study_id":self.study_id,"run_id":self.run_id,"revision":self.revision,"state":self.state,"brief":self.brief,"questions":self.questions,"sources":self.sources,"findings":self.findings,"reports":self.reports,"decisions":self.decisions,"budget":self.budget,"reason":self.reason})
    }
}

pub(crate) fn rpc(actor: &str, method: &str, params: Value) -> Result<Value, String> {
    handle(&mut Store::open(&super::path()?)?, actor, method, params)
}
pub(crate) fn get_with_selection(actor: &str, params: Value) -> Result<Value, String> {
    handle_with_selection(
        &mut Store::open(&super::path()?)?,
        actor,
        "research.get",
        params,
        true,
    )
}
fn handle(db: &mut Store, actor: &str, method: &str, params: Value) -> Result<Value, String> {
    handle_with_selection(db, actor, method, params, false)
}
pub(super) fn handle_with_selection(
    db: &mut Store,
    actor: &str,
    method: &str,
    params: Value,
    selection: bool,
) -> Result<Value, String> {
    let field = |key: &str| {
        params[key]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("missing {key}"))
    };
    let session = field("session_key")?;
    if actor.is_empty() {
        return Err("missing owner".into());
    }
    let recover = |db: &mut Store, study: Study| -> Result<Study, String> {
        if !study.interrupted() {
            return Ok(study);
        }
        let update = db.change::<Study>(session, &study.study_id, None, |current| {
            if current.owner != actor || !current.interrupted() {
                return Err(format!("revision conflict: {}", current.revision));
            }
            current.reconcile();
            Ok(())
        })?;
        notify(&update);
        Ok(update.value)
    };
    if method == "research.list" {
        let mut items = Vec::new();
        for study in db.list::<Study>(session)? {
            if study.owner == actor {
                items.push(recover(db, study)?.snapshot());
            }
        }
        return Ok(json!({"items":items}));
    }
    let id = field("study_id")?;
    let project = selection && method == "research.get";
    let (study, mut private) = if project {
        db.get_with_privacy::<Study>(session, id)?
    } else {
        (db.get::<Study>(session, id)?, true)
    };
    if study.owner != actor {
        return Err("study unavailable".into());
    }
    let recovered = study.interrupted();
    let mut study = recover(db, study)?;
    if method == "research.get" {
        if !project {
            return Ok(study.snapshot());
        }
        if recovered {
            // Recovery committed a new revision outside the initial read transaction.
            (study, private) = db.get_with_privacy(session, id)?;
            if study.owner != actor {
                return Err("study unavailable".into());
            }
        }
        let mut snapshot = study.snapshot();
        let ids = if private {
            Vec::new()
        } else {
            super::selection::source_ids(actor, session, id, &study)
        };
        snapshot["selection_source_ids"] = json!(ids);
        return Ok(snapshot);
    }
    if method != "research.update" {
        return Err("unsupported operation".into());
    }
    let revision = field("expected_revision")?;
    let command = field("command_id")?;
    let action: Action =
        serde_json::from_value(params["action"].clone()).map_err(|_| "invalid research action")?;
    if let Action::ExportReport { id } = action {
        // Exports are fresh reads. Never replay a previously authorized download.
        if revision != study.revision {
            return Err(format!("revision conflict: {}", study.revision));
        }
        let report = study
            .reports
            .iter()
            .find(|r| r.id == id && !r.stale)
            .ok_or("report unavailable or superseded")?;
        study.check_export()?;
        return Ok(
            json!({"filename":format!("research-{}.md",report.id),"content":report.content}),
        );
    }
    let resume = matches!(action, Action::Resume);
    let payload = params["action"].to_string();
    let commit = db.change::<Study>(
        session,
        id,
        Some(Command {
            actor,
            id: command,
            revision,
            payload: &payload,
        }),
        |s| {
            if s.owner != actor {
                return Err("study unavailable".into());
            }
            s.control(action)
        },
    )?;
    notify(&commit);
    if commit.changed
        && matches!(
            commit.value.state,
            super::state::State::Paused
                | super::state::State::Pausing
                | super::state::State::Stopped
        )
    {
        super::runtime::interrupt(&commit.value.run_id);
    }
    let mut snapshot = commit.value.snapshot();
    if resume && commit.changed {
        snapshot["resume_message"] = commit.value.resume_message().into();
    }
    Ok(snapshot)
}
#[cfg(test)]
mod tests;
