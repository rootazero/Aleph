//! Document editing bindings for the NSH Canvas view.

use aleph_protocol::{
    canvas::{CanvasApplyParams, CanvasEnvelope, CanvasOp, FracIndex},
    jsonrpc::REVISION_CONFLICT,
};
use nsh_core::{JsonValue, prelude::*};
use serde_json::json;
use shared_ui_logic::canvas_ops::{SendQueue, UndoStack, apply_local, invert};

#[class]
pub struct CanvasModel {
    envelope: Option<CanvasEnvelope>,
    history: UndoStack,
    pending: SendQueue,
}

#[class]
impl CanvasModel {
    pub fn new() -> Self {
        Self {
            envelope: None,
            history: UndoStack::new(),
            pending: SendQueue::new(),
        }
    }

    pub fn open(&mut self, reply: JsonValue) -> bool {
        let Ok(envelope) = serde_json::from_value(reply) else {
            return false;
        };
        self.envelope = Some(envelope);
        self.history = UndoStack::new();
        self.pending.clear();
        true
    }

    pub fn document(&self) -> JsonValue {
        json!(self.envelope)
    }

    pub fn asset_limits(&self) -> JsonValue {
        json!({
            "chunk": aleph_protocol::canvas::ASSET_READ_CHUNK_BYTES,
            "uploadChunk": aleph_protocol::canvas::ASSET_PUT_CHUNK_BYTES,
            "max": aleph_protocol::canvas::MAX_ASSET_BYTES,
            "images": aleph_protocol::canvas::ASSET_MIME_TABLE.iter()
                .filter(|(mime, _)| mime.starts_with("image/"))
                .collect::<Vec<_>>(),
        })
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
