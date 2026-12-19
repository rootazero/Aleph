use crate::capability::collaboration::source_registration;
use crate::capability::provider::ProviderHandle;
use crate::capability::provider_registry::ProviderRegistration;

pub(crate) fn owns(method: &str) -> bool {
    method.starts_with("teams.workflow.") || method.starts_with("workflow.")
}

pub(crate) fn registration(provider: ProviderHandle) -> ProviderRegistration {
    source_registration(
        "workflow",
        provider,
        owns,
        "workflow_step",
        &["tasks", "teams"],
    )
}
