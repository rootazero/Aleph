//! Immutable design review snapshots. Core supplies authorized, retained canvas
//! revisions and checks the base revision before persisting each transition.
use super::{catalog::valid_id, Object, Revision};
use crate::canvas::{CanvasDoc, Deck, Shape, Timeline};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MAX_SOURCES: usize = 8;
pub const MAX_TARGETS: usize = 32;
pub const MAX_ANNOTATIONS: usize = 64;
pub const MAX_NOTE_BYTES: usize = 2048;
pub const MAX_REVIEW_BYTES: usize = 65536;

workbench_object! {
    pub struct Source {
        pub canvas_id: String,
        pub revision: Revision,
    }
}

workbench_object! {
    pub struct Element {
        pub source: Source,
        pub element_id: String,
    }
}

workbench_object! {
    pub struct Annotation {
        pub id: String,
        pub anchor: Anchor,
        pub text: String,
    }
}

// Object rejects arrays. Decode the tag as a string because Serde's buffered
// enum identifiers also accept numeric variant indices in nested objects.
macro_rules! tagged_object {
    ($name:ident, $tag:literal, $($variant:ident => $wire:literal { $($field:ident: $ty:ty),* }),+ $(,)?) => {
        #[derive(Clone, Debug, Eq, PartialEq, Serialize)]
        #[serde(tag = $tag)]
        pub enum $name { $(#[serde(rename = $wire)] $variant { $($field:$ty),* }),+ }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                #[derive(Deserialize)]
                #[serde(untagged, deny_unknown_fields)]
                enum Fields {
                    $($variant { #[serde(rename = $tag)] tag: String, $($field:$ty),* }),+
                }
                match Object::<Fields>::deserialize(d)?.0 {
                    $(Fields::$variant { tag, $($field),* } if tag == $wire =>
                        Ok(Self::$variant { $($field),* }),)+
                    _ => Err(serde::de::Error::custom(concat!("invalid ", $tag))),
                }
            }
        }
    };
}
tagged_object!(Anchor, "kind",
 Element => "element" { element_id: String },
 Position => "position" { x: u16, y: u16, width: u32, height: u32, element_id: Option<String> },
);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", try_from = "String")]
pub enum Decision {
    Adopt,
    Keep,
    Discard,
}
impl TryFrom<String> for Decision {
    type Error = &'static str;
    fn try_from(s: String) -> Checked<Self> {
        match s.as_str() {
            "adopt" => Ok(Self::Adopt),
            "keep" => Ok(Self::Keep),
            "discard" => Ok(Self::Discard),
            _ => Err("unknown decision"),
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", try_from = "String")]
pub enum Action {
    Filter,
    Toggle,
}
impl TryFrom<String> for Action {
    type Error = &'static str;
    fn try_from(s: String) -> Checked<Self> {
        match s.as_str() {
            "filter" => Ok(Self::Filter),
            "toggle" => Ok(Self::Toggle),
            _ => Err("unknown action"),
        }
    }
}
workbench_object! {
    pub struct Interaction {
        pub input: String,
        pub action: Action,
        pub targets: Vec<String>,
    }
}

workbench_object! {
    pub struct OptionState {
        pub source: Source,
        pub decision: Option<Decision>,
        pub interaction: Option<Interaction>,
        pub annotations: Vec<Annotation>,
    }
}

workbench_object! {
    pub struct Composition {
        pub appearance: Element,
        pub layout: Element,
        pub behavior: Source,
        pub interaction: Interaction,
    }
}

workbench_object! {
    pub struct Review {
        pub review_id: String,
        pub revision: Revision,
        pub sources: Vec<OptionState>,
        pub derived: Option<Composition>,
    }
}

tagged_object!(
    Change,
    "op",
    Decide => "decide" {
        source: Source,
        decision: Decision
    },
    Configure => "configure" {
        source: Source,
        interaction: Interaction
    },
    ClearInteraction => "clear_interaction" { source: Source },
    Annotate => "annotate" {
        source: Source,
        annotation: Annotation
    },
    Compose => "compose" {
        appearance: Element,
        layout: Element,
        behavior: Source
    },
);

type Checked<T> = Result<T, &'static str>;
fn id(value: &str) -> Checked<()> {
    if value.len() > 64 || !valid_id(value) {
        return Err("invalid id");
    }
    Ok(())
}
fn unique<T>(mut matches: impl Iterator<Item = T>) -> Checked<T> {
    let first = matches.next().ok_or("missing reference")?;
    if matches.next().is_some() {
        return Err("ambiguous reference");
    }
    Ok(first)
}
impl Source {
    /// Bind the storage-free drawing projection to the requested revision.
    pub fn decode_drawing(&self, bytes: &[u8]) -> serde_json::Result<CanvasDoc> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Drawing {
            title: String,
            shapes: Vec<Shape>,
            decks: Vec<Deck>,
            // Explicit null is valid, but omission is not.
            #[serde(deserialize_with = "Option::deserialize")]
            timeline: Option<Timeline>,
        }
        let Object(drawing) = serde_json::from_slice::<Object<Drawing>>(bytes)?;
        Ok(CanvasDoc {
            id: self.canvas_id.clone(),
            revision: self.revision.0,
            title: drawing.title,
            shapes: drawing.shapes,
            decks: drawing.decks,
            timeline: drawing.timeline,
            owner_user_id: None,
            project_id: None,
            created_at_ms: 0,
            updated_at_ms: 0,
        })
    }

    fn resolve<'a>(&self, docs: &'a [CanvasDoc]) -> Checked<&'a CanvasDoc> {
        id(&self.canvas_id)?;
        if self.revision.0 == 0 {
            return Err("invalid canvas revision");
        }
        unique(
            docs.iter()
                .filter(|d| d.id == self.canvas_id && d.revision == self.revision.0),
        )
    }
}
fn shape<'a>(doc: &'a CanvasDoc, key: &str) -> Checked<&'a Shape> {
    id(key)?;
    let s = unique(doc.shapes.iter().filter(|s| s.id() == key))?;
    let c = s.common();
    if ![c.x, c.y, c.w, c.h].iter().all(|v| v.is_finite()) || c.w <= 0. || c.h <= 0. {
        return Err("invalid shape bounds");
    }
    label(s)?;
    Ok(s)
}
fn label(s: &Shape) -> Checked<&str> {
    match s {
        Shape::Text { text, .. } | Shape::Note { text, .. } | Shape::Geo { text, .. } => Ok(text),
        _ => Err("unsupported shape"),
    }
}

impl Action {
    fn search_text(self, shape: &Shape) -> Option<String> {
        match self {
            Self::Filter => label(shape).ok().map(str::to_lowercase),
            Self::Toggle => None,
        }
    }

    fn visible(self, text: Option<&str>, query: &str, expanded: bool) -> bool {
        match self {
            Self::Filter => text.is_some_and(|text| text.contains(query)),
            Self::Toggle => expanded,
        }
    }
}

/// Ordered local interaction data for one validated source or derived prototype.
pub struct TargetIndex {
    pub source: Option<Source>,
    action: Action,
    targets: Vec<(String, Option<String>)>,
}

impl TargetIndex {
    pub fn visible_targets(&self, query: &str, expanded: bool) -> impl Iterator<Item = &str> {
        let query = query.to_lowercase();
        self.targets.iter().filter_map(move |(id, text)| {
            self.action
                .visible(text.as_deref(), &query, expanded)
                .then_some(id.as_str())
        })
    }
}

/// Ephemeral render data. Query and expansion state belong to the local view.
pub struct Prototype<'a> {
    pub input: Shape,
    pub action: Action,
    pub targets: Vec<&'a Shape>,
}
impl<'a> Prototype<'a> {
    pub fn visible_targets<'b>(
        &'b self,
        query: &str,
        expanded: bool,
    ) -> impl Iterator<Item = &'a Shape> + 'b {
        let query = query.to_lowercase();
        self.targets.iter().copied().filter(move |s| {
            self.action
                .visible(self.action.search_text(s).as_deref(), &query, expanded)
        })
    }
}
impl OptionState {
    pub fn prototype<'a>(&self, docs: &'a [CanvasDoc]) -> Checked<Option<Prototype<'a>>> {
        let doc = self.source.resolve(docs)?;
        self.interaction
            .as_ref()
            .map(|rule| rule.prototype(doc))
            .transpose()
    }
}

impl Interaction {
    fn prototype<'a>(&self, doc: &'a CanvasDoc) -> Checked<Prototype<'a>> {
        if !(1..=MAX_TARGETS).contains(&self.targets.len()) {
            return Err("invalid target count");
        }
        let input = shape(doc, &self.input)?;
        let mut seen = HashSet::from([&self.input]);
        let mut targets = Vec::new();
        for key in &self.targets {
            if !seen.insert(key) {
                return Err("duplicate target");
            }
            let target = shape(doc, key)?;
            if label(target)?.trim().is_empty() {
                return Err("empty target");
            }
            targets.push(target);
        }
        Ok(Prototype {
            input: input.clone(),
            action: self.action,
            targets,
        })
    }
}
impl Review {
    pub fn new(review_id: String, sources: Vec<Source>, docs: &[CanvasDoc]) -> Checked<Self> {
        if !(2..=MAX_SOURCES).contains(&sources.len()) {
            return Err("invalid source count");
        }
        let review = Self {
            review_id,
            revision: Revision(1),
            sources: sources
                .into_iter()
                .map(|source| OptionState {
                    source,
                    decision: None,
                    interaction: None,
                    annotations: vec![],
                })
                .collect(),
            derived: None,
        };
        review.validate(docs)?;
        Ok(review)
    }
    fn option(&mut self, key: &Source) -> Checked<&mut OptionState> {
        unique(self.sources.iter_mut().filter(|o| o.source == *key))
    }
    /// Only this transition captures a configured rule. Later edits never rebind D.
    pub fn apply(&self, change: Change, docs: &[CanvasDoc]) -> Checked<Self> {
        self.validate(docs)?;
        let mut next = self.clone();
        next.revision.0 = self.revision.0.checked_add(1).ok_or("revision overflow")?;
        match change {
            Change::Decide { source, decision } => next.option(&source)?.decision = Some(decision),
            Change::Configure {
                source,
                interaction,
            } => next.option(&source)?.interaction = Some(interaction),
            Change::ClearInteraction { source } => next.option(&source)?.interaction = None,
            Change::Annotate { source, annotation } => {
                next.option(&source)?.annotations.push(annotation)
            }
            Change::Compose {
                appearance,
                layout,
                behavior,
            } => {
                for key in [&appearance.source, &layout.source, &behavior] {
                    if next.option(key)?.decision == Some(Decision::Discard) {
                        return Err("discarded source");
                    }
                }
                let interaction = next
                    .option(&behavior)?
                    .interaction
                    .clone()
                    .ok_or("missing interaction")?;
                next.derived = Some(Composition {
                    appearance,
                    layout,
                    behavior,
                    interaction,
                });
            }
        }
        next.validate(docs)?;
        Ok(next)
    }
    /// Validate retained snapshots against freshly authorized source revisions.
    pub fn validate(&self, docs: &[CanvasDoc]) -> Checked<()> {
        self.validate_with(docs, |_, _| {})
    }

    /// Collect interaction targets during validation without retaining drawing copies.
    pub fn validated_targets(&self, docs: &[CanvasDoc]) -> Checked<Vec<TargetIndex>> {
        let mut indexes = Vec::new();
        self.validate_with(docs, |source, demo| {
            indexes.push(TargetIndex {
                source: source.cloned(),
                action: demo.action,
                targets: demo
                    .targets
                    .iter()
                    .map(|s| (s.id().to_owned(), demo.action.search_text(s)))
                    .collect(),
            });
        })?;
        Ok(indexes)
    }

    fn validate_with(
        &self,
        docs: &[CanvasDoc],
        mut visit: impl FnMut(Option<&Source>, Prototype<'_>),
    ) -> Checked<()> {
        id(&self.review_id)?;
        if self.revision.0 == 0 || !(2..=MAX_SOURCES).contains(&self.sources.len()) {
            return Err("invalid review");
        }
        let mut ids = HashSet::new();
        for (i, option) in self.sources.iter().enumerate() {
            if self.sources[..i].iter().any(|o| o.source == option.source) {
                return Err("duplicate source");
            }
            let doc = option.source.resolve(docs)?;
            if let Some(rule) = &option.interaction {
                visit(Some(&option.source), rule.prototype(doc)?);
            }
            for note in &option.annotations {
                id(&note.id)?;
                if !ids.insert(&note.id)
                    || ids.len() > MAX_ANNOTATIONS
                    || note.text.trim().is_empty()
                    || note.text.len() > MAX_NOTE_BYTES
                {
                    return Err("invalid annotation");
                }
                let target = match &note.anchor {
                    Anchor::Element { element_id } => Some(element_id),
                    Anchor::Position {
                        x,
                        y,
                        width,
                        height,
                        element_id,
                    } => {
                        if *x > 10000 || *y > 10000 || *width == 0 || *height == 0 {
                            return Err("invalid position");
                        }
                        element_id.as_ref()
                    }
                };
                if let Some(key) = target {
                    shape(doc, key)?;
                }
            }
        }
        if let Some(demo) = self.prototype(docs)? {
            visit(None, demo);
        }
        if serde_json::to_vec(self)
            .map_err(|_| "invalid snapshot")?
            .len()
            > MAX_REVIEW_BYTES
        {
            return Err("review too large");
        }
        Ok(())
    }
    pub fn prototype<'a>(&self, docs: &'a [CanvasDoc]) -> Checked<Option<Prototype<'a>>> {
        let Some(c) = &self.derived else {
            return Ok(None);
        };
        for key in [&c.appearance.source, &c.layout.source, &c.behavior] {
            unique(self.sources.iter().filter(|o| o.source == *key))?;
        }
        let mut demo = c.interaction.prototype(c.behavior.resolve(docs)?)?;
        let mut input =
            shape(c.appearance.source.resolve(docs)?, &c.appearance.element_id)?.clone();
        let layout = shape(c.layout.source.resolve(docs)?, &c.layout.element_id)?.common();
        let common = match &mut input {
            Shape::Text { common, .. } | Shape::Note { common, .. } | Shape::Geo { common, .. } => {
                common
            }
            _ => return Err("unsupported input"),
        };
        // Keep C's local input id distinct from C's targets even when A reuses one.
        *common = layout.clone();
        common.id = c.interaction.input.clone();
        common.parent_id = None;
        common.reveal = None;
        demo.input = input;
        Ok(Some(demo))
    }
}
