//! Task management tools — create, update, list, wait for coordination tasks.

pub mod create;
pub mod list;
pub mod update;
pub mod wait;

pub use create::{TaskCreateArgs, TaskCreateOutput, TaskCreateTool};
pub use list::{TaskListArgs, TaskListOutput, TaskListTool};
pub use update::{TaskUpdateArgs, TaskUpdateOutput, TaskUpdateTool};
pub use wait::{TaskWaitArgs, TaskWaitOutput, TaskWaitTool};

use crate::tasks::coordination::{CoordTask, TaskScope};

fn session_scope() -> Option<TaskScope> {
    crate::tools::turn_context::current_session_key()
        .filter(|root| !root.trim().is_empty())
        .map(|root| TaskScope::Session { root })
}

/// Workflow steps require run authorization through the workflow interface.
async fn reachable(
    teams: Option<&crate::sync_primitives::Arc<dyn crate::teams::TeamStore>>,
    task: &CoordTask,
) -> bool {
    match &task.scope {
        TaskScope::Session { .. } => session_scope().as_ref() == Some(&task.scope),
        TaskScope::Team { team } => crate::teams::task_team_reachable(teams, Some(team)).await,
        TaskScope::Workflow { .. } | TaskScope::Unattributed => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::session_key::SessionKey;
    use crate::sync_primitives::Arc;
    use crate::tasks::coordination::{store::SqliteCoordTaskStore, CoordTaskStore};
    use crate::tools::{
        turn_context::{TurnContext, TURN_CONTEXT},
        AlephTool,
    };
    use serde_json::json;

    fn turn(agent: &str) -> TurnContext {
        TurnContext {
            session_key: SessionKey::main(agent),
            run_id: String::new(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: None,
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        }
    }

    #[tokio::test]
    async fn scope_session_progress_is_visible_only_to_its_turn() {
        let store = Arc::new(SqliteCoordTaskStore::new(
            rusqlite::Connection::open_in_memory().unwrap(),
        ));
        store.migrate().await.unwrap();
        let create = TaskCreateTool::new(store.clone(), None);
        let list = TaskListTool::new(store.clone());
        let update = TaskUpdateTool::new(store.clone());
        let wait = TaskWaitTool::new(store.clone());
        let args = || {
            serde_json::from_value(json!({"subject":"private", "owner":"worker", "metadata":{"managed_by":"dispatcher", "origin_session":"bob"}})).unwrap()
        };
        assert!(create.call(args()).await.is_err());
        let id = TURN_CONTEXT
            .scope(turn("alice"), create.call(args()))
            .await
            .unwrap()
            .task_id;
        let task = store.get_task(&id).await.unwrap().unwrap();
        assert_eq!(
            task.scope,
            TaskScope::Session {
                root: turn("alice").session_key.to_key_string()
            }
        );
        assert!(!crate::tasks::coordination::managed_by_dispatcher(
            &task.metadata
        ));
        let list_args = TaskListArgs {
            team_id: None,
            status: None,
        };
        let update_args = TaskUpdateArgs {
            task_id: id.clone(),
            status: Some("completed".into()),
            owner: None,
            result: None,
            metadata: None,
        };
        let wait_args = TaskWaitArgs {
            task_ids: Some(vec![id.clone()]),
            team_id: None,
            timeout_seconds: Some(2),
        };
        TURN_CONTEXT
            .scope(turn("bob"), async {
                assert!(list.call(list_args.clone()).await.unwrap().tasks.is_empty());
                assert!(update.call(update_args.clone()).await.is_err());
                let foreign = wait.call(wait_args.clone()).await.unwrap();
                assert!(foreign.summary.contains("not found"));
            })
            .await;
        TURN_CONTEXT
            .scope(turn("alice"), async {
                assert_eq!(list.call(list_args).await.unwrap().tasks[0].id, id);
                let (reported, changed) = tokio::join!(wait.call(wait_args), async {
                    tokio::task::yield_now().await;
                    update.call(update_args).await
                });
                changed.unwrap();
                let reported = reported.unwrap();
                assert!(!reported.timed_out);
                assert_eq!(reported.completed, vec![id]);
            })
            .await;
    }
}
