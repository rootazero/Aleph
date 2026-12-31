//! Read-only binding for one retained design review and its ordered drawing projections.
use aleph_protocol::{
    canvas::{CanvasDoc, Shape, MAX_DOCUMENT_BYTES},
    workbench::{
        catalog::valid_id,
        design_review::{OptionState, Prototype, Review, Source, MAX_SOURCES},
    },
};
use base64::{engine::general_purpose::STANDARD, Engine};
use nsh_core::{prelude::*, JsonValue};
use serde_json::{json, Map};

const CHUNK_BYTES: usize = 512 * 1024;
const SEGMENT_BYTES: usize = 49152;

/// Read-only local preview of one complete design review.
#[class]
pub struct DesignReviewModel {
    load: Option<Load>,
}

#[class]
impl DesignReviewModel {
    /// Start without an active review.
    pub fn new() -> Self {
        Self { load: None }
    }

    /// Return the next workbench.get fields (caller supplies session and presentation), or null on failure.
    pub fn begin(&mut self, key: JsonValue, reply: JsonValue) -> JsonValue {
        self.load = Load::begin(key, reply);
        self.load.as_ref().map_or(JsonValue::Null, Load::next)
    }

    /// Return the next request fields, true on validated completion, or null and invalidate on error.
    pub fn accept(&mut self, part: JsonValue) -> JsonValue {
        let Some(load) = self.load.as_mut() else {
            return JsonValue::Null;
        };
        if load.append(part).is_none() {
            self.load = None;
            return JsonValue::Null;
        }
        load.next()
    }

    /// Validated review metadata in original option order, without drawings.
    pub fn review(&self) -> JsonValue {
        self.ready()
            .map_or(JsonValue::Null, |load| json!(load.review))
    }

    /// Select one exact source, or null for the derived prototype.
    pub fn preview(&self, source: JsonValue) -> JsonValue {
        self.ready()
            .and_then(|load| load.preview(source))
            .unwrap_or_default()
    }

    /// Local interaction only. Returns target ids in protocol order.
    pub fn visible_targets(&self, source: JsonValue, query: String, expanded: bool) -> JsonValue {
        let Some(demo) = self.ready().and_then(|load| load.prototype(source)) else {
            return JsonValue::Null;
        };
        json!(demo
            .visible_targets(&query, expanded)
            .map(Shape::id)
            .collect::<Vec<_>>())
    }
}

impl DesignReviewModel {
    fn ready(&self) -> Option<&Load> {
        self.load
            .as_ref()
            .filter(|l| l.docs.len() == l.review.sources.len())
    }
}

struct Load {
    instance: String,
    review: Review,
    docs: Vec<CanvasDoc>,
    chunks: Option<usize>,
    bytes: Vec<u8>,
}

impl Load {
    fn begin(key: JsonValue, mut reply: JsonValue) -> Option<Self> {
        let fields = reply.as_object_mut()?;
        let instance = fields.remove("session_instance")?.as_str()?.to_owned();
        let review: Review = serde_json::from_value(fields.remove("review")?).ok()?;
        let valid = |id: &str, revision: u64| {
            id.len() <= 64 && valid_id(id) && (1..=i64::MAX as u64).contains(&revision)
        };
        if !fields.is_empty()
            || instance.trim().is_empty()
            || instance.len() > 256
            || key
                != json!({"session_instance":instance,"review_id":review.review_id,"revision":review.revision})
            || !valid(&review.review_id, review.revision.0)
            || !(2..=MAX_SOURCES).contains(&review.sources.len())
            || review.sources.iter().enumerate().any(|(i, o)| {
                !valid(&o.source.canvas_id, o.source.revision.0)
                    || review.sources[..i].iter().any(|p| p.source == o.source)
            })
        {
            return None;
        }
        Some(Self {
            instance,
            review,
            docs: Vec::new(),
            chunks: None,
            bytes: Vec::new(),
        })
    }

    fn next(&self) -> JsonValue {
        let Some(option) = self.review.sources.get(self.docs.len()) else {
            return json!(true);
        };
        json!({
            "session_instance": self.instance,
            "review_id": self.review.review_id,
            "revision": self.review.revision,
            "source": option.source,
            "chunk": self.bytes.len() / CHUNK_BYTES,
        })
    }

    fn append(&mut self, mut part: JsonValue) -> Option<()> {
        let source = &self.review.sources.get(self.docs.len())?.source;
        let fields = part.as_object_mut()?;
        let data = fields.remove("data")?;
        let chunks = usize::try_from(fields.remove("chunks")?.as_u64()?).ok()?;
        if part != self.next()
            || !(1..=MAX_DOCUMENT_BYTES.div_ceil(CHUNK_BYTES)).contains(&chunks)
            || *self.chunks.get_or_insert(chunks) != chunks
        {
            return None;
        }
        let final_chunk = self.bytes.len() / CHUNK_BYTES + 1 == chunks;
        let start = self.bytes.len();
        let segments = data.as_array()?;
        if segments.is_empty() || segments.len() > CHUNK_BYTES.div_ceil(SEGMENT_BYTES) {
            return None;
        }
        // Vec's geometric growth can otherwise exceed the document limit.
        let bound = CHUNK_BYTES.min(segments.len() * SEGMENT_BYTES);
        if start + bound > MAX_DOCUMENT_BYTES {
            return None;
        }
        self.bytes.try_reserve_exact(bound).ok()?;
        for (i, segment) in segments.iter().enumerate() {
            let encoded = segment.as_str()?;
            let limit = SEGMENT_BYTES.min(CHUNK_BYTES - (self.bytes.len() - start));
            if encoded.is_empty() || encoded.len() > limit.div_ceil(3) * 4 {
                return None;
            }
            let raw = STANDARD.decode(encoded).ok()?;
            if raw.is_empty()
                || raw.len() > limit
                || (i + 1 < segments.len() && raw.len() != SEGMENT_BYTES)
                || self.bytes.len() + raw.len() > MAX_DOCUMENT_BYTES
            {
                return None;
            }
            self.bytes.extend_from_slice(&raw);
        }
        if !final_chunk {
            return (self.bytes.len() - start == CHUNK_BYTES).then_some(());
        }
        self.docs.push(drawing(source, &self.bytes)?);
        self.bytes = Vec::new();
        self.chunks = None;
        if self.docs.len() == self.review.sources.len() {
            self.review.validate(&self.docs).ok()?;
        }
        Some(())
    }

    fn option(&self, source: JsonValue) -> Option<(&OptionState, &CanvasDoc)> {
        let source: Source = serde_json::from_value(source).ok()?;
        self.review
            .sources
            .iter()
            .zip(&self.docs)
            .find(|(o, _)| o.source == source)
    }

    fn prototype(&self, source: JsonValue) -> Option<Prototype<'_>> {
        if source.is_null() {
            self.review.prototype(&self.docs)
        } else {
            self.option(source)?.0.prototype(&self.docs)
        }
        .ok()?
    }

    fn preview(&self, source: JsonValue) -> Option<JsonValue> {
        if !source.is_null() {
            let (option, doc) = self.option(source)?;
            return Some(json!({
                "source": option.source,
                "title": doc.title,
                "shapes": doc.shapes,
                "decks": doc.decks,
                "timeline": doc.timeline,
            }));
        }
        let demo = self.prototype(source)?;
        let shapes: Vec<_> = std::iter::once(&demo.input).chain(demo.targets).collect();
        Some(json!({"source":null,"shapes":shapes}))
    }
}

// Core omits storage metadata. Bind the projection to the verified request identity.
fn drawing(source: &Source, bytes: &[u8]) -> Option<CanvasDoc> {
    let mut fields: Map<String, JsonValue> = serde_json::from_slice(bytes).ok()?;
    let doc = CanvasDoc {
        id: source.canvas_id.clone(),
        revision: source.revision.0,
        title: serde_json::from_value(fields.remove("title")?).ok()?,
        shapes: serde_json::from_value(fields.remove("shapes")?).ok()?,
        decks: serde_json::from_value(fields.remove("decks")?).ok()?,
        timeline: serde_json::from_value(fields.remove("timeline")?).ok()?,
        owner_user_id: None,
        project_id: None,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    fields.is_empty().then_some(doc)
}

#[cfg(test)]
mod tests;
