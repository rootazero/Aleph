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

workbench_object! {
    pub struct WorkspaceFeedback {
        #[serde(rename="type", deserialize_with="tag")]
        pub kind: FeedbackKind,
        pub text: String,
        pub selection: Selection,
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Selection {
    pub version: u8,
    pub items: Vec<SelectionItem>,
}

impl<'de> Deserialize<'de> for Selection {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            version: u8,
            items: Vec<SelectionItem>,
        }
        let Object(Fields { version, items }) = Object::deserialize(d)?;
        let selection = Self { version, items };
        if !selection.valid_shape() {
            return Err(de::Error::custom("invalid selection version or range"));
        }
        Ok(selection)
    }
}

impl Selection {
    pub fn valid_shape(&self) -> bool {
        match self.version {
            1 => self.items.iter().all(|item| {
                matches!(
                    (&item.component, &item.range),
                    (Component::Grid, SelectionRange::Cells(_))
                )
            }),
            2 => {
                !self.items.is_empty()
                    && self.items.iter().all(|item| {
                        let (Component::Diff, SelectionRange::Lines(lines)) =
                            (&item.component, &item.range)
                        else {
                            return false;
                        };
                        item.key.kind == super::ResourceKind::Surface
                            && item.revision.0 > 0
                            && item.key.session == lines.owner.session
                            && [
                                &item.key.id,
                                &item.session_instance,
                                &lines.reference,
                                &lines.path,
                                &lines.owner.session,
                                &lines.owner.run,
                                &lines.owner.message,
                                &lines.owner.call,
                            ]
                            .iter()
                            .all(|s| !s.trim().is_empty())
                            && lines.start > 0
                            && lines.start <= lines.end
                            && valid_file_version(&lines.version)
                    })
            }
            3 => {
                (1..=8).contains(&self.items.len())
                    && self.items.iter().enumerate().all(|(index, item)| {
                        if item.component != self.items[0].component
                            || item.revision.0 == 0
                            || [&item.key.session, &item.key.id, &item.session_instance]
                                .iter()
                                .any(|s| s.trim().is_empty())
                            || self.items[..index].iter().any(|previous| {
                                previous.key == item.key && previous.range == item.range
                            })
                        {
                            return false;
                        }
                        match (&item.component, &item.key.kind, &item.range) {
                            (
                                Component::Paragraph,
                                super::ResourceKind::Document,
                                SelectionRange::Paragraph { block },
                            ) => !block.trim().is_empty(),
                            (
                                Component::Chart,
                                super::ResourceKind::Simulation,
                                SelectionRange::Time { symbol, start, end },
                            ) => {
                                !symbol.is_empty()
                                    && symbol.trim() == symbol
                                    && !symbol.contains('"')
                                    && !symbol.chars().any(char::is_control)
                                    && start <= end
                            }
                            _ => false,
                        }
                    })
            }
            4 => {
                let [item] = self.items.as_slice() else {
                    return false;
                };
                let SelectionRange::Evidence {
                    run_id,
                    source_id,
                    digest,
                } = &item.range
                else {
                    return false;
                };
                item.component == Component::Evidence
                    && item.key.kind == super::ResourceKind::Research
                    && item.revision.0 > 0
                    && valid_file_version(digest)
                    // Match the research capture locator byte limit.
                    && [&item.key.session, &item.key.id, &item.session_instance, run_id, source_id]
                        .iter().all(|s| s.len() <= 8192 && !s.trim().is_empty())
            }
            _ => false,
        }
    }
}

pub fn valid_file_version(version: &str) -> bool {
    version.len() == 64 && version.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
}

workbench_object! {
    pub struct SelectionItem {
        #[serde(deserialize_with="key")]
        pub key: ResourceKey,
        pub revision: Revision,
        pub session_instance: String,
        #[serde(deserialize_with="tag")]
        pub component: Component,
        pub range: SelectionRange,
    }
}

workbench_object! {
    pub struct Owner {
        pub session: String,
        pub run: String,
        pub message: String,
        pub call: String,
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Before,
    After,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SelectionRange {
    Evidence {
        run_id: String,
        source_id: String,
        digest: String,
    },
    Cells(CellRange),
    Lines(LineRange),
    Paragraph {
        block: String,
    },
    Time {
        symbol: String,
        #[serde(serialize_with = "timestamp")]
        start: u64,
        #[serde(serialize_with = "timestamp")]
        end: u64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CellRange {
    pub rows: Vec<String>,
    pub columns: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LineRange {
    pub reference: String,
    pub owner: Owner,
    pub path: String,
    pub side: Side,
    pub version: String,
    pub start: u32,
    pub end: u32,
}

fn timestamp<S: serde::Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(value)
}

// Lines use JSON integers. Market timestamps must survive JS round trips as strings.
enum Endpoint {
    Line(u32),
    Time(u64),
}
impl<'de> Deserialize<'de> for Endpoint {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl de::Visitor<'_> for Visitor {
            type Value = Endpoint;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a line number or canonical decimal timestamp")
            }
            fn visit_u64<E: de::Error>(self, n: u64) -> Result<Endpoint, E> {
                u32::try_from(n).map(Endpoint::Line).map_err(E::custom)
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<Endpoint, E> {
                let n = s.parse::<u64>().map_err(E::custom)?;
                if n.to_string() != s {
                    return Err(E::custom("invalid timestamp"));
                }
                Ok(Endpoint::Time(n))
            }
        }
        d.deserialize_any(Visitor)
    }
}

// Decode fields directly. Buffering arbitrary nested content for an internally
// tagged enum would recurse before unknown fields and wrong types are rejected.
impl<'de> Deserialize<'de> for SelectionRange {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
            d: D,
        ) -> Result<Option<T>, D::Error> {
            T::deserialize(d).map(Some)
        }
        fn side<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Side>, D::Error> {
            tag(d).map(Some)
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            #[serde(rename = "type", deserialize_with = "tag")]
            kind: RangeKind,
            #[serde(default, deserialize_with = "present")]
            rows: Option<Vec<String>>,
            #[serde(default, deserialize_with = "present")]
            columns: Option<Vec<String>>,
            #[serde(default, deserialize_with = "present")]
            reference: Option<String>,
            #[serde(default, deserialize_with = "present")]
            owner: Option<Owner>,
            #[serde(default, deserialize_with = "present")]
            path: Option<String>,
            #[serde(default, deserialize_with = "side")]
            side: Option<Side>,
            #[serde(default, deserialize_with = "present")]
            version: Option<String>,
            #[serde(default, deserialize_with = "present")]
            start: Option<Endpoint>,
            #[serde(default, deserialize_with = "present")]
            end: Option<Endpoint>,
            #[serde(default, deserialize_with = "present")]
            block: Option<String>,
            #[serde(default, deserialize_with = "present")]
            symbol: Option<String>,
            #[serde(default, deserialize_with = "present")]
            run_id: Option<String>,
            #[serde(default, deserialize_with = "present")]
            source_id: Option<String>,
            #[serde(default, deserialize_with = "present")]
            digest: Option<String>,
        }
        match Object::<Fields>::deserialize(d)?.0 {
            Fields {
                run_id: None,
                source_id: None,
                digest: None,
                kind: RangeKind::Cells,
                block: None,
                symbol: None,
                rows: Some(rows),
                columns: Some(columns),
                reference: None,
                owner: None,
                path: None,
                side: None,
                version: None,
                start: None,
                end: None,
            } => Ok(Self::Cells(CellRange { rows, columns })),
            Fields {
                run_id: None,
                source_id: None,
                digest: None,
                kind: RangeKind::Lines,
                block: None,
                symbol: None,
                rows: None,
                columns: None,
                reference: Some(reference),
                owner: Some(owner),
                path: Some(path),
                side: Some(side),
                version: Some(version),
                start: Some(Endpoint::Line(start)),
                end: Some(Endpoint::Line(end)),
            } => Ok(Self::Lines(LineRange {
                reference,
                owner,
                path,
                side,
                version,
                start,
                end,
            })),
            Fields {
                run_id: None,
                source_id: None,
                digest: None,
                kind: RangeKind::Paragraph,
                block: Some(block),
                symbol: None,
                rows: None,
                columns: None,
                reference: None,
                owner: None,
                path: None,
                side: None,
                version: None,
                start: None,
                end: None,
            } => Ok(Self::Paragraph { block }),
            Fields {
                run_id: None,
                source_id: None,
                digest: None,
                kind: RangeKind::Time,
                block: None,
                symbol: Some(symbol),
                rows: None,
                columns: None,
                reference: None,
                owner: None,
                path: None,
                side: None,
                version: None,
                start: Some(Endpoint::Time(start)),
                end: Some(Endpoint::Time(end)),
            } => Ok(Self::Time { symbol, start, end }),
            Fields {
                kind: RangeKind::Evidence,
                run_id: Some(run_id),
                source_id: Some(source_id),
                digest: Some(digest),
                block: None,
                symbol: None,
                rows: None,
                columns: None,
                reference: None,
                owner: None,
                path: None,
                side: None,
                version: None,
                start: None,
                end: None,
            } => Ok(Self::Evidence {
                run_id,
                source_id,
                digest,
            }),
            _ => Err(de::Error::custom("invalid selection range")),
        }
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
    Diff,
    Paragraph,
    Chart,
    Evidence,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RangeKind {
    Cells,
    Lines,
    Paragraph,
    Time,
    Evidence,
}

#[cfg(test)]
mod tests;
