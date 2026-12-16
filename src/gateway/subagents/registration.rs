use crate::capability::collaboration::source_registration;
use crate::capability::provider::ProviderHandle;
use crate::capability::provider_registry::ProviderRegistration;

pub(crate) fn owns(method: &str) -> bool {
    method == "subagent.tree"
}

pub(crate) fn registration(provider: ProviderHandle) -> ProviderRegistration {
    source_registration("subagents", provider, owns, "subagent_tree", &[])
}
