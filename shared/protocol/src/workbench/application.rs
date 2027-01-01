//! Static bundle checks only. Core authorizes snapshot access and the host
//! independently enforces runtime isolation and resource limits.
use super::{catalog::valid_id, Object, ResourceKey, ResourceKind, Revision};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{de, Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, HashSet};

const MAX_FILES: usize = 64;
const MAX_BYTES: usize = 2 * 1024 * 1024;
// Match design review's note and source budgets. Bound names separately so
// declarations cannot use the asset byte budget for unbounded metadata.
const MAX_SUMMARY_BYTES: usize = 2048;
const MAX_SOURCES: usize = 8;
const MAX_NAME_BYTES: usize = 256;
const MAX_INPUTS: usize = 32;

type Checked<T> = Result<T, &'static str>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", try_from = "String")]
pub enum AppSummaryReason {
    RemoteReadOnly,
    RuntimeUnavailable,
}

// Serde's default unit variant decoder also accepts externally tagged maps.
impl TryFrom<String> for AppSummaryReason {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "remote_read_only" => Ok(Self::RemoteReadOnly),
            "runtime_unavailable" => Ok(Self::RuntimeUnavailable),
            _ => Err("invalid application summary reason"),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AppSummary {
    pub key: ResourceKey,
    pub revision: Revision,
    pub summary: String,
    pub runnable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<AppSummaryReason>,
}

impl AppSummary {
    pub fn validate(&self) -> Checked<()> {
        validate_application_key(&self.key)?;
        if self.revision.0 == 0
            || !valid_summary(&self.summary)
            || self.runnable != self.reason.is_none()
        {
            return Err("invalid application summary");
        }
        Ok(())
    }
}

impl<'de> Deserialize<'de> for AppSummary {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            #[serde(deserialize_with = "deserialize_application_key")]
            key: ResourceKey,
            revision: Revision,
            summary: String,
            runnable: bool,
            reason: Option<AppSummaryReason>,
        }
        let Object(fields) = Object::<Fields>::deserialize(d)?;
        let summary = Self {
            key: fields.key,
            revision: fields.revision,
            summary: fields.summary,
            runnable: fields.runnable,
            reason: fields.reason,
        };
        summary.validate().map_err(de::Error::custom)?;
        Ok(summary)
    }
}

workbench_object! {
    #[derive(JsonSchema)]
    pub struct AppBundle {
        pub entry: String,
        #[serde(deserialize_with = "deserialize_assets")]
        pub assets: BTreeMap<String, Asset>,
        pub summary: String,
        pub inputs: Vec<InputSpec>,
        pub outputs: Vec<OutputKind>,
        pub sources: Vec<SnapshotRef>,
    }
}

workbench_object! {
    pub struct AppVersion {
        #[serde(deserialize_with = "deserialize_application_key")]
        pub key: ResourceKey,
        pub revision: Revision,
        pub parent: Option<Revision>,
        pub bundle: AppBundle,
        #[serde(deserialize_with = "deserialize_config")]
        pub config: BTreeMap<String, String>,
    }
}

fn deserialize_assets<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, Asset>, D::Error> {
    unique_map(d, MAX_FILES)
}

fn deserialize_config<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    unique_map(d, MAX_INPUTS)
}

fn unique_map<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
    limit: usize,
) -> Result<BTreeMap<String, T>, D::Error> {
    struct Entries<T>(usize, std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Entries<T> {
        type Value = BTreeMap<String, T>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an object with unique keys")
        }
        fn visit_map<M: de::MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut entries = BTreeMap::new();
            while let Some(key) = map.next_key::<String>()? {
                if entries.contains_key(&key) || entries.len() >= self.0 {
                    return Err(de::Error::custom("duplicate key or too many entries"));
                }
                entries.insert(key, map.next_value()?);
            }
            Ok(entries)
        }
    }
    d.deserialize_map(Entries(limit, std::marker::PhantomData))
}

workbench_object! {
    #[derive(JsonSchema)]
    pub struct Asset {
        pub media_type: MediaType,
        pub content: String,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "String")]
#[schemars(!try_from)]
pub enum MediaType {
    #[serde(rename = "text/html")]
    Html,
    #[serde(rename = "text/css")]
    Css,
    #[serde(rename = "text/javascript")]
    JavaScript,
}
impl TryFrom<String> for MediaType {
    type Error = &'static str;
    fn try_from(value: String) -> Checked<Self> {
        match value.as_str() {
            "text/html" => Ok(Self::Html),
            "text/css" => Ok(Self::Css),
            "text/javascript" => Ok(Self::JavaScript),
            _ => Err("unsupported asset media type"),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InputSpec {
    Integer {
        id: String,
        min: u16,
        max: u16,
        default: u16,
    },
    Boolean {
        id: String,
        default: bool,
    },
}

// Internally tagged derives also accept arrays beginning with the variant tag.
impl<'de> Deserialize<'de> for InputSpec {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged, deny_unknown_fields)]
        enum Fields {
            Integer {
                kind: String,
                id: String,
                min: u16,
                max: u16,
                default: u16,
            },
            Boolean {
                kind: String,
                id: String,
                default: bool,
            },
        }
        match Object::<Fields>::deserialize(d)?.0 {
            Fields::Integer {
                kind,
                id,
                min,
                max,
                default,
            } if kind == "integer" => Ok(Self::Integer {
                id,
                min,
                max,
                default,
            }),
            Fields::Boolean { kind, id, default } if kind == "boolean" => {
                Ok(Self::Boolean { id, default })
            }
            _ => Err(de::Error::custom("invalid application input kind")),
        }
    }
}

impl InputSpec {
    fn id(&self) -> &str {
        match self {
            Self::Integer { id, .. } | Self::Boolean { id, .. } => id,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", try_from = "String")]
#[schemars(!try_from)]
pub enum OutputKind {
    Quote,
    SaveVersion,
}
impl TryFrom<String> for OutputKind {
    type Error = &'static str;
    fn try_from(value: String) -> Checked<Self> {
        match value.as_str() {
            "quote" => Ok(Self::Quote),
            "save_version" => Ok(Self::SaveVersion),
            _ => Err("unsupported application output"),
        }
    }
}

/// Outbound projection only. Never accept a snapshot as a source of authority.
#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub key: ResourceKey,
    pub revision: Revision,
    pub bars: Vec<SnapshotBar>,
}

#[derive(Debug, Default, Serialize)]
pub struct SnapshotBar {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open: Option<super::trade::Units>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub high: Option<super::trade::Units>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub low: Option<super::trade::Units>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close: Option<super::trade::Units>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<super::trade::Units>,
}

workbench_object! {
    #[derive(JsonSchema)]
    pub struct SnapshotRef {
        #[schemars(schema_with = "simulation_key_schema")]
        #[serde(deserialize_with = "deserialize_simulation_key")]
        pub key: ResourceKey,
        pub revision: Revision,
        pub fields: Vec<String>,
    }
}

fn typed_key_schema(generator: &mut SchemaGenerator, kind: ResourceKind) -> Schema {
    let mut schema = ResourceKey::json_schema(generator);
    schema.get_mut("properties").unwrap()["kind"] =
        serde_json::json!({"type":"string","enum":[kind]});
    schema
}

pub fn application_key_schema(generator: &mut SchemaGenerator) -> Schema {
    typed_key_schema(generator, ResourceKind::Application)
}

fn simulation_key_schema(generator: &mut SchemaGenerator) -> Schema {
    typed_key_schema(generator, ResourceKind::Simulation)
}

pub fn deserialize_application_key<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<ResourceKey, D::Error> {
    typed_key(d, ResourceKind::Application)
}

fn deserialize_simulation_key<'de, D: Deserializer<'de>>(d: D) -> Result<ResourceKey, D::Error> {
    typed_key(d, ResourceKind::Simulation)
}

fn typed_key<'de, D: Deserializer<'de>>(
    d: D,
    expected: ResourceKind,
) -> Result<ResourceKey, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Key {
        session: String,
        kind: String,
        id: String,
    }
    let Object(Key { session, kind, id }) = Object::<Key>::deserialize(d)?;
    if !matches!(
        (expected, kind.as_str()),
        (ResourceKind::Simulation, "simulation") | (ResourceKind::Application, "application")
    ) {
        return Err(de::Error::custom("unexpected resource kind"));
    }
    Ok(ResourceKey {
        session,
        kind: expected,
        id,
    })
}

fn valid_asset(path: &str, asset: &Asset) -> bool {
    let suffix = match asset.media_type {
        MediaType::Html => ".html",
        MediaType::Css => ".css",
        MediaType::JavaScript => ".js",
    };
    path.len() <= MAX_NAME_BYTES
        && !asset.content.is_empty()
        && path.ends_with(suffix)
        && path.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && !part.ends_with('.')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        })
}

fn valid_name(name: &str) -> bool {
    name.len() <= MAX_NAME_BYTES && !name.trim().is_empty() && !name.contains(char::is_control)
}

// Request individual Bar columns only. Granting `bars` as a whole would also
// expose any future fields added to the simulation protocol.
const BAR_FIELDS: &[&str] = &[
    "bars.symbol",
    "bars.timestamp",
    "bars.open",
    "bars.high",
    "bars.low",
    "bars.close",
    "bars.volume",
];

fn valid_summary(summary: &str) -> bool {
    !summary.trim().is_empty() && summary.len() <= MAX_SUMMARY_BYTES
}

pub fn validate_bundle(bundle: &AppBundle) -> Checked<()> {
    if bundle.entry != "index.html"
        || !bundle.assets.contains_key(&bundle.entry)
        || bundle.assets.len() > MAX_FILES
    {
        return Err("invalid application entry or asset count");
    }
    let mut remaining = MAX_BYTES;
    for (path, asset) in &bundle.assets {
        if !valid_asset(path, asset) {
            return Err("invalid application asset");
        }
        remaining = remaining
            .checked_sub(asset.content.len())
            .ok_or("application exceeds byte limit")?;
    }
    if !valid_summary(&bundle.summary)
        || bundle.inputs.len() > MAX_INPUTS
        || bundle.sources.len() > MAX_SOURCES
    {
        return Err("invalid application metadata");
    }
    let mut ids = HashSet::new();
    for input in &bundle.inputs {
        if input.id().len() > MAX_NAME_BYTES || !valid_id(input.id()) || !ids.insert(input.id()) {
            return Err("invalid input id");
        }
        if let InputSpec::Integer {
            min, max, default, ..
        } = input
        {
            if *min == 0 || !(*min..=*max).contains(default) {
                return Err("invalid period range or default");
            }
        }
    }
    let mut outputs = HashSet::new();
    if !bundle.outputs.iter().all(|output| outputs.insert(output)) {
        return Err("duplicate output");
    }
    let mut keys = HashSet::new();
    for source in &bundle.sources {
        let mut fields = HashSet::new();
        if source.key.kind != ResourceKind::Simulation
            || !valid_name(&source.key.session)
            || !valid_name(&source.key.id)
            || !keys.insert(&source.key)
            || source.revision.0 == 0
            || source.fields.is_empty()
            || !source
                .fields
                .iter()
                .all(|field| BAR_FIELDS.contains(&field.as_str()) && fields.insert(field))
        {
            return Err("invalid simulation snapshot reference");
        }
    }
    Ok(())
}

fn validate_application_key(key: &ResourceKey) -> Checked<()> {
    if key.kind != ResourceKind::Application || !valid_name(&key.session) || !valid_name(&key.id) {
        return Err("invalid application key");
    }
    Ok(())
}

/// Core checks ownership and whether the referenced parent exists.
pub fn validate_version(version: &AppVersion) -> Checked<()> {
    validate_application_key(&version.key)?;
    match (version.revision.0, version.parent) {
        (1, None) => {}
        (revision, Some(Revision(parent))) if parent > 0 && parent < revision => {}
        _ => return Err("invalid application history"),
    }
    validate_config(&version.bundle, &version.config)
}

/// Omitted inputs retain their declared defaults.
pub fn validate_config(bundle: &AppBundle, config: &BTreeMap<String, String>) -> Checked<()> {
    validate_bundle(bundle)?;
    for (id, value) in config {
        let input = bundle
            .inputs
            .iter()
            .find(|input| input.id() == id)
            .ok_or("undeclared input")?;
        let valid = match input {
            InputSpec::Integer { min, max, .. } => value
                .parse::<u16>()
                .is_ok_and(|n| (*min..=*max).contains(&n) && n.to_string() == *value),
            InputSpec::Boolean { .. } => matches!(value.as_str(), "true" | "false"),
        };
        if !valid {
            return Err("invalid application input value");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
