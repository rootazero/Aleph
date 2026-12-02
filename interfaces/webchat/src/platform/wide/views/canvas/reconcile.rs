use aleph_protocol::canvas::CanvasUpdated;

use crate::state::canvas::InflightBatch;

pub(super) use shared_ui_logic::canvas_reconcile::Reconcile;

pub(super) fn reconcile(
    revision: u64,
    frame: &CanvasUpdated,
    inflight: Option<&InflightBatch>,
) -> Reconcile {
    shared_ui_logic::canvas_reconcile::reconcile(
        revision,
        frame,
        inflight.map(|batch| (batch.base_revision, batch.ops.as_slice())),
    )
}
