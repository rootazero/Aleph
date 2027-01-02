//! Public local sandbox adapter contract. Each direction carries one UTF-8 JSON
//! object per LF-terminated line. Bound the payload before deserializing it.
//! A valid frame alone proves neither authorization nor execution order.

use serde::{
    de::{
        value::MapAccessDeserializer, DeserializeSeed, Error, IntoDeserializer, MapAccess, Visitor,
    },
    Deserialize, Deserializer, Serialize,
};
use std::{
    collections::HashSet,
    hash::Hash,
    num::{NonZeroU16, NonZeroU64},
};

pub const PROTOCOL: &str = "aleph.sandbox.v1";
/// Bytes before the terminating LF.
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
pub const MAX_OUTPUT_CHUNK_BYTES: usize = 64 * 1024;

// Serde's default enum decoder also accepts externally tagged objects for
// unit variants. These fields have a single string spelling on the wire.
macro_rules! wire_strings {
    ($name:ident { $($variant:ident => $value:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
        pub enum $name { $(#[serde(rename = $value)] $variant),+ }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                match String::deserialize(d)?.as_str() {
                    $($value => Ok(Self::$variant),)+
                    other => Err(D::Error::unknown_variant(other, &[$($value),+])),
                }
            }
        }
    };
}

wire_strings!(Mode { Bash => "bash", CodeExec => "code_exec" });
wire_strings!(PolicyFeature {
    Environment => "environment",
    Stdin => "stdin",
    Filesystem => "filesystem",
    ProtectedPaths => "protected_paths",
    NetworkNone => "network_none",
    NetworkAllowAll => "network_allow_all",
    NetworkAllowHosts => "network_allow_hosts",
    NetworkLoopbackPorts => "network_loopback_ports",
    LocalBinding => "local_binding",
    Subprocess => "subprocess",
    ResourceLimits => "resource_limits",
});
wire_strings!(Stream { Stdout => "stdout", Stderr => "stderr" });
wire_strings!(Cleanup { Confirmed => "confirmed", Unconfirmed => "unconfirmed" });
wire_strings!(RejectionCleanup { NotStarted => "not_started" });
wire_strings!(RejectionReason {
    UnsupportedPolicy => "unsupported_policy",
    BackendUnavailable => "backend_unavailable",
    LaunchFailed => "launch_failed",
});
wire_strings!(FailureReason { ExecutionFailed => "execution_failed", BackendLost => "backend_lost" });

// Serde can interpret buffered numeric tags as variant indices. Read `type`
// as a string first, forwarding each entry so duplicate keys remain visible.
struct StringTagMap<M> {
    inner: M,
    is_tag: bool,
}

impl<'de, M: MapAccess<'de>> MapAccess<'de> for StringTagMap<M> {
    type Error = M::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, M::Error> {
        let Some(key) = self.inner.next_key::<String>()? else {
            return Ok(None);
        };
        self.is_tag = key == "type";
        seed.deserialize(key.into_deserializer()).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, M::Error> {
        if self.is_tag {
            let tag = self.inner.next_value::<String>()?;
            seed.deserialize(tag.into_deserializer())
        } else {
            self.inner.next_value_seed(seed)
        }
    }
}

// Derived records and tagged enums also accept positional arrays. Require a
// map before invoking the generated decoder, keeping duplicate keys visible.
macro_rules! wire_object {
    (@map struct $map:ident) => { $map };
    (@map enum $map:ident) => { StringTagMap { inner: $map, is_tag: false } };
    ($(#[$attr:meta])* pub $kind:ident $name:ident $body:tt) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
        $(#[$attr])*
        pub $kind $name $body

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                type Target = $name;
                #[derive(Deserialize)]
                #[serde(remote = "Target")]
                $(#[$attr])*
                $kind Wire $body

                struct Object;
                impl<'de> Visitor<'de> for Object {
                    type Value = $name;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("a JSON object")
                    }
                    fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<$name, M::Error> {
                        let map = wire_object!(@map $kind map);
                        Wire::deserialize(MapAccessDeserializer::new(map))
                    }
                }
                d.deserialize_map(Object)
            }
        }
    };
}

wire_object! {
    #[serde(deny_unknown_fields)]
    pub struct Manifest {
        #[serde(deserialize_with = "adapter_id")]
        pub id: String,
        #[serde(deserialize_with = "protocol")]
        pub protocol: String,
        /// Package-relative executable. Snapshot containment is checked by Core.
        #[serde(deserialize_with = "entry")]
        pub entry: String,
        #[serde(deserialize_with = "capabilities")]
        pub modes: Vec<Mode>,
        #[serde(deserialize_with = "capabilities")]
        pub policy_features: Vec<PolicyFeature>,
    }
}

wire_object! {
    #[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
    pub enum CoreFrame {
        Hello {
            #[serde(deserialize_with = "protocol")]
            protocol: String,
            #[serde(deserialize_with = "adapter_id")]
            id: String,
        },
        Execute(Box<Execution>),
        Cancel {
            #[serde(deserialize_with = "nonempty")]
            execution_id: String,
        },
    }
}

wire_object! {
    #[serde(deny_unknown_fields)]
    pub struct Execution {
        #[serde(deserialize_with = "nonempty")]
        pub execution_id: String,
        pub mode: Mode,
        #[serde(deserialize_with = "nonempty")]
        pub program: String,
        #[serde(deserialize_with = "arguments")]
        pub args: Vec<String>,
        #[serde(deserialize_with = "workspace_root")]
        pub workspace_root: String,
        #[serde(deserialize_with = "relative")]
        pub cwd: String,
        /// Complete allowlist. Never inherit the host environment.
        #[serde(deserialize_with = "environment")]
        pub env: Vec<EnvironmentVariable>,
        /// Finite, non-interactive input. Null means no input, "" an empty pipe.
        #[serde(deserialize_with = "stdin_bytes")]
        pub stdin_base64: Option<String>,
        pub filesystem: Filesystem,
        pub network: Network,
        /// Only allows listening on loopback. Unix-domain sockets are out of scope.
        pub allow_local_binding: bool,
        pub spawn_subprocess: bool,
        /// Per-process memory cap in MiB. Null explicitly requests no per-call cap.
        #[serde(deserialize_with = "required")]
        pub max_memory_mb: Option<u64>,
        /// 100 means one full CPU. Null means no quota.
        #[serde(deserialize_with = "required")]
        pub cpu_quota_percent: Option<u32>,
        #[serde(deserialize_with = "required")]
        pub max_pids: Option<u32>,
        /// Active processes, independently of the PID (including threads) quota.
        #[serde(deserialize_with = "required")]
        pub max_active_processes: Option<u32>,
        /// Remaining budget at dispatch, including execution and startup.
        pub remaining_ms: NonZeroU64,
        /// Total retention budget, divided equally between stdout and stderr.
        pub max_output_bytes: u64,
    }
}

wire_object! {
    #[serde(deny_unknown_fields)]
    pub struct EnvironmentVariable {
        pub name: String,
        pub value: String,
    }
}

wire_object! {
    /// Explicit grants relative to the authorized workspace, with `.` for its
    /// root. Empty grant lists give no access. Protections override grants.
    #[serde(deny_unknown_fields)]
    pub struct Filesystem {
        #[serde(deserialize_with = "paths")]
        pub read: Vec<String>,
        #[serde(deserialize_with = "paths")]
        pub write: Vec<String>,
        #[serde(deserialize_with = "paths")]
        pub protected_read_paths: Vec<String>,
        #[serde(deserialize_with = "paths")]
        pub protected_write_paths: Vec<String>,
        /// Git-style patterns deny both read and unlink.
        #[serde(deserialize_with = "nonempty_strings")]
        pub deny_read_globs: Vec<String>,
    }
}

wire_object! {
    #[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
    pub enum Network {
        None {},
        AllowAll {},
        AllowHosts {
            #[serde(deserialize_with = "hosts")]
            hosts: Vec<String>,
        },
        /// Exact TCP ports on 127.0.0.1 and ::1 only.
        LoopbackPorts {
            #[serde(deserialize_with = "capabilities")]
            ports: Vec<NonZeroU16>,
        },
    }
}

wire_object! {
    #[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
    pub enum AdapterFrame {
        Ready {
            #[serde(deserialize_with = "protocol")]
            protocol: String,
            #[serde(deserialize_with = "adapter_id")]
            id: String,
            #[serde(deserialize_with = "capabilities")]
            modes: Vec<Mode>,
            #[serde(deserialize_with = "capabilities")]
            policy_features: Vec<PolicyFeature>,
        },
        Started {
            #[serde(deserialize_with = "nonempty")]
            execution_id: String,
        },
        Output {
            #[serde(deserialize_with = "nonempty")]
            execution_id: String,
            stream: Stream,
            #[serde(deserialize_with = "output_bytes")]
            bytes_base64: String,
        },
        Rejected {
            #[serde(deserialize_with = "nonempty")]
            execution_id: String,
            reason: RejectionReason,
            cleanup: RejectionCleanup,
        },
        Finished {
            #[serde(deserialize_with = "nonempty")]
            execution_id: String,
            status: Status,
            cleanup: Cleanup,
            stdout_truncated_bytes: u64,
            stderr_truncated_bytes: u64,
            drain_incomplete: bool,
        },
    }
}

wire_object! {
    #[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
    pub enum Status {
        Exited { exit_code: i32 },
        Signalled { signal: i32 },
        TimedOut {},
        Cancelled {},
        Failed { reason: FailureReason },
    }
}

// A nullable limit must still be present. Serde normally treats omission as None.
fn required<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    Option::deserialize(d)
}

fn protocol<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = String::deserialize(d)?;
    if value != PROTOCOL {
        return Err(D::Error::custom("unsupported sandbox protocol"));
    }
    Ok(value)
}

fn adapter_id<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let id = String::deserialize(d)?;
    if id == "native"
        || id.len() > 48
        || !id.starts_with(|c: char| c.is_ascii_lowercase())
        || !id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Err(D::Error::custom("invalid sandbox adapter id"));
    }
    Ok(id)
}

fn capabilities<'de, D: Deserializer<'de>, T: Deserialize<'de> + Eq + Hash>(
    d: D,
) -> Result<Vec<T>, D::Error> {
    let values = Vec::<T>::deserialize(d)?;
    if values.is_empty() || values.iter().collect::<HashSet<_>>().len() != values.len() {
        return Err(D::Error::custom("expected nonempty, unique capabilities"));
    }
    Ok(values)
}

fn nonempty<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = String::deserialize(d)?;
    if value.trim().is_empty() || value.contains('\0') {
        return Err(D::Error::custom("invalid sandbox string"));
    }
    Ok(value)
}

fn arguments<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let values = Vec::<String>::deserialize(d)?;
    if values.iter().any(|s| s.contains('\0')) {
        return Err(D::Error::custom("NUL in argument"));
    }
    Ok(values)
}

fn nonempty_strings<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let values = arguments(d)?;
    if values.iter().any(|s| s.trim().is_empty()) {
        return Err(D::Error::custom("empty policy string"));
    }
    Ok(values)
}

fn hosts<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let values = nonempty_strings(d)?;
    if values.is_empty() {
        return Err(D::Error::custom("empty host list"));
    }
    Ok(values)
}

fn environment<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<EnvironmentVariable>, D::Error> {
    let variables = Vec::<EnvironmentVariable>::deserialize(d)?;
    let mut keys = HashSet::new();
    for var in &variables {
        if var.name.is_empty()
            || var.name.contains(['=', '\0'])
            || var.value.contains('\0')
            || !keys.insert(&var.name)
        {
            return Err(D::Error::custom(
                "invalid or duplicate environment variable",
            ));
        }
    }
    Ok(variables)
}

fn workspace_root<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let root = nonempty(d)?;
    let drive =
        matches!(root.as_bytes(), [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic());
    if !(root.starts_with('/') || root.starts_with("\\\\") || drive)
        || root
            .split(['/', '\\'])
            .any(|part| matches!(part, "." | ".."))
    {
        return Err(D::Error::custom("expected absolute workspace root"));
    }
    Ok(root)
}

fn is_relative(path: &str) -> bool {
    path == "."
        || path.split('/').all(|part| {
            !part.is_empty()
                && !part.ends_with(['.', ' '])
                && !part.contains(['\\', ':'])
                && !part.chars().any(char::is_control)
        })
}

fn relative<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let path = String::deserialize(d)?;
    if !is_relative(&path) {
        return Err(D::Error::custom("expected workspace-relative path"));
    }
    Ok(path)
}

fn entry<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let path = relative(d)?;
    if path == "." {
        return Err(D::Error::custom("expected package executable"));
    }
    Ok(path)
}

fn paths<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let values = Vec::<String>::deserialize(d)?;
    if !values.iter().all(|s| is_relative(s)) {
        return Err(D::Error::custom("invalid policy path"));
    }
    Ok(values)
}

// Validate RFC 4648 padding and unused bits without allocating a decoded buffer.
fn decoded_len(text: &str) -> Option<usize> {
    if text.len() % 4 != 0 {
        return None;
    }
    let data = text.trim_end_matches('=');
    let padding = text.len() - data.len();
    if !data
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
    {
        return None;
    }
    // The final sextet has either two or four zero low bits when padded.
    let canonical = match padding {
        0 => true,
        1 => data.ends_with([
            'A', 'E', 'I', 'M', 'Q', 'U', 'Y', 'c', 'g', 'k', 'o', 's', 'w', '0', '4', '8',
        ]),
        2 => data.ends_with(['A', 'Q', 'g', 'w']),
        _ => false,
    };
    if !canonical {
        return None;
    }
    Some(text.len() / 4 * 3 - padding)
}

fn stdin_bytes<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let input = Option::<String>::deserialize(d)?;
    if input.as_deref().is_some_and(|s| decoded_len(s).is_none()) {
        return Err(D::Error::custom("invalid stdin base64"));
    }
    Ok(input)
}

fn output_bytes<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let text = String::deserialize(d)?;
    if !matches!(decoded_len(&text), Some(0..=MAX_OUTPUT_CHUNK_BYTES)) {
        return Err(D::Error::custom("invalid or oversized output base64"));
    }
    Ok(text)
}
