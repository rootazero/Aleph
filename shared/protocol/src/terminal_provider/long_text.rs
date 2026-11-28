//! Long private text travels as short JSON tokens. A reader can therefore
//! bound parser scratch and diagnostics before Serde knows the expected type.

use std::fmt;

use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{Text, LABEL};

pub(super) struct Borrowed<'a, const MAX: usize>(pub &'a str);
pub(super) struct Owned<const MAX: usize>(pub String);

impl<const MAX: usize> Serialize for Borrowed<'_, MAX> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        Chunks::<MAX>::serialize(self.0, s)
    }
}

impl<'de, const MAX: usize> Deserialize<'de> for Owned<MAX> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Chunks::<MAX>::deserialize(d).map(Self)
    }
}

pub(super) struct Chunks<const MAX: usize>;

impl<const MAX: usize> Chunks<MAX> {
    pub(super) fn serialize<S: Serializer>(mut value: &str, s: S) -> Result<S::Ok, S::Error> {
        if value.len() > MAX {
            return Err(serde::ser::Error::custom(
                "terminal provider text byte limit",
            ));
        }
        s.collect_seq(std::iter::from_fn(move || {
            if value.is_empty() {
                return None;
            }
            let (chunk, remaining) = value.split_at(value.floor_char_boundary(LABEL));
            value = remaining;
            Some(chunk)
        }))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        d.deserialize_seq(Self)
    }
}

impl<'de, const MAX: usize> Visitor<'de> for Chunks<MAX> {
    type Value = String;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array of short terminal provider strings")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<String, A::Error> {
        let mut value = String::new();
        while let Some(Text(chunk)) = seq.next_element::<Text<LABEL>>()? {
            if chunk.is_empty() || chunk.len() > MAX - value.len() {
                return Err(de::Error::custom(
                    "terminal provider text byte limit or empty chunk",
                ));
            }
            let len = value.len() + chunk.len();
            if len > value.capacity() {
                let target = len.max(value.capacity() * 2).min(MAX);
                value.reserve_exact(target - value.len());
            }
            value.push_str(&chunk);
        }
        // Collection byte budgets use length. Retain only what was decoded.
        Ok(value.into_boxed_str().into_string())
    }
}
