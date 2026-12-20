use crate::capability::collaboration::source_registration;
use crate::capability::provider::ProviderHandle;
use crate::capability::provider_registry::ProviderRegistration;

pub(crate) fn owns(method: &str) -> bool {
    method.starts_with("teams.")
        && !crate::tasks::coordination::capability::owns(method)
        && !crate::workflow::capability::owns(method)
}

pub(crate) fn registration(provider: ProviderHandle) -> ProviderRegistration {
    source_registration("teams", provider, owns, "team", &[])
}
