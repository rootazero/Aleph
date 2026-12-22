//! Document editing bindings for the NSH Canvas view.

use aleph_protocol::{
    canvas::{CanvasApplyParams, CanvasEnvelope, CanvasOp, CanvasUpdated, FracIndex},
    jsonrpc::REVISION_CONFLICT,
};
use nsh_core::{prelude::*, JsonValue};
use serde_json::json;
use shared_ui_logic::{
    canvas_ops::{apply_local, invert, SendQueue, UndoStack},
    canvas_reconcile::{reconcile, Reconcile},
};

#[class]
pub struct CanvasModel {
    envelope: Option<CanvasEnvelope>,
    history: UndoStack,
    pending: SendQueue,
    observed_revision: u64,
}

#[class]
impl CanvasModel {
    pub fn new() -> Self {
        Self {
            envelope: None,
            history: UndoStack::new(),
            pending: SendQueue::new(),
            observed_revision: 0,
        }
    }

    pub fn open(&mut self, reply: JsonValue) -> bool {
        let Ok(envelope) = serde_json::from_value(reply) else {
            return false;
        };
        self.envelope = Some(envelope);
        self.history.clear();
        self.pending.clear();
        true
    }

    pub fn document(&self) -> JsonValue {
        json!(self.envelope)
    }

    /// Convert a local outline to the deterministic sketch used by Canvas documents.
    pub fn sketch_path(&self, outline: String, shape_id: String, width: f64) -> Option<String> {
        let commands = aleph_protocol::canvas::parse_path_d(&outline).ok()?;
        Some(shared_ui_logic::canvas_sketch::sketch_d(
            &commands, &shape_id, width,
        ))
    }

    pub fn observe(
        &mut self,
        canvas_id: String,
        event: JsonValue,
        apply_incrementally: bool,
    ) -> bool {
        let Ok(frame) = serde_json::from_value::<CanvasUpdated>(event) else {
            return false;
        };
        if frame.canvas_id != canvas_id {
            return false;
        }
        let Some(envelope) = &mut self.envelope else {
            self.observed_revision = self.observed_revision.max(frame.revision);
            return false;
        };
        let inflight = self.pending.inflight();
        let revision = envelope.canvas.revision;
        match reconcile(revision, &frame, inflight.map(|ops| (revision, ops))) {
            Reconcile::DropEcho => false,
            Reconcile::ApplyOps if apply_incrementally && inflight.is_none() => {
                apply_local(&mut envelope.canvas, &frame.ops);
                envelope.canvas.revision = frame.revision;
                true
            }
            Reconcile::ApplyOps | Reconcile::Refetch => {
                self.observed_revision = self.observed_revision.max(frame.revision);
                false
            }
        }
    }

    pub fn needs_refresh(&self) -> bool {
        self.envelope
            .as_ref()
            .is_some_and(|open| open.canvas.revision < self.observed_revision)
    }

    /// Check a fresh authorized read before taking a design history step.
    pub fn design_history_current(&mut self, reply: JsonValue) -> bool {
        let Ok(fresh) = serde_json::from_value::<CanvasEnvelope>(reply) else {
            return false;
        };
        let current = self.pending.inflight().is_none()
            && !self.needs_refresh()
            && self.envelope.as_ref().is_some_and(|open| {
                open.canvas.id == fresh.canvas.id && open.canvas.revision == fresh.canvas.revision
            });
        if !current {
            self.history.clear();
        }
        current
    }

    pub fn refresh_document(&mut self, reply: JsonValue) -> bool {
        let Ok(fresh) = serde_json::from_value::<CanvasEnvelope>(reply) else {
            return false;
        };
        if self.pending.inflight().is_some()
            || !self.envelope.as_ref().is_some_and(|open| {
                open.canvas.id == fresh.canvas.id && open.canvas.revision <= fresh.canvas.revision
            })
        {
            return false;
        }
        self.envelope = Some(fresh);
        true
    }

    pub fn generation_message(&self, frame_id: String) -> Option<String> {
        use aleph_protocol::canvas::{AiFrameStatus, Shape};

        let canvas = &self.envelope.as_ref()?.canvas;
        let Shape::AiImageFrame {
            prompt,
            reference_asset_ids,
            status: AiFrameStatus::Pending,
            ..
        } = canvas.shapes.iter().find(|shape| shape.id() == frame_id)?
        else {
            return None;
        };
        Some(shared_ui_logic::canvas_prompt::generation_message(
            &canvas.id,
            &frame_id,
            prompt,
            reference_asset_ids.len(),
        ))
    }

    pub fn annotation_target(&self, image_id: String) -> JsonValue {
        use aleph_protocol::canvas::Shape;
        use shared_ui_logic::canvas_geometry::{overlaps, raster_dimensions, shape_bounds};

        let Some(canvas) = self.envelope.as_ref().map(|envelope| &envelope.canvas) else {
            return JsonValue::Null;
        };
        let Some(image @ Shape::Image { .. }) =
            canvas.shapes.iter().find(|shape| shape.id() == image_id)
        else {
            return JsonValue::Null;
        };
        let bounds @ [_, _, w, h] = shape_bounds(image);
        if !(w > 0.0 && h > 0.0) {
            return JsonValue::Null;
        }
        let mut marks: Vec<_> = canvas
            .shapes
            .iter()
            .filter(|shape| {
                !matches!(shape, Shape::Image { .. } | Shape::Html { .. })
                    && overlaps(bounds, shape_bounds(shape))
            })
            .collect();
        marks.sort_by(|left, right| {
            left.common()
                .z
                .cmp(&right.common().z)
                .then_with(|| left.id().cmp(right.id()))
        });
        json!({"image": image, "marks": marks, "bounds": bounds, "size": raster_dimensions(w, h)})
    }

    pub fn annotation_message(&self, image_id: String, asset_id: String) -> Option<String> {
        use aleph_protocol::canvas::Shape;

        let canvas = &self.envelope.as_ref()?.canvas;
        let image = canvas.shapes.iter().find(|shape| shape.id() == image_id)?;
        if !matches!(image, Shape::Image { .. }) {
            return None;
        }
        Some(shared_ui_logic::canvas_prompt::annotation_message(
            &canvas.id,
            &image_id,
            shared_ui_logic::canvas_geometry::shape_bounds(image),
            &asset_id,
        ))
    }

    pub fn asset_limits(&self) -> JsonValue {
        json!({
            "chunk": aleph_protocol::canvas::ASSET_READ_CHUNK_BYTES,
            "uploadChunk": aleph_protocol::canvas::ASSET_PUT_CHUNK_BYTES,
            "max": aleph_protocol::canvas::MAX_ASSET_BYTES,
            "htmlMax": aleph_protocol::canvas::MAX_HTML_ASSET_BYTES,
            "images": aleph_protocol::canvas::ASSET_MIME_TABLE.iter()
                .filter(|(mime, _)| mime.starts_with("image/"))
                .collect::<Vec<_>>(),
        })
    }

    pub fn decode_html(&self, encoded: String) -> Option<String> {
        use base64::Engine;

        let limit = aleph_protocol::canvas::MAX_HTML_ASSET_BYTES;
        if encoded.len() > limit.div_ceil(3) * 4 {
            return None;
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()?;
        if bytes.len() > limit {
            return None;
        }
        String::from_utf8(bytes).ok()
    }

    pub fn next_z(&self) -> JsonValue {
        let Some(envelope) = &self.envelope else {
            return JsonValue::Null;
        };
        let top = envelope
            .canvas
            .shapes
            .iter()
            .map(|shape| &shape.common().z)
            .max();
        json!(FracIndex::between(top, None))
    }

    pub fn commit(&mut self, edits: JsonValue) -> JsonValue {
        let Ok(ops) = serde_json::from_value::<Vec<CanvasOp>>(edits) else {
            return JsonValue::Null;
        };
        let Some(envelope) = &self.envelope else {
            return JsonValue::Null;
        };
        if ops.is_empty() {
            return JsonValue::Null;
        }
        self.history
            .record(ops.clone(), invert(&envelope.canvas, &ops));
        self.enqueue(Some(ops))
    }

    pub fn undo(&mut self) -> JsonValue {
        let ops = self.history.undo();
        self.enqueue(ops)
    }

    pub fn redo(&mut self) -> JsonValue {
        let ops = self.history.redo();
        self.enqueue(ops)
    }

    /// Check the authorized read after a lost acknowledgement without touching history or the send queue.
    pub fn design_batch_visible(&self, batch: JsonValue) -> bool {
        let Some(envelope) = &self.envelope else {
            return false;
        };
        let Ok(batch) = serde_json::from_value::<CanvasApplyParams>(batch) else {
            return false;
        };
        let canvas = &envelope.canvas;
        if batch.canvas_id != canvas.id
            || batch.base_revision.checked_add(1) != Some(canvas.revision)
            || batch.ops.is_empty()
        {
            return false;
        }
        let mut expected = canvas.clone();
        apply_local(&mut expected, &batch.ops);
        expected == *canvas
    }

    pub fn acknowledged(&mut self, revision: u64) -> JsonValue {
        if let Some(envelope) = &mut self.envelope {
            envelope.canvas.revision = revision;
        }
        let next = self.pending.on_ack();
        self.parameters(next)
    }

    pub fn rebase(&mut self, reply: JsonValue) -> JsonValue {
        let Ok(mut fresh) = serde_json::from_value::<CanvasEnvelope>(reply) else {
            return JsonValue::Null;
        };
        if !self
            .envelope
            .as_ref()
            .is_some_and(|open| open.canvas.id == fresh.canvas.id)
        {
            return JsonValue::Null;
        }
        let next = self.pending.recover();
        if let Some(ops) = &next {
            apply_local(&mut fresh.canvas, ops);
        }
        self.envelope = Some(fresh);
        self.parameters(next)
    }

    pub fn revision_conflict(&self, code: i32) -> bool {
        code == REVISION_CONFLICT
    }
}

impl CanvasModel {
    fn enqueue(&mut self, ops: Option<Vec<CanvasOp>>) -> JsonValue {
        let (Some(envelope), Some(ops)) = (&mut self.envelope, ops) else {
            return JsonValue::Null;
        };
        if ops.is_empty() {
            return JsonValue::Null;
        }
        apply_local(&mut envelope.canvas, &ops);
        let next = self.pending.push(ops);
        self.parameters(next)
    }

    fn parameters(&self, ops: Option<Vec<CanvasOp>>) -> JsonValue {
        match (&self.envelope, ops) {
            (Some(envelope), Some(ops)) => json!(CanvasApplyParams {
                canvas_id: envelope.canvas.id.clone(),
                base_revision: envelope.canvas.revision,
                ops,
            }),
            _ => JsonValue::Null,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas(revision: u64, title: &str) -> JsonValue {
        json!({"canvas": {
            "id": "cv-one", "title": title, "revision": revision, "shapes": [],
            "created_at_ms": 1, "updated_at_ms": 1,
        }, "selection": []})
    }

    fn rename(title: &str) -> JsonValue {
        json!([{"op": "set_doc_meta", "title": title}])
    }

    fn update(id: &str, revision: u64, title: &str) -> JsonValue {
        json!({"canvas_id": id, "revision": revision, "ops": rename(title)})
    }

    #[test]
    fn design_canvas_pending_batch_requires_matching_document_revision_and_content() {
        let mut model = CanvasModel::new();
        assert!(model.open(canvas(1, "Initial")));
        let batch = model.commit(rename("Mine"));
        for wrong in [canvas(1, "Initial"), canvas(2, "Theirs"), canvas(3, "Mine")] {
            assert!(model.open(wrong));
            assert!(!model.design_batch_visible(batch.clone()));
        }
        assert!(model.open(canvas(2, "Mine")));
        assert!(model.design_batch_visible(batch.clone()));
        let mut other = batch;
        other["canvas_id"] = json!("cv-other");
        assert!(!model.design_batch_visible(other));
        assert!(model.undo().is_null());
    }

    #[test]
    fn design_canvas_history_rejects_stale_undo_and_redo() {
        let mut model = CanvasModel::new();
        assert!(model.open(canvas(1, "Initial")));
        model.commit(rename("My edit"));
        model.acknowledged(2);
        assert!(model.design_history_current(canvas(2, "My edit")));
        model.commit(rename("Second edit"));
        model.acknowledged(3);
        assert_eq!(model.undo()["base_revision"], 3);
        model.acknowledged(4);
        assert!(!model.design_history_current(canvas(5, "Agent edit")));
        assert!(model.undo().is_null());
        assert!(model.redo().is_null());
    }

    #[test]
    fn external_updates_follow_only_the_open_canvas_and_wait_for_optimistic_edits() {
        let mut model = CanvasModel::new();
        assert!(model.open(canvas(1, "Initial")));
        let id = "cv-one".to_string();
        assert!(!model.observe(id.clone(), update("cv-other", 4, "Other document"), true));
        assert!(!model.needs_refresh());
        assert!(model.observe(id.clone(), update("cv-one", 2, "Other editor"), true));
        assert_eq!(model.document()["canvas"]["title"], "Other editor");

        let batch = model.commit(rename("Local edit"));
        assert_eq!(batch["base_revision"], 2);
        assert!(!model.observe(id.clone(), update("cv-one", 3, "Local edit"), true));
        assert!(!model.needs_refresh());
        assert!(!model.observe(id, update("cv-one", 4, "Newer edit"), true));
        assert!(model.needs_refresh());
        assert!(!model.refresh_document(canvas(4, "Newer edit")));
        assert_eq!(model.document()["canvas"]["title"], "Local edit");

        assert!(model.acknowledged(3).is_null());
        assert!(model.needs_refresh());
        assert!(!model.refresh_document(canvas(2, "Stale read")));
        assert!(model.refresh_document(canvas(4, "Newer edit")));
        assert!(!model.needs_refresh());
        assert_eq!(model.document()["canvas"]["title"], "Newer edit");
    }

    #[test]
    fn conflicting_batch_replays_pending_edits_on_current_revision() {
        let mut model = CanvasModel::new();
        assert!(model.open(canvas(1, "Initial")));
        let first = model.commit(rename("First edit"));
        assert_eq!(first["base_revision"], 1);
        assert!(model.commit(rename("Second edit")).is_null());
        assert_eq!(model.document()["canvas"]["revision"], 1);

        let retried = model.rebase(canvas(2, "Other editor"));
        assert_eq!(retried["base_revision"], 2);
        assert_eq!(
            retried["ops"],
            json!([rename("First edit")[0], rename("Second edit")[0]])
        );
        assert_eq!(model.document()["canvas"]["title"], "Second edit");
        assert!(model.acknowledged(3).is_null());
        assert_eq!(model.document()["canvas"]["revision"], 3);
    }
}
