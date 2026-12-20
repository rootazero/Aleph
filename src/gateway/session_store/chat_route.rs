//! Persist the ordinary-vs-clarification decision beside the chat, not in coord.db.
use crate::error::{AlephError, Result};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum ChatRoute {
    Pending,
    Ordinary(Value),
    Answer,
    Failed,
}

pub struct RouteChange<'a> {
    pub(crate) key: &'a str,
    pub(crate) payload: &'a str,
    pub(crate) finish: Option<ChatRoute>,
}

impl RouteChange<'_> {
    pub(crate) fn apply(&self, saved: Option<&str>) -> Result<(ChatRoute, Option<String>)> {
        let prior = saved
            .map(serde_json::from_str::<(String, ChatRoute)>)
            .transpose()
            .map_err(route_error)?;
        if let Some((digest, state)) = prior {
            if digest != self.payload && !matches!(state, ChatRoute::Failed) {
                return Err(AlephError::invalid_input(
                    "Chat request ID reused with different content",
                ));
            }
            match (&state, &self.finish) {
                (ChatRoute::Pending, None) => {
                    return Err(AlephError::invalid_input(
                        "Chat delivery pending. Check the conversation before retrying",
                    ))
                }
                (ChatRoute::Pending, Some(_)) | (ChatRoute::Failed, None) => (),
                (_, None) => return Ok((state, None)),
                _ => return Err(AlephError::invalid_input("Chat decision already recorded")),
            }
        } else if self.finish.is_some() {
            return Err(AlephError::invalid_input("Missing chat decision"));
        }
        let next = self.finish.clone().unwrap_or(ChatRoute::Pending);
        let serialized = serde_json::to_string(&(self.payload, &next)).map_err(route_error)?;
        Ok((next, Some(serialized)))
    }

    pub(crate) fn sqlite(&self, db: &mut rusqlite::Connection) -> Result<ChatRoute> {
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(route_error)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS chat_workflow_routes (request TEXT PRIMARY KEY, decision TEXT NOT NULL)").map_err(route_error)?;
        let prior: Option<String> = tx
            .query_row(
                "SELECT decision FROM chat_workflow_routes WHERE request=?1",
                [self.key],
                |row| row.get(0),
            )
            .optional()
            .map_err(route_error)?;
        let (state, write) = self.apply(prior.as_deref())?;
        if let Some(value) = write {
            tx.execute(
                "INSERT OR REPLACE INTO chat_workflow_routes(request,decision) VALUES(?1,?2)",
                [self.key, &value],
            )
            .map_err(route_error)?;
        }
        tx.commit().map_err(route_error)?;
        Ok(state)
    }
}

pub(crate) fn route_error(error: impl std::fmt::Display) -> AlephError {
    AlephError::invalid_input(format!("Cannot verify chat delivery: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sqlite_chat_route_retries_only_uncommitted_sends() {
        let dir = tempfile::tempdir().unwrap();
        let open = || rusqlite::Connection::open(dir.path().join("messages.db")).unwrap();
        let mut first = open();
        let mut second = open();
        let change = |finish| RouteChange {
            key: "request",
            payload: "text",
            finish,
        };
        assert!(matches!(
            change(None).sqlite(&mut first).unwrap(),
            ChatRoute::Pending
        ));
        assert!(change(None).sqlite(&mut second).is_err());
        change(Some(ChatRoute::Failed)).sqlite(&mut first).unwrap();
        assert!(matches!(
            change(None).sqlite(&mut second).unwrap(),
            ChatRoute::Pending
        ));
        let result = json!({"message_id":"one"});
        change(Some(ChatRoute::Ordinary(result.clone())))
            .sqlite(&mut second)
            .unwrap();
        drop(first);
        drop(second);
        assert!(
            matches!(change(None).sqlite(&mut open()).unwrap(), ChatRoute::Ordinary(v) if v==result)
        );
        assert!(RouteChange {
            payload: "different",
            ..change(None)
        }
        .sqlite(&mut open())
        .is_err());
    }
}
