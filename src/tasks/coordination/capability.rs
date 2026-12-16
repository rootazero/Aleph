use crate::capability::collaboration::source_registration;
use crate::capability::provider::ProviderHandle;
use crate::capability::provider_registry::ProviderRegistration;

pub(crate) fn owns(method: &str) -> bool {
    method.starts_with("teams.task.")
        || matches!(
            method,
            "teams.list_tasks"
                | "teams.create_task"
                | "teams.update_task"
                | "teams.list_task_runs"
                | "teams.add_task_comment"
                | "teams.list_task_comments"
                | "teams.list_task_events"
        )
}

pub(crate) fn registration(provider: ProviderHandle) -> ProviderRegistration {
    source_registration("tasks", provider, owns, "task", &["teams"])
}
