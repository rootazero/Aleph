//! One cumulative, non-executable answer per turn. Only Core supplies envelope metadata.
use super::{
    catalog::{valid_id, valid_layout, Component, Placement, COMPOSITION_VERSION, MAX_COMPONENTS},
    Revision,
};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const MAX_ANSWER_BYTES: usize = 16 * 1024;
pub const MAX_ANSWER_ROWS: usize = 256;
pub const MAX_ANSWER_SNAPSHOTS: u64 = 32;
pub const MAX_ANSWER_MULTIPLIER: u64 = 10_000;
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

// Derived struct decoders also accept positional sequences. Enter via MapAccess
// so the derived field checks still see every key, including duplicates.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an answer object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }
        d.deserialize_map(ObjectVisitor(std::marker::PhantomData))
    }
}

// Apply the stricter rule to shared catalog entries only inside an answer.
fn objects<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Vec<T>, D::Error> {
    Vec::<Object<T>>::deserialize(d).map(|items| items.into_iter().map(|item| item.0).collect())
}

// Keep the wire fields, schema and public struct on a single declaration.
macro_rules! answer_object {
    (
        $(#[derive($schema:ident)])?
        pub struct $name:ident {
            $($(#[$attr:meta])* pub $field:ident: $ty:ty,)*
        }
    ) => {
        #[derive(Clone, Debug, Eq, PartialEq, Serialize $(, $schema)?)]
        #[serde(deny_unknown_fields)]
        pub struct $name { $($(#[$attr])* pub $field: $ty,)* }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                #[derive(Deserialize $(, $schema)?)]
                #[serde(deny_unknown_fields)]
                struct Fields { $($(#[$attr])* $field: $ty,)* }
                let Object(fields) = Object::<Fields>::deserialize(d)?;
                Ok(Self { $($field: fields.$field,)* })
            }
        }
    };
}

answer_object! {
    #[derive(JsonSchema)]
    pub struct AnswerBlock {
        #[schemars(range(min = 2, max = 2))]
        pub catalog_version: u32,
        pub id: String,
        pub fallback: String,
        pub complete: bool,
        #[serde(deserialize_with = "objects")]
        #[schemars(with = "Vec<Placement>", length(min = 1, max = 256))]
        pub layout: Vec<Placement>,
        #[serde(deserialize_with = "objects")]
        #[schemars(schema_with = "answer_components")]
        pub components: Vec<Component>,
        /// Decimal input defaults. An omitted input starts at 1 and stays omitted across snapshots.
        #[serde(deserialize_with = "distinct_inputs")]
        #[schemars(with = "BTreeMap<String, String>")]
        pub inputs: BTreeMap<String, String>,
        #[schemars(length(max = 256))]
        pub series: Vec<AnswerSeries>,
    }
}

fn answer_components(generator: &mut SchemaGenerator) -> Schema {
    let mut item = Component::json_schema(generator);
    if let Some(variants) = item.get_mut("oneOf").and_then(|v| v.as_array_mut()) {
        variants.retain(|v| {
            matches!(
                v["properties"]["type"]["const"].as_str(),
                Some("text" | "input" | "chart" | "table")
            )
        });
    }
    schemars::json_schema!({"type":"array","minItems":1,"maxItems":MAX_COMPONENTS,"items":item})
}

// BTreeMap's default decoder silently replaces repeated input defaults.
fn distinct_inputs<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    struct Inputs;
    impl<'de> serde::de::Visitor<'de> for Inputs {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("unique input defaults")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut inputs = BTreeMap::new();
            while let Some((key, value)) = map.next_entry()? {
                if inputs.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate input"));
                }
            }
            Ok(inputs)
        }
    }
    d.deserialize_map(Inputs)
}

answer_object! {
    #[derive(JsonSchema)]
    pub struct AnswerSeries {
        pub id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub multiplier: Option<String>,
        #[schemars(length(max = 256))]
        pub rows: Vec<AnswerRow>,
    }
}

answer_object! {
    #[derive(JsonSchema)]
    pub struct AnswerRow {
        #[schemars(length(min = 1, max = 64))]
        pub label: String,
        #[schemars(range(min = -9007199254740991i64, max = 9007199254740991i64))]
        pub value: i64,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AnswerError {
    InvalidJson,
    InvalidBlock,
    LimitExceeded,
    StaleRevision,
    Conflict,
    Complete,
}

fn plain(text: &str) -> bool {
    if text.trim().is_empty()
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return false;
    }
    let compact: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    !["<", "](", "&#", "javascript:", "vbscript:", "data:", "://"]
        .iter()
        .any(|s| compact.contains(s))
}

impl AnswerBlock {
    pub fn validate(&self) -> Result<(), AnswerError> {
        use AnswerError::{InvalidBlock, LimitExceeded};
        if self.components.len() > MAX_COMPONENTS
            || self.series.len() > MAX_COMPONENTS
            || self.series.iter().map(|s| s.rows.len()).sum::<usize>() > MAX_ANSWER_ROWS
            || serde_json::to_writer(&mut [0u8; MAX_ANSWER_BYTES][..], self).is_err()
        {
            return Err(LimitExceeded);
        }
        if self.catalog_version != COMPOSITION_VERSION
            || !valid_id(&self.id)
            || !plain(&self.fallback)
            || self.components.is_empty()
            || !valid_layout(&self.components, &self.layout)
        {
            return Err(InvalidBlock);
        }
        let mut inputs = HashSet::new();
        let mut sources = HashSet::new();
        for s in &self.series {
            if !valid_id(&s.id) || !sources.insert(s.id.as_str()) {
                return Err(InvalidBlock);
            }
        }
        for component in &self.components {
            if sources.contains(component.id()) {
                return Err(InvalidBlock);
            }
            match component {
                Component::Input { id, label } if plain(label) => {
                    inputs.insert(id.as_str());
                }
                Component::Text { text, .. } if plain(text) => {}
                Component::Chart { reference, .. } | Component::Table { reference, .. }
                    if sources.contains(reference.as_str()) => {}
                _ => return Err(InvalidBlock),
            }
        }
        for (id, value) in &self.inputs {
            if !inputs.contains(id.as_str())
                || !value.bytes().all(|b| b.is_ascii_digit())
                || !matches!(value.parse::<u64>(), Ok(0..=MAX_ANSWER_MULTIPLIER))
            {
                return Err(InvalidBlock);
            }
        }
        for s in &self.series {
            // Local edits may select any allowed factor, regardless of the initial default.
            let max_magnitude = match &s.multiplier {
                Some(id) if inputs.contains(id.as_str()) => {
                    MAX_SAFE_INTEGER / MAX_ANSWER_MULTIPLIER
                }
                Some(_) => return Err(InvalidBlock),
                None => MAX_SAFE_INTEGER,
            };
            if self.complete && s.rows.is_empty() {
                return Err(InvalidBlock);
            }
            for row in &s.rows {
                if !plain(&row.label)
                    || row.label.chars().count() > 64
                    || row.value.unsigned_abs() > max_magnitude
                {
                    return Err(InvalidBlock);
                }
            }
        }
        Ok(())
    }

    fn extends(&self, old: &Self) -> bool {
        if self.id != old.id || !self.fallback.starts_with(&old.fallback) {
            return false;
        }
        let components: HashMap<_, _> = self.components.iter().map(|c| (c.id(), c)).collect();
        let series: HashMap<_, _> = self.series.iter().map(|s| (&s.id, s)).collect();
        old.components
            .iter()
            .all(|c| match (c, components.get(c.id()).copied()) {
                (Component::Text { text, .. }, Some(Component::Text { text: next, .. })) => {
                    next.starts_with(text)
                }
                (Component::Input { id, .. }, Some(next)) => {
                    c == next && self.inputs.get(id) == old.inputs.get(id)
                }
                (_, Some(next)) => c == next,
                (_, None) => false,
            })
            && old.series.iter().all(|s| {
                series.get(&s.id).is_some_and(|next| {
                    s.multiplier == next.multiplier && next.rows.starts_with(&s.rows)
                })
            })
    }
}

#[derive(Debug, Default)]
pub struct AnswerStream {
    revision: u64,
    current: Option<AnswerBlock>,
}

impl AnswerStream {
    pub fn revision(&self) -> Revision {
        Revision(self.revision)
    }
    pub fn current(&self) -> Option<&AnswerBlock> {
        self.current.as_ref()
    }

    /// Core captures the base revision before submitting a complete snapshot.
    pub fn update(&mut self, base: Revision, bytes: &[u8]) -> Result<Revision, AnswerError> {
        if bytes.len() > MAX_ANSWER_BYTES {
            return Err(AnswerError::LimitExceeded);
        }
        let next: AnswerBlock =
            serde_json::from_slice(bytes).map_err(|_| AnswerError::InvalidJson)?;
        self.update_block(base, next)
    }

    /// For decoded tool arguments. Decode untrusted bytes with `update` to catch duplicate keys.
    pub fn update_block(
        &mut self,
        base: Revision,
        next: AnswerBlock,
    ) -> Result<Revision, AnswerError> {
        if self.current() == Some(&next) && base.0 <= self.revision {
            return Ok(self.revision());
        }
        if base != self.revision() {
            return Err(AnswerError::StaleRevision);
        }
        if self.revision >= MAX_ANSWER_SNAPSHOTS {
            return Err(AnswerError::LimitExceeded);
        }
        next.validate()?;
        if let Some(old) = self.current() {
            if old.complete {
                return Err(AnswerError::Complete);
            }
            if !next.extends(old) {
                return Err(AnswerError::Conflict);
            }
        }
        self.current = Some(next);
        self.revision += 1;
        Ok(self.revision())
    }

    pub fn present(&self, session_instance: &str, run_id: &str) -> Option<PresentedAnswer> {
        Some(PresentedAnswer {
            session_instance: session_instance.into(),
            run_id: run_id.into(),
            revision: self.revision(),
            block: self.current()?.clone(),
        })
    }
}

answer_object! {
    pub struct PresentedAnswer {
        pub session_instance: String,
        pub run_id: String,
        pub revision: Revision,
        pub block: AnswerBlock,
    }
}

pub const CHAT_ANSWER_TOPIC: &str = "stream.chat_answer";

answer_object! {
    pub struct ChatAnswer {
        pub session_key: String,
        pub answer: PresentedAnswer,
    }
}

impl ChatAnswer {
    pub fn is_valid(&self) -> bool {
        self.answer.is_valid_for(&self.session_key)
    }
}

impl PresentedAnswer {
    pub fn is_valid_for(&self, session_key: &str) -> bool {
        !session_key.trim().is_empty()
            && !self.session_instance.trim().is_empty()
            && !self.run_id.trim().is_empty()
            && (1..=MAX_ANSWER_SNAPSHOTS).contains(&self.revision.0)
            && self.block.validate().is_ok()
    }
}

#[cfg(test)]
mod tests;
