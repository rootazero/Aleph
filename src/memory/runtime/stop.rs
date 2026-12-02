//! A source-owned completion receipt for one Memory drain.

use tokio::sync::watch;

use crate::error::AlephError;
use crate::sync_primitives::Arc;

use super::{MemoryRuntime, MemoryState, MemoryStatus};

pub(super) type StopCompletion = watch::Sender<Option<MemoryStatus>>;

pub struct MemoryStopReceipt {
    runtime: Arc<MemoryRuntime>,
    completion: watch::Receiver<Option<MemoryStatus>>,
}

impl MemoryStopReceipt {
    pub(super) fn new(
        runtime: Arc<MemoryRuntime>,
        completion: watch::Receiver<Option<MemoryStatus>>,
    ) -> Self {
        Self {
            runtime,
            completion,
        }
    }

    pub async fn wait(self) -> Result<MemoryStatus, AlephError> {
        let status = self.settle().await?;
        match status.first_error.as_ref() {
            Some(error) => Err(AlephError::other(error.clone())),
            None if status.state == MemoryState::Off => Ok(status),
            None => Err(AlephError::other("Memory cleanup was not confirmed")),
        }
    }

    /// A historical runtime error can survive a successful cleanup retry.
    pub(crate) async fn wait_for_cleanup(self) -> Result<(), AlephError> {
        let status = self.settle().await?;
        if status.state == MemoryState::Off {
            return Ok(());
        }
        Err(AlephError::other(status.first_error.unwrap_or_else(|| {
            "Memory cleanup was not confirmed".into()
        })))
    }

    async fn settle(mut self) -> Result<MemoryStatus, AlephError> {
        loop {
            if let Some(status) = self.completion.borrow_and_update().clone() {
                return Ok(status);
            }
            tokio::select! {
                result = self.completion.changed() => {
                    result.map_err(|_| AlephError::other("Memory stop lost its completion receipt"))?;
                }
                _ = futures::future::poll_fn(|cx| self.runtime.poll_driver(cx)) => {},
            }
        }
    }
}
