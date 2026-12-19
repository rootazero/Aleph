//! Answer only a delivered question in the authenticated conversation.
use super::{
    admitted, denied, visibility, CoordTaskStatus, CoordTaskStore, Result, RunSpec, RunTarget,
    TeamStore,
};
use crate::gateway::protocol::{JsonRpcResponse, INVALID_PARAMS};
use crate::gateway::session_store::chat_route::{ChatRoute, RouteChange};
use crate::{
    gateway::session_store::SessionStore,
    tasks::coordination::{
        launch::digest, paused_from, CoordTask, CoordTaskUpdate, TaskMetadataUpdate,
    },
    workflow::clarify::{
        clarify_delivered_at, ClarifyTaskMeta, CLARIFY_DELIVERY_PENDING_KEY, CLARIFY_OWNER,
    },
};
use serde_json::{json, Value};

fn answer(
    meta: &ClarifyTaskMeta,
    text: &str,
    explicit: bool,
    choice: Option<usize>,
) -> Option<String> {
    if let Some(index) = choice {
        let label = meta.choices.get(index)?;
        return (explicit && label == text).then(|| label.clone());
    }
    let request = meta.build_request();
    let interpreted = crate::clarification::session::interpret_reply(request.first()?, text);
    if meta.choices.is_empty() {
        return explicit.then_some(interpreted.value);
    }
    // A numeric label can also be another choice's ordinal. Never choose between them.
    let mut matches = meta
        .choices
        .iter()
        .enumerate()
        .filter(|(i, label)| label.as_str() == text || (i + 1).to_string() == text);
    let (_, label) = matches.next()?;
    (matches.next().is_none() && interpreted.value == *label).then_some(interpreted.value)
}

pub(super) fn delivered_question(
    task: &CoordTask,
    user: &str,
    session: &str,
) -> Option<ClarifyTaskMeta> {
    if task.owner.as_deref() != Some(CLARIFY_OWNER)
        || task.metadata["origin_session"] != session
        || task.metadata["author_user_id"] != user
        || clarify_delivered_at(&task.metadata).is_none()
        || task.metadata.get(CLARIFY_DELIVERY_PENDING_KEY).is_some()
        || paused_from(&task.metadata).is_some()
    {
        return None;
    }
    let meta = ClarifyTaskMeta::from_metadata(&task.metadata)?;
    (meta.session_key.is_empty() || meta.session_key == session).then_some(meta)
}

pub(super) async fn authorized(
    spec: &RunSpec,
    task: &CoordTask,
    team: Option<&str>,
    teams: &dyn TeamStore,
    sessions: &dyn SessionStore,
) -> Result<()> {
    crate::workflow::launch::validate_panel_origin(spec, sessions).await?;
    let access = &spec.snapshot["access"];
    let source = spec.snapshot.get("room_origin").unwrap_or(access);
    let legacy = crate::workflow::launch::launch_uses_legacy_authority(
        crate::scope::authority::FireSubject {
            owner: source["owner"].as_str(),
            scope: source["scope"].as_str(),
            author: Some(&spec.origin.user),
            carried_role: access["role"].as_str(),
        },
    )?;
    if access["legacy"] != legacy || spec.authorization_digest.is_empty() {
        return Err(denied());
    }
    match &spec.target {
        RunTarget::Personal { .. } if team.is_none() && task.team_id.is_none() => Ok(()),
        RunTarget::Team { team_id, .. } if task.team_id.as_ref() == Some(team_id) => {
            if team.is_some_and(|id| id != team_id) {
                return Err(denied());
            }
            let current = teams.get_team(team_id).await?.ok_or_else(denied)?;
            if current.status != crate::teams::TeamStatus::Active
                || !visibility::owner_and_scope_visible_to(
                    current.owner_user_id.as_deref(),
                    current.scope_id.as_deref(),
                    &spec.origin.user,
                )
                || team.is_some() && current.scope_id != spec.origin.project
            {
                return Err(denied());
            }
            let mut members = teams.get_members(team_id).await?;
            members.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
            if access["roster"] != digest(json!([current, members])) {
                return Err(denied());
            }
            Ok(())
        }
        _ => Err(denied()),
    }
}

pub enum ChatOrigin<'a> {
    Room(&'a dyn crate::teams::messages::MessageStore),
    Personal(&'a dyn SessionStore),
}

impl ChatOrigin<'_> {
    /// Serialize only stable chat requests. Keep accepted answers behind the live authority check.
    pub async fn dispatch<F: std::future::Future<Output = JsonRpcResponse>>(
        self,
        id: Option<Value>,
        params: &Value,
        session: &str,
        team: Option<&str>,
        send: impl FnOnce(bool) -> F,
    ) -> JsonRpcResponse {
        let Some(request) = params
            .get("request_id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        else {
            return send(false).await;
        };
        let Some(user) = visibility::ambient_principal() else {
            return send(false).await;
        };
        let key = digest(json!([user, session, team, request]));
        let payload = digest(params.clone());
        let change = |finish| RouteChange {
            key: &key,
            payload: &payload,
            finish,
        };
        let apply = async |finish| match &self {
            Self::Room(store) => store.chat_route(change(finish)).await,
            Self::Personal(store) => store.chat_route(session, change(finish)).await,
        };
        let error = |e: crate::error::AlephError| {
            JsonRpcResponse::error(id.clone(), INVALID_PARAMS, e.to_string())
        };
        match apply(None).await {
            Ok(ChatRoute::Ordinary(result)) => return JsonRpcResponse::success(id, result),
            Ok(ChatRoute::Answer) => return send(true).await,
            Ok(_) => (),
            Err(e) => return error(e),
        }
        let response = send(false).await;
        let state = match &response.result {
            Some(value) if value.get("workflow_answer").is_some() => ChatRoute::Answer,
            Some(value) => ChatRoute::Ordinary(value.clone()),
            None => ChatRoute::Failed,
        };
        if let Err(e) = apply(Some(state)).await {
            return error(e);
        }
        response
    }
}

/// `None` leaves an ordinary message with its original chat handler.
pub async fn workflow_answer(
    replay_answer: bool,
    params: &Value,
    text: &str,
    session: &str,
    team: Option<&str>,
    teams: &dyn TeamStore,
    tasks: &dyn CoordTaskStore,
    sessions: &dyn SessionStore,
) -> Result<Option<Value>> {
    let target = params
        .get("reply_to_task_id")
        .map(|v| {
            v.as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(denied)
        })
        .transpose()?;
    // A zero-based index is meaningful only with the task that supplied the choices.
    let choice = params
        .get("reply_choice_index")
        .map(|v| {
            target.ok_or_else(denied)?;
            v.as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(denied)
        })
        .transpose()?;
    let unmatched = || {
        if target.is_some() || replay_answer {
            Err(denied())
        } else {
            Ok(None)
        }
    };
    let message = text.trim();
    if message.is_empty()
        || message.starts_with('/')
        || message.split_whitespace().any(|word| word.starts_with('@'))
    {
        return unmatched();
    }
    let Some(user) = visibility::ambient_principal() else {
        return unmatched();
    };
    let request = params
        .get("request_id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .map(|id| digest(json!([user, session, team, id])));
    let questions = tasks
        .workflow_questions(&user, session, request.as_deref())
        .await?;
    if questions.is_empty() {
        return unmatched();
    }
    let payload = match choice {
        Some(index) => digest(json!([text, target, index])),
        None => digest(json!([text, target])),
    };
    let mut candidates = Vec::new();
    for (spec, task) in questions {
        if spec.origin.user != user
            || spec.origin.session != session
            || spec.parent_run.is_some()
            || spec.snapshot.get("room_command").is_some() != team.is_some()
        {
            continue;
        }
        let Some(meta) = delivered_question(&task, &user, session) else {
            continue;
        };
        let saved = &task.metadata["workflow_answer"];
        if request.is_some() && saved["request"].as_str() == request.as_deref() {
            if saved["payload"] != payload || task.status != CoordTaskStatus::Completed {
                return Err(denied());
            }
            candidates.clear();
            candidates.push((spec, task, meta));
            break;
        }
        if !replay_answer
            && task.status == CoordTaskStatus::Paused
            && target.is_none_or(|id| id == task.id)
        {
            candidates.push((spec, task, meta));
        }
    }
    if candidates.len() != 1 {
        return unmatched();
    }
    let (spec, task, meta) = candidates.pop().ok_or_else(denied)?;
    let Some(value) = answer(
        &meta,
        if choice.is_some() { text } else { message },
        target.is_some(),
        choice,
    ) else {
        return unmatched();
    };
    let sources: &[&str] = if task.team_id.is_some() {
        &["workflow", "tasks", "teams"]
    } else {
        &["workflow", "tasks"]
    };
    admitted(sources, async {
        authorized(&spec, &task, team, teams, sessions).await?;
        if task.status == CoordTaskStatus::Paused {
            let updated = tasks
                .update_task_if_current(
                    &task,
                    CoordTaskUpdate {
                        status: Some(CoordTaskStatus::Completed),
                        result: Some(value),
                        metadata: request.as_ref().map(|id| {
                            TaskMetadataUpdate(
                                json!({"workflow_answer":{"request":id,"payload":payload}}),
                            )
                        }),
                        ..Default::default()
                    },
                )
                .await?;
            if updated.is_none() {
                let current = tasks.get_task(&task.id).await?.ok_or_else(denied)?;
                if request.is_none()
                    || current.status != CoordTaskStatus::Completed
                    || current.metadata["workflow_answer"]
                        != json!({"request":request,"payload":payload})
                {
                    return Err(denied());
                }
            }
        }
        Ok(Some(
            json!({"task_id":task.id,"run_id":task.metadata["workflow_run_id"]}),
        ))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_answer_requires_an_unambiguous_choice_or_targeted_text() {
        let mut meta = ClarifyTaskMeta {
            question: "Which?".into(),
            choices: vec!["4".into(), "6".into()],
            session_key: "s".into(),
            channel_id: String::new(),
            conversation_id: String::new(),
        };
        assert_eq!(answer(&meta, "4", false, None).as_deref(), Some("4"));
        assert_eq!(answer(&meta, "2", false, None).as_deref(), Some("6"));
        assert_eq!(answer(&meta, "unrelated", false, None), None);
        assert_eq!(answer(&meta, "3", true, None), None);
        meta.choices[0] = "2".into();
        assert_eq!(answer(&meta, "2", true, None), None);
        assert_eq!(answer(&meta, "2", false, None), None);
        assert_eq!(answer(&meta, "2", true, Some(0)).as_deref(), Some("2"));
        assert_eq!(answer(&meta, "6", true, Some(1)).as_deref(), Some("6"));
        assert_eq!(answer(&meta, "2", true, Some(1)), None);
        assert_eq!(answer(&meta, "2", true, Some(2)), None);
        assert_eq!(answer(&meta, "2", false, Some(0)), None);
        meta.choices.clear();
        assert_eq!(answer(&meta, "2", true, Some(0)), None);
        assert_eq!(answer(&meta, "unrelated", false, None), None);
        assert_eq!(
            answer(&meta, "targeted text", true, None).as_deref(),
            Some("targeted text")
        );
    }
}
