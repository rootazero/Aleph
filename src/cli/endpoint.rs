//! `.ipc-endpoint.json` write + read helpers.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tracing::warn;

const ENDPOINT_FILENAME: &str = ".ipc-endpoint.json";
const CURRENT_ENDPOINT_VERSION: u32 = 1;
const DESKTOP_ONLY_ENDPOINT_VERSION: u32 = 2;

/// Build the IPC endpoint URL for a server bound on `addr`.
///
/// Rules:
/// - `tls = true` → `https://`, else `http://`. The CLI's HTTP client
///   (`ipc_client::build_client`) accepts self-signed certs **only** when
///   the URL host is loopback; a non-loopback `https://` URL is refused
///   outright. If you need a non-loopback admin channel, terminate TLS
///   at a CA-signed proxy in front of the server instead.
/// - `0.0.0.0` is a wildcard for IPv4 — map to `127.0.0.1` so a client
///   that is also on the box can reach the loopback listener.
/// - `::` is the IPv6 wildcard — map to `::1`.
/// - Concrete addresses are preserved verbatim — but the CLI's admin channel
///   (`ipc_client::forward_to_server`) refuses a non-loopback host, so a server
///   bound to a concrete LAN address has NO working local admin channel (the
///   bearer token would cross the wire in cleartext). Bind a wildcard (or
///   `127.0.0.1`) when the CLI's admin commands are needed.
pub fn build_endpoint_url(addr: SocketAddr, tls: bool) -> String {
    let scheme = if tls { "https" } else { "http" };
    let host = match addr.ip() {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED) => IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::UNSPECIFIED) => IpAddr::V6(Ipv6Addr::LOCALHOST),
        other => other,
    };
    // `SocketAddr::Display` already brackets IPv6 (`[::1]:port`); rebuild the
    // SocketAddr from the mapped host so we get one canonical formatter
    // rather than hand-rolling the V4/V6 distinction.
    let bound = SocketAddr::new(host, addr.port());
    format!("{scheme}://{bound}")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IpcEndpoint {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub pid: u32,
    pub started_at: String,
    /// Wall-clock start time of the process that wrote this record, in seconds
    /// since the Unix epoch. `None` when the platform cannot report it.
    ///
    /// A PID alone is not an identity: once the server exits (crash, reboot)
    /// the OS may hand the recorded PID to an unrelated process, and a reader
    /// that trusts the PID would act on that unrelated process. Pairing the
    /// PID with the writer's start time lets a reader prove that the live
    /// process behind the PID is still the server that wrote the record —
    /// the same anti-PID-reuse signal the singleton lock uses.
    ///
    /// Optional on purpose: a record written by an older build simply has no
    /// start time, and readers must treat that as "identity unproven" rather
    /// than as "trusted".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_ipc: Option<aleph_protocol::gateway_probe::DesktopIpcEndpoint>,
}

impl IpcEndpoint {
    pub fn current(url: impl Into<String>) -> Self {
        Self::for_listeners(Some(url.into()), None)
    }

    pub fn for_listeners(
        url: Option<String>,
        desktop_ipc: Option<aleph_protocol::gateway_probe::DesktopIpcEndpoint>,
    ) -> Self {
        let pid = std::process::id();
        let mut endpoint = Self {
            version: DESKTOP_ONLY_ENDPOINT_VERSION,
            url: None,
            pid,
            started_at: chrono::Utc::now().to_rfc3339(),
            // The writer binds its own PID to its own start time, so the record
            // identifies the process that owns the endpoint rather than merely
            // naming a number that may later be recycled.
            start_time: i32::try_from(pid)
                .ok()
                .and_then(crate::utils::process_alive::process_start_time),
            desktop_ipc,
        };
        endpoint.set_network_url(url);
        endpoint
    }

    pub(crate) fn set_network_url(&mut self, url: Option<String>) {
        self.version = if url.is_some() {
            CURRENT_ENDPOINT_VERSION
        } else {
            DESKTOP_ONLY_ENDPOINT_VERSION
        };
        self.url = url;
    }

    fn supported_listener_set(&self) -> bool {
        match self.version {
            CURRENT_ENDPOINT_VERSION => self.url.is_some(),
            DESKTOP_ONLY_ENDPOINT_VERSION => self.url.is_none() && self.desktop_ipc.is_some(),
            _ => false,
        }
    }

    /// The start time of the process that wrote this record, if it can serve
    /// as an identity proof.
    ///
    /// `None` means "identity unproven": the record was written by a build
    /// that did not record a start time, or the platform reported an
    /// unusable value. A reader must treat that as unproven — never as
    /// trusted.
    pub fn recorded_start_time(&self) -> Option<u64> {
        self.start_time.filter(|start| *start != 0)
    }

    /// True when the process that wrote this record is still the SAME
    /// process: the recorded PID is alive AND its start time still matches
    /// the recorded one, so a recycled PID cannot pass.
    ///
    /// Fails closed. A record with no usable start time is not "live",
    /// because "unproven" is not "confirmed" — the same stance the daemon's
    /// stop path takes before it signals a PID.
    pub fn writer_is_live(&self) -> bool {
        let Some(start) = self.recorded_start_time() else {
            return false;
        };
        let Ok(pid) = i32::try_from(self.pid) else {
            return false;
        };
        crate::utils::process_alive::process_matches(pid, Some(start))
    }
}

/// Path to the `.ipc-endpoint.json` file inside `data_dir`.
///
/// Kept module-private — only the read/write/remove helpers below and the
/// `cfg(test)` cases need it.
fn endpoint_path(data_dir: &Path) -> PathBuf {
    data_dir.join(ENDPOINT_FILENAME)
}

pub fn write_endpoint(data_dir: &Path, endpoint: &IpcEndpoint) -> std::io::Result<()> {
    if !endpoint.supported_listener_set() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid endpoint listener set",
        ));
    }
    let path = endpoint_path(data_dir);
    let bytes = serde_json::to_vec_pretty(endpoint)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    // `write_atomic` creates the replacement file with mode 0600 on Unix and
    // renames it over the target, so the published endpoint is owner-only
    // without a second chmod. The chmod below is kept as an explicit
    // re-assertion of that mode, but a failure must NOT delete the file:
    // the write already succeeded and the file on disk is already 0600, so
    // deleting it would leave a running server with NO IPC endpoint (the
    // startup caller only logs a warning on error) — a missing endpoint is
    // strictly worse than a redundant chmod that failed.
    crate::utils::atomic_io::write_atomic(&path, &bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perm = std::fs::Permissions::from_mode(0o600);
        if let Err(e) = std::fs::set_permissions(&path, perm) {
            warn!(
                path = %path.display(),
                error = %e,
                "failed to re-assert endpoint file permissions; the atomic write is already 0600, \
                 keeping the endpoint file",
            );
        }
    }
    Ok(())
}

const MAX_ENDPOINT_FILE_SIZE: u64 = 1_048_576;

pub fn read_endpoint(data_dir: &Path) -> std::io::Result<Option<IpcEndpoint>> {
    use std::io::Read;

    let path = endpoint_path(data_dir);
    let file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };

    // Bound the read to MAX+1 bytes so a corrupt or oversized file cannot
    // force an unbounded allocation BEFORE the size check fires. (The
    // previous `std::fs::read` loaded the whole file into memory first,
    // making the limit decorative.) Reading one byte past the limit lets us
    // detect "too big" without trusting metadata, which is racy against a
    // concurrent writer.
    let mut bytes = Vec::new();
    file.take(MAX_ENDPOINT_FILE_SIZE + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_ENDPOINT_FILE_SIZE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(".ipc-endpoint.json exceeds size limit (> {MAX_ENDPOINT_FILE_SIZE} bytes)"),
        ));
    }
    // An empty file is the result of either a crashed half-write (which
    // `write_atomic` is supposed to make impossible — readers always see a
    // complete file or no file — but legacy installs may have inherited one
    // from a pre-atomic version, or an operator may have truncated the
    // file). Both cases should behave like "no endpoint" rather than a
    // JSON parse error surfacing to the caller: the IPC channel has no
    // useful information either way, and the next `start` overwrites the
    // file. Matches the version-mismatch branch below on purpose.
    if bytes.is_empty() {
        tracing::debug!(".ipc-endpoint.json is empty; treating as missing");
        return Ok(None);
    }
    let ep: IpcEndpoint = serde_json::from_slice(&bytes)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if !ep.supported_listener_set() {
        tracing::debug!(
            version = ep.version,
            ".ipc-endpoint.json has an unsupported listener set; treating as missing"
        );
        return Ok(None);
    }
    Ok(Some(ep))
}

/// Withdraw this exact publication. The caller holds the instance lock for `data_dir`.
pub fn remove_endpoint_if_matches(
    data_dir: &Path,
    expected: &IpcEndpoint,
) -> std::io::Result<bool> {
    if read_endpoint(data_dir)?.as_ref() != Some(expected) {
        return Ok(false);
    }
    remove_endpoint(data_dir)?;
    Ok(true)
}

pub fn remove_endpoint(data_dir: &Path) -> std::io::Result<()> {
    let path = endpoint_path(data_dir);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => {
            warn!(path = %path.display(), error = %e, "failed to remove endpoint file");
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_write_read() {
        let dir = tempfile::tempdir().unwrap();
        let ep = IpcEndpoint::current("http://127.0.0.1:9000");
        write_endpoint(dir.path(), &ep).unwrap();
        let read = read_endpoint(dir.path()).unwrap().unwrap();
        assert_eq!(read.url.as_deref(), Some("http://127.0.0.1:9000"));
        assert_eq!(read.pid, std::process::id());
    }

    #[test]
    fn read_returns_none_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_endpoint(dir.path()).unwrap().is_none());
    }

    /// Regression: a 0-byte endpoint file is the signature of either a
    /// pre-atomic half-write legacy install or an operator-truncated file.
    /// Both should surface as "no endpoint" to keep `forward_to_server`'s
    /// friendly "server is initializing or crashed" path, not a confusing
    /// JSON parse error.
    #[test]
    fn read_returns_none_when_empty() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(endpoint_path(dir.path()), b"").unwrap();
        assert!(
            read_endpoint(dir.path()).unwrap().is_none(),
            "empty .ipc-endpoint.json must read as Ok(None)"
        );
    }

    /// Regression: a version-mismatched endpoint file is the result of an
    /// in-flight upgrade. `read_endpoint` returns Ok(None) so the next
    /// `start` overwrites the file cleanly rather than every status/IPC
    /// call hard-erroring during the transition.
    #[test]
    fn desktop_only_round_trips_without_a_network_url() {
        let dir = tempfile::tempdir().unwrap();
        let desktop = aleph_protocol::gateway_probe::DesktopIpcEndpoint {
            instance_id: "example-instance".into(),
            path: dir.path().join("aleph.sock"),
        };
        let record = IpcEndpoint::for_listeners(None, Some(desktop));
        assert_eq!(record.version, 2);
        write_endpoint(dir.path(), &record).unwrap();
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(endpoint_path(dir.path())).unwrap()).unwrap();
        assert!(json.get("url").is_none());
        assert_eq!(read_endpoint(dir.path()).unwrap(), Some(record.clone()));
        assert!(remove_endpoint_if_matches(dir.path(), &record).unwrap());
    }

    #[test]
    fn read_returns_none_for_unsupported_version() {
        let dir = tempfile::tempdir().unwrap();
        // Schema-valid JSON for IpcEndpoint but version != CURRENT.
        std::fs::write(
            endpoint_path(dir.path()),
            br#"{"version":999,"url":"http://127.0.0.1:9000","pid":1,"started_at":"2026-01-01T00:00:00Z"}"#,
        )
        .unwrap();
        assert!(
            read_endpoint(dir.path()).unwrap().is_none(),
            "unsupported endpoint version must read as Ok(None)"
        );
    }

    #[test]
    fn remove_cleans_file() {
        let dir = tempfile::tempdir().unwrap();
        let ep = IpcEndpoint::current("http://x");
        write_endpoint(dir.path(), &ep).unwrap();
        remove_endpoint(dir.path()).unwrap();
        assert!(read_endpoint(dir.path()).unwrap().is_none());
    }

    fn sa_v4(host: &str, port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(host.parse().unwrap()), port)
    }

    fn sa_v6(host: &str, port: u16) -> SocketAddr {
        SocketAddr::new(IpAddr::V6(host.parse().unwrap()), port)
    }

    #[test]
    fn url_uses_https_when_tls_enabled() {
        let url = build_endpoint_url(sa_v4("127.0.0.1", 9000), true);
        assert_eq!(url, "https://127.0.0.1:9000");
    }

    #[test]
    fn url_uses_http_when_tls_disabled() {
        let url = build_endpoint_url(sa_v4("127.0.0.1", 9000), false);
        assert_eq!(url, "http://127.0.0.1:9000");
    }

    #[test]
    fn url_maps_ipv4_unspecified_to_loopback() {
        let url = build_endpoint_url(sa_v4("0.0.0.0", 18790), false);
        assert_eq!(url, "http://127.0.0.1:18790");
    }

    #[test]
    fn url_maps_ipv6_unspecified_to_ipv6_loopback() {
        let url = build_endpoint_url(sa_v6("::", 18790), false);
        assert_eq!(url, "http://[::1]:18790");
    }

    #[test]
    fn url_preserves_concrete_ipv4() {
        let url = build_endpoint_url(sa_v4("192.168.1.5", 9000), false);
        assert_eq!(url, "http://192.168.1.5:9000");
    }

    #[test]
    fn url_preserves_concrete_ipv6_global() {
        let url = build_endpoint_url(sa_v6("2001:db8::1", 9000), true);
        assert_eq!(url, "https://[2001:db8::1]:9000");
    }

    #[test]
    fn url_treats_explicit_loopback_as_concrete_ipv6() {
        let url = build_endpoint_url(sa_v6("::1", 9000), false);
        assert_eq!(url, "http://[::1]:9000");
    }

    #[cfg(unix)]
    #[test]
    fn write_endpoint_sets_owner_only_permissions() {
        // The success-path contract: the file is created with mode 0o600
        // on Unix. The chmod-failure path is reviewed by code inspection
        // (we cannot reliably simulate a chmod failure on the
        // filesystems that unit tests run on) — the relevant guarantee
        // here is that the *successful* path tightens perms.
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let ep = IpcEndpoint::current("http://127.0.0.1:9000");
        write_endpoint(dir.path(), &ep).unwrap();
        let mode = std::fs::metadata(endpoint_path(dir.path()))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "endpoint file must be owner-only readable");
    }
}
