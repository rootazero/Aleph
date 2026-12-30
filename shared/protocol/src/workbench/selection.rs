//! Feedback carries locators only. User-authored strings are never parsed here.
use super::{Object, ResourceKey, Revision};
use serde::{de, Deserialize, Deserializer, Serialize};

fn key<'de, D: Deserializer<'de>>(d: D) -> Result<ResourceKey, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Key {
        session: String,
        #[serde(deserialize_with = "tag")]
        kind: super::ResourceKind,
        id: String,
    }
    let Object(key) = Object::<Key>::deserialize(d)?;
    Ok(ResourceKey {
        session: key.session,
        kind: key.kind,
        id: key.id,
    })
}

// Unit variants would otherwise also accept {"grid": null}.
fn tag<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    T::deserialize(de::value::StringDeserializer::new(String::deserialize(d)?))
}

fn version<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    match u8::deserialize(d)? {
        1 => Ok(1),
        _ => Err(de::Error::custom("unsupported selection version")),
    }
}

workbench_object! {
    pub struct WorkspaceFeedback {
        #[serde(rename="type", deserialize_with="tag")]
        pub kind: FeedbackKind,
        pub text: String,
        pub selection: Selection,
    }
}

workbench_object! {
    pub struct Selection {
        #[serde(deserialize_with="version")]
        pub version: u8,
        pub items: Vec<SelectionItem>,
    }
}

workbench_object! {
    pub struct SelectionItem {
        #[serde(deserialize_with="key")]
        pub key: ResourceKey,
        pub revision: Revision,
        pub session_instance: String,
        #[serde(deserialize_with="tag")]
        pub component: Component,
        pub range: CellRange,
    }
}

workbench_object! {
    pub struct CellRange {
        #[serde(rename="type", deserialize_with="tag")]
        pub kind: RangeKind,
        pub rows: Vec<String>,
        pub columns: Vec<String>,
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackKind {
    WorkspaceFeedback,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Component {
    Grid,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RangeKind {
    Cells,
}

#[cfg(test)]
mod tests;
