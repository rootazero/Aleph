use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::HarnessError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TurnPhase {
    Model,
    Tools,
}

pub(super) struct PhaseRequest {
    pub(super) phase: TurnPhase,
    pub(super) resume: oneshot::Sender<()>,
}

pub(super) struct PhaseGate(pub(super) mpsc::Sender<PhaseRequest>);

impl PhaseGate {
    pub(super) async fn wait(
        &self,
        phase: TurnPhase,
        cancel: &CancellationToken,
    ) -> Result<(), HarnessError> {
        let (resume, resumed) = oneshot::channel();
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(HarnessError::Cancelled),
            result = async {
                self.0.send(PhaseRequest { phase, resume }).await.map_err(|_| HarnessError::Cancelled)?;
                resumed.await.map_err(|_| HarnessError::Cancelled)
            } => result,
        }
    }
}
