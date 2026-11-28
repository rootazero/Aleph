//! Private decoding limits. The public PTY types retain their wire behavior.

use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;

use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

use crate::capability::{PtySpawnParams, MAX_PTY_DIMENSION};
use crate::pty::{
    PtyAttachResponse, PtyAttrs, PtyColor, PtyHistoryRequest, PtyHistoryResponse, PtyHistoryRow,
    PtyRowPatch, PtyScreenFrame, PtyScreenPatch, PtySpawnResponse, PtyStyleRun,
    PTY_HISTORY_MAX_ROWS,
};

const CELLS: usize = MAX_PTY_DIMENSION as usize;
const ROW_TEXT: usize = CELLS * 4;
pub(super) const JOURNAL_TEXT: usize = CELLS * (ROW_TEXT + 1);
pub(super) const ID: usize = 256;
pub(super) const LABEL: usize = 4096;
const SPAWN_TEXT: usize = 8 * 1024 * 1024;
const SPAWN_FIELD: usize = 2 * 1024 * 1024;
const SPAWN_ITEMS: usize = SPAWN_TEXT / size_of::<String>();

pub(super) fn text<'de, D: Deserializer<'de>, const MAX: usize>(d: D) -> Result<String, D::Error> {
    Text::<MAX>::deserialize(d).map(|text| text.0)
}

struct Text<const MAX: usize>(String);

struct TextVisitor<const MAX: usize>;

impl<const MAX: usize> Visitor<'_> for TextVisitor<MAX> {
    type Value = Text<MAX>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a string of at most {MAX} UTF-8 bytes")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        if value.len() > MAX {
            return Err(E::invalid_length(value.len(), &self));
        }
        Ok(Text(value.to_owned()))
    }
}

impl<'de, const MAX: usize> Deserialize<'de> for Text<MAX> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_str(TextVisitor::<MAX>)
    }
}

fn optional_text<'de, D: Deserializer<'de>, const MAX: usize>(
    d: D,
) -> Result<Option<String>, D::Error> {
    Option::<Text<MAX>>::deserialize(d).map(|text| text.map(|text| text.0))
}

// SeqAccess calls the seed only when an element is present. Reject an extra
// element before invoking its deserializer, even if its value is malformed.
struct Item<T>(bool, PhantomData<T>);

impl<'de, T: Deserialize<'de>> DeserializeSeed<'de> for Item<T> {
    type Value = T;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<T, D::Error> {
        if !self.0 {
            return Err(de::Error::custom(
                "terminal provider collection element limit",
            ));
        }
        T::deserialize(d)
    }
}

fn sequence<'de, D: Deserializer<'de>, T: Deserialize<'de>, const MAX: usize>(
    d: D,
    bytes_left: usize,
    bytes: fn(&T) -> usize,
) -> Result<Vec<T>, D::Error> {
    struct Sequence<T, const MAX: usize>(usize, fn(&T) -> usize);

    impl<'de, T: Deserialize<'de>, const MAX: usize> Visitor<'de> for Sequence<T, MAX> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "a sequence of at most {MAX} terminal provider entries")
        }

        fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut values = Vec::new();
            while let Some(value) = seq.next_element_seed(Item(values.len() < MAX, PhantomData))? {
                self.0 = self
                    .0
                    .checked_sub((self.1)(&value))
                    .ok_or_else(|| de::Error::custom("terminal provider collection byte limit"))?;
                if values.len() == values.capacity() {
                    let growth = values.capacity().max(4).min(MAX - values.len());
                    values.reserve_exact(growth);
                }
                values.push(value);
            }
            Ok(values)
        }
    }

    d.deserialize_seq(Sequence::<T, MAX>(bytes_left, bytes))
}

// Remote derives keep the shared Rust values and public JSON shape. Only the
// private reader uses these stricter visitors and rejects unknown fields early.
#[derive(Deserialize)]
#[serde(remote = "PtyStyleRun", deny_unknown_fields)]
struct StyleRun {
    #[serde(deserialize_with = "text::<_, ROW_TEXT>")]
    text: String,
    #[serde(default)]
    fg: PtyColor,
    #[serde(default)]
    bg: PtyColor,
    #[serde(default)]
    attrs: PtyAttrs,
}

#[derive(Deserialize)]
struct Run(#[serde(with = "StyleRun")] PtyStyleRun);

fn runs<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PtyStyleRun>, D::Error> {
    sequence::<_, Run, CELLS>(d, ROW_TEXT, |entry| entry.0.text.len())
        .map(|values| values.into_iter().map(|entry| entry.0).collect())
}

#[derive(Deserialize)]
#[serde(remote = "PtyRowPatch", deny_unknown_fields)]
struct RowPatch {
    row: u16,
    #[serde(deserialize_with = "runs")]
    runs: Vec<PtyStyleRun>,
}

#[derive(Deserialize)]
struct Row(#[serde(with = "RowPatch")] PtyRowPatch);

fn rows<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PtyRowPatch>, D::Error> {
    sequence::<_, Row, CELLS>(d, 0, |_| 0)
        .map(|values| values.into_iter().map(|entry| entry.0).collect())
}

#[derive(Deserialize)]
#[serde(remote = "PtyScreenPatch", deny_unknown_fields)]
struct ScreenPatch {
    #[serde(default, deserialize_with = "rows")]
    rows: Vec<PtyRowPatch>,
    cursor: Option<(u16, u16)>,
    alt_screen: Option<bool>,
    #[serde(default, deserialize_with = "optional_text::<_, LABEL>")]
    title: Option<String>,
    cursor_visible: Option<bool>,
    bracketed_paste: Option<bool>,
    #[serde(default, deserialize_with = "optional_text::<_, LABEL>")]
    cwd: Option<String>,
    #[serde(default)]
    bell: bool,
}

#[derive(Deserialize)]
#[serde(remote = "PtyScreenFrame", deny_unknown_fields)]
pub(super) struct ScreenFrame {
    #[serde(deserialize_with = "text::<_, ID>")]
    session_id: String,
    seq: u64,
    rows: u16,
    cols: u16,
    #[serde(with = "ScreenPatch")]
    patch: PtyScreenPatch,
}

#[derive(Deserialize)]
#[serde(remote = "PtyAttachResponse", deny_unknown_fields)]
pub(super) struct Snapshot {
    seq: u64,
    rows: u16,
    cols: u16,
    #[serde(with = "ScreenPatch")]
    patch: PtyScreenPatch,
    scrollback_len: u32,
}

#[derive(Deserialize)]
#[serde(remote = "PtySpawnResponse", deny_unknown_fields)]
pub(super) struct SpawnReply {
    #[serde(deserialize_with = "text::<_, ID>")]
    session_id: String,
    #[serde(deserialize_with = "text::<_, { 128 * 1024 }>")]
    shell: String,
    seq: u64,
    rows: u16,
    cols: u16,
}

#[derive(Deserialize)]
#[serde(remote = "PtyHistoryRequest", deny_unknown_fields)]
pub(super) struct HistoryRequest {
    #[serde(deserialize_with = "text::<_, ID>")]
    session_id: String,
    #[serde(default, deserialize_with = "optional_text::<_, LABEL>")]
    before: Option<String>,
    #[serde(default = "crate::pty::default_history_limit")]
    limit: u16,
}

#[derive(Deserialize)]
#[serde(remote = "PtyHistoryRow", deny_unknown_fields)]
struct HistoryRow {
    #[serde(deserialize_with = "text::<_, 20>")]
    index: String,
    #[serde(deserialize_with = "runs")]
    runs: Vec<PtyStyleRun>,
}

#[derive(Deserialize)]
struct HistoryEntry(#[serde(with = "HistoryRow")] PtyHistoryRow);

fn history_rows<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PtyHistoryRow>, D::Error> {
    sequence::<_, HistoryEntry, { PTY_HISTORY_MAX_ROWS as usize }>(d, 0, |_| 0)
        .map(|values| values.into_iter().map(|entry| entry.0).collect())
}

#[derive(Deserialize)]
#[serde(remote = "PtyHistoryResponse", deny_unknown_fields)]
pub(super) struct History {
    #[serde(deserialize_with = "history_rows")]
    rows: Vec<PtyHistoryRow>,
    #[serde(default, deserialize_with = "optional_text::<_, 20>")]
    older_before: Option<String>,
    evicted: bool,
}

#[derive(Deserialize)]
#[serde(remote = "PtySpawnParams", deny_unknown_fields)]
pub(super) struct SpawnParams {
    #[serde(default, deserialize_with = "optional_text::<_, SPAWN_FIELD>")]
    command: Option<String>,
    #[serde(default, deserialize_with = "args")]
    args: Vec<String>,
    #[serde(default, deserialize_with = "optional_text::<_, SPAWN_FIELD>")]
    cwd: Option<String>,
    #[serde(default, deserialize_with = "environment")]
    env: HashMap<String, String>,
    #[serde(default)]
    rows: u16,
    #[serde(default)]
    cols: u16,
}

fn args<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    sequence::<_, Text<SPAWN_FIELD>, SPAWN_ITEMS>(d, SPAWN_TEXT, |value| value.0.len())
        .map(|values| values.into_iter().map(|value| value.0).collect())
}

fn environment<'de, D: Deserializer<'de>>(d: D) -> Result<HashMap<String, String>, D::Error> {
    struct Environment;

    impl<'de> Visitor<'de> for Environment {
        type Value = HashMap<String, String>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a bounded terminal environment map")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut env = HashMap::new();
            let mut remaining = SPAWN_TEXT;
            let mut count = 0;
            while let Some(Text(key)) = map.next_key_seed(Item::<Text<SPAWN_FIELD>>(
                count < SPAWN_ITEMS / 2,
                PhantomData,
            ))? {
                let Text(value) = map.next_value::<Text<SPAWN_FIELD>>()?;
                remaining = remaining
                    .checked_sub(key.len() + value.len())
                    .ok_or_else(|| de::Error::custom("terminal provider environment byte limit"))?;
                count += 1;
                if env.insert(key, value).is_some() {
                    return Err(de::Error::custom(
                        "duplicate terminal provider environment key",
                    ));
                }
            }
            Ok(env)
        }
    }

    d.deserialize_map(Environment)
}

pub(super) fn operations<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Vec<super::ProviderOperation>, D::Error> {
    sequence::<_, _, 6>(d, 0, |_| 0)
}
