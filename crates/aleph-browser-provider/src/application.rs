use aleph_browser_provider_ipc::{RuntimeInput, RuntimeSupport};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("application runtime unsupported: {0:?}")]
    Unsupported(RuntimeSupport),
    #[error("application runtime exceeded its resource budget")]
    BudgetExceeded,
    #[error("application runtime timed out")]
    Timeout,
    #[error("application runtime provider failed")]
    ProviderFailed,
}

/// Only a verified isolation adapter can own a running instance. None exists yet.
pub enum AppRuntime {}

impl AppRuntime {
    pub fn support() -> RuntimeSupport {
        // Neither PDF rendering nor ordinary browsing enforces application guarantees.
        RuntimeSupport::default()
    }

    pub fn start(_input: RuntimeInput) -> Result<Self, RuntimeError> {
        Err(RuntimeError::Unsupported(Self::support()))
    }
}

#[cfg(test)]
mod tests;
