//! lock-policy: none
//!
//! `aleph-server node` — cluster node (execution arm) outbound runtime.
//!
//! Dials the hub WS, declares capabilities, serves `tool.call` in an inbound
//! loop, and runs bash in the local sandbox. Exponential-backoff reconnect on
//! disconnect. No DB / no harness / no LLM.
//!
//! LAN-trust model: the node holds no token. **Registration happens inside
//! `connect`** — on first boot, the node dials without a `device_id`; the hub
//! mints/merges a `node_id` in connect's `result.node` response and returns it;
//! the node persists it to disk. Every subsequent connect carries it, so the hub
//! stably keys all accounting under the same UUID (touch_device /
//! environments.list / deregister).
//!
//! Why registration must not be a separate RPC: the hub enforces that a
//! connection's FIRST frame must be `connect` (`gateway/server/connection/mod.rs`),
//! and the login wall lets nothing through before `connect`. The old
//! implementation opened a second WS and sent `cluster.enroll` as the first
//! frame — it was always rejected and the connection killed — a fresh node
//! literally never completed registration. `connect` is the sole frame that
//! clears both gates simultaneously, so registration can only live on it.

use alephcore::sync_primitives::RwLock;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use alephcore::cluster::{
    ApprovalSlot, CenterApprovalRequester, CommandDeclaration, CommandTable, ReverseRpcChannel,
};
use alephcore::gateway::protocol::JsonRpcResponse;
use alephcore::gateway::server::connection::parse_response_frame;
use alephcore::routing::session_key::SessionKey;
use alephcore::sandbox::exec_approval::gate::ApprovalGate;
use alephcore::sandbox::factory::build_sandbox;
use alephcore::sandbox::provider::SandboxProvider;
use alephcore::sandbox::rate_limit::SandboxRateLimitConfig;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

const BACKOFF_INITIAL_MS: u64 = 2_000;
const BACKOFF_MAX_MS: u64 = 60_000;

/// Persisted node identity. LAN-trust: the only credential is the enrolled
/// `node_id` (a center-minted UUID); it is sent verbatim as the `connect`
/// `device_id` so the center keys this node's bookkeeping under one stable id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct NodeIdentity {
    node_id: String,
    center: String,
}

/// `~/.aleph/node/<name>.json`. `None` only if the home dir is unresolvable
/// or if `name` contains path separators or traversal components.
fn identity_path(name: &str) -> Option<PathBuf> {
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    let file_name = format!("{name}.json");
    if Path::new(&file_name)
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    // `ALEPH_HOME`-aware like every other Aleph state path — the node
    // enrolment record must live beside the config it belongs to.
    let base = alephcore::utils::paths::get_config_dir().ok()?.join("node");
    let candidate = base.join(&file_name);
    if candidate.strip_prefix(&base).is_ok() {
        Some(candidate)
    } else {
        None
    }
}

/// Migration note: old pre-LAN-trust `NodeCredential` files (which carry an
/// extra `bearer` field) deserialize here successfully too — `NodeIdentity`
/// has no `deny_unknown_fields`, so serde silently drops the dead `bearer`
/// and the upgraded node KEEPS its enrolled `node_id` instead of
/// re-enrolling. That is deliberate: the center's bookkeeping (touch_device,
/// environments.list, deregister) stays keyed to the same UUID across the
/// upgrade. Do not "fix" this into a forced re-enroll.
fn read_identity(path: &Path) -> Option<NodeIdentity> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_identity(path: &Path, id: &NodeIdentity) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(id).map_err(std::io::Error::other)?;
    std::fs::write(path, json)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o600);
        if let Err(e) = std::fs::set_permissions(path, perms) {
            tracing::warn!("failed to restrict node identity permissions: {e}");
        }
    }
    Ok(())
}

/// Forget the persisted node identity. The identity file IS the node's
/// credential under LAN trust, and a revoked credential is refused by the
/// center forever — so removing the file is the only way back: the next
/// `connect` is a FIRST BOOT (no `device_id`), and the center re-uses the row
/// an operator re-enrolled for this name, or mints a new one.
///
/// Returns whether a file was actually removed.
fn reset_identity_file(path: &Path) -> std::io::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        // Nothing to forget is not an error: the operator asked for a state
        // the node is already in.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// `aleph-server node --reset-identity` — the executable form of "delete the
/// identity file". The operator runs it ON the node machine; the next
/// `aleph-server node --center <URL>` re-enrols the node.
pub fn reset_identity(name: &str) -> Result<(), Box<dyn std::error::Error>> {
    let path = identity_path(name)
        .ok_or_else(|| format!("Invalid node name (path traversal not allowed): {name}"))?;
    if reset_identity_file(&path)? {
        println!(
            "removed the node identity file {}\n\
             The next `aleph-server node --center <URL> --name {name}` connects as a FIRST \
             BOOT: the center re-uses the row an operator re-enrolled for this name, or \
             mints a new one.",
            path.display()
        );
    } else {
        println!(
            "no node identity file at {} — nothing to reset.",
            path.display()
        );
    }
    Ok(())
}

/// The center's verdict, carried in the `connect` reply under `result.node`.
enum ConnectVerdict {
    /// Registered. `node_id` is authoritative; persist it when `persist` is set
    /// (first boot, or the center adopted an operator's pre-enrolled row).
    Registered { node_id: String, persist: bool },
    /// The center refused this node outright: its device record was revoked
    /// (`cluster.deregister`), or the name is shared by several enrolled nodes
    /// and only an operator can repair it.
    /// Terminal: retrying cannot help until an operator re-enrolls it.
    /// `reason` is the center's human-readable explanation — absent when the
    /// center is older and does not send one.
    Deregistered {
        reason: Option<String>,
        code: RefusalCode,
    },
}

/// The CASE a refusal is about. The center sends a stable machine-readable
/// code next to the human-readable `reason`; the code is what selects the
/// operator's recovery step, so the two never have to be parsed out of prose.
/// An older center sends neither → `Unknown` → the generic message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefusalCode {
    /// The node's device record was revoked (`cluster.deregister`). Its
    /// identity is dead; only a fresh enrolment brings it back.
    Revoked,
    /// Several enrolled nodes share this name — an operator must deregister
    /// the duplicates by id. The node's own identity is fine.
    AmbiguousName,
    /// The id the node presented belongs to a paired Panel or operator
    /// device, not to an enrolled node.
    IdentityConflict,
    /// An older center, or a code this client does not know.
    Unknown,
}

impl RefusalCode {
    fn from_wire(code: Option<&str>) -> Self {
        match code {
            Some("revoked") => Self::Revoked,
            Some("ambiguous_name") => Self::AmbiguousName,
            Some("identity_conflict") => Self::IdentityConflict,
            _ => Self::Unknown,
        }
    }

    /// The operator step this case needs, or `None` for a case we cannot
    /// classify (an older center) — the caller then keeps the generic
    /// message. The steps live HERE, next to the code, so a renamed flag or
    /// a moved recovery step cannot leave the two apart.
    fn recovery_hint(&self, name: &str, id_path: &Path) -> Option<String> {
        match self {
            Self::Revoked => Some(format!(
                "its identity file ({}) is dead — the center refuses that credential \
                 forever. Re-enrol the name at the center (`cluster.enroll`), then \
                 forget the dead credential on the node \
                 (`aleph-server node --reset-identity --name {name}`) and restart it.",
                id_path.display()
            )),
            Self::AmbiguousName => Some(
                "several enrolled nodes share this name — an operator must deregister \
                 the duplicates by id at the center. The node's own identity is fine; \
                 restart the node afterwards."
                    .to_string(),
            ),
            Self::IdentityConflict => Some(
                "the id it presented belongs to another device (a paired Panel or an \
                 operator device) — an operator must free that id before this node can \
                 join."
                    .to_string(),
            ),
            Self::Unknown => None,
        }
    }
}

/// Parse the center's `connect` reply. `None` = the center answered but said
/// nothing about nodes (an older center, or a rejected handshake).
fn parse_connect_verdict(resp: &Value) -> Option<ConnectVerdict> {
    let node = resp.pointer("/result/node")?;
    if node.get("status").and_then(|v| v.as_str()) == Some("deregistered") {
        // The reason is optional: an older center sends the status alone.
        let reason = node
            .get("reason")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let code = RefusalCode::from_wire(node.get("reason_code").and_then(|v| v.as_str()));
        return Some(ConnectVerdict::Deregistered { reason, code });
    }
    let node_id = node.get("node_id").and_then(|v| v.as_str())?.to_string();
    let persist = node
        .get("persist")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Some(ConnectVerdict::Registered { node_id, persist })
}

/// A session that lived at least this long counts as "healthy" — only then do we
/// reset the reconnect backoff. Without this, a center that accepts the socket
/// and immediately closes it (wrong origin, shutting down) would keep the node
/// hot-looping at `BACKOFF_INITIAL_MS` forever.
const HEALTHY_SESSION_MS: u128 = 30_000;

/// Deregistration is terminal, so it needs its own error identity to break the
/// reconnect loop.
#[derive(Debug)]
struct Deregistered {
    /// The center's explanation, when it sent one. `None` = an older center
    /// (or a plain revocation) — the generic message is then correct.
    reason: Option<String>,
    /// The case the refusal is about. `Unknown` = an older center that sends
    /// no code, or a code this client does not know.
    code: RefusalCode,
}

impl std::fmt::Display for Deregistered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.reason {
            Some(reason) => write!(f, "node was refused by the center: {reason}"),
            None => f.write_str("node was deregistered by the center"),
        }
    }
}

impl std::error::Error for Deregistered {}

pub async fn handle_node(
    center: String,
    name: String,
    tags: Vec<String>,
    config: &alephcore::Config,
) -> Result<(), Box<dyn std::error::Error>> {
    let provider = SandboxProvider::new(config.sandbox.clone());
    let result = tokio::select! {
        result = run_node(center, name, tags, config, &provider) => result,
        interrupted = tokio::signal::ctrl_c() => interrupted.map_err(Into::into),
    };
    let cleanup = provider.close().await;
    result.and_then(|_| cleanup.map_err(Into::into))
}

async fn run_node(
    center: String,
    name: String,
    tags: Vec<String>,
    config: &alephcore::Config,
    provider: &Arc<SandboxProvider>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (table, approval_slot) = build_command_table(&name, config, provider).await?;
    let table = Arc::new(table);
    let declared = table.descriptors();
    let url = format!("{}/ws", center.trim_end_matches('/'));
    let id_path = identity_path(&name)
        .ok_or_else(|| format!("Invalid node name (path traversal not allowed): {name}"))?;

    // Persisted identity, if any. `None` on first boot — `connect` mints one.
    // Unlike the old flow this never blocks startup on the center being up: a
    // node booted before its center just backs off and retries like any other
    // disconnect, instead of exiting with an enroll error.
    let mut node_id = read_identity(&id_path).map(|id| {
        tracing::info!("node '{name}' using persisted identity {}", id.node_id);
        id.node_id
    });

    let mut backoff = BACKOFF_INITIAL_MS;
    loop {
        let started = std::time::Instant::now();

        // Persist the assigned id the MOMENT the center hands it back — not when
        // the session ends. A session lasts as long as the node is up, so a node
        // killed mid-session would otherwise never write its identity file and
        // would re-enroll on its next boot, minting exactly the duplicate device
        // row this whole flow exists to prevent.
        let persisted = std::sync::Mutex::new(node_id.clone());
        let on_identity = |id: &str, persist: bool| {
            let id = id.to_string();
            let identity = NodeIdentity {
                node_id: id.clone(),
                center: center.clone(),
            };
            let should_persist = {
                let mut cur = persisted.lock().unwrap_or_else(|e| e.into_inner());
                let should_persist = persist && cur.as_deref() != Some(id.as_str());
                *cur = Some(id.clone());
                should_persist
            };
            let id_path = &id_path;
            let name = &name;
            async move {
                if should_persist {
                    persist_identity(Some(id_path), &identity).await;
                    tracing::info!("node '{name}' enrolled as {id}");
                }
            }
        };

        let outcome = run_session(
            &url,
            node_id.as_deref(),
            &name,
            &declared,
            &tags,
            &table,
            &approval_slot,
            &on_identity,
        )
        .await;

        // Carry whatever identity the session settled on into the next attempt.
        node_id = persisted
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        match outcome {
            Ok(()) => tracing::warn!("node session ended cleanly; reconnecting"),
            Err(e) if e.is::<Deregistered>() => {
                // An older center sends neither a reason nor a code: keep the
                // generic message then. A center that does send them gets an
                // accurate one — the refusals (revoked identity, an ambiguous
                // name, an id that belongs to another device) need DIFFERENT
                // operator actions, so the case selects the recovery step.
                let (reason, code) = match e.downcast_ref::<Deregistered>() {
                    Some(d) => (d.reason.clone(), d.code),
                    None => (None, RefusalCode::Unknown),
                };
                let detail = match reason {
                    Some(reason) => format!("the center refused it: {reason}"),
                    None => "the center refused it".to_string(),
                };
                match code.recovery_hint(&name, &id_path) {
                    Some(hint) => tracing::error!(
                        "node '{name}' was refused by the center — {detail}. Recovery: {hint} \
                         Exiting."
                    ),
                    None => tracing::error!(
                        "node '{name}' was refused by the center — {detail}. The center sent no \
                         refusal code (it is an older center), so the case is unknown: check the \
                         center's log. Deleting the node's identity file ({}) only helps when the \
                         CREDENTIAL was revoked — it makes the node join as a NEW node. Exiting.",
                        id_path.display()
                    ),
                }
                return Err(e);
            }
            Err(e) => tracing::error!("node session error: {e}; retrying in {backoff}ms"),
        }

        // Only a session that actually stayed up earns a backoff reset.
        if started.elapsed().as_millis() >= HEALTHY_SESSION_MS {
            backoff = BACKOFF_INITIAL_MS;
        }
        tokio::time::sleep(Duration::from_millis(with_jitter(backoff))).await;
        backoff = (backoff * 2).min(BACKOFF_MAX_MS);
    }
}

/// Install a stderr tracing subscriber for the node process. `RUST_LOG` wins;
/// otherwise `info`, which is the level the enroll / refusal / reconnect lines
/// are emitted at.
pub(crate) fn init_node_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    // A second init (tests, embedding) is not an error worth aborting a node for.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

/// Spread reconnects over ±25% so a fleet does not stampede the center in
/// lockstep after it restarts. Uses the process-wide RNG already in the tree.
fn with_jitter(backoff_ms: u64) -> u64 {
    let spread = backoff_ms / 4;
    if spread == 0 {
        return backoff_ms;
    }
    let offset = rand::random_range(0..=spread * 2);
    backoff_ms.saturating_sub(spread).saturating_add(offset)
}

/// Best-effort persist; a write failure warns but does not abort the node
/// (it will re-enroll on next restart).
async fn persist_identity(path: Option<&Path>, id: &NodeIdentity) {
    let Some(path) = path else {
        return;
    };
    let path = path.to_path_buf();
    let id = id.clone();
    match tokio::task::spawn_blocking(move || write_identity(&path, &id)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!("failed to persist node identity: {e}"),
        Err(e) => tracing::warn!("node identity persistence task failed: {e}"),
    }
}

/// Build the node sandbox + command table. The `ApprovalGate` is wired to a
/// `CenterApprovalRequester` whose channel slot is filled per-connection by
/// `run_session`; until a connection is live the slot is `None` and escalations
/// fail-closed (same as the old headless `None` requester).
async fn build_command_table(
    name: &str,
    config: &alephcore::Config,
    provider: &Arc<SandboxProvider>,
) -> Result<(CommandTable, ApprovalSlot), Box<dyn std::error::Error>> {
    let cfg = &config.sandbox;
    let slot: ApprovalSlot = Arc::new(RwLock::new(None));
    let requester = Arc::new(CenterApprovalRequester::new(slot.clone()));
    let gate = Arc::new(ApprovalGate::new(Some(requester)));
    let sandbox = build_sandbox(
        cfg,
        provider.clone(),
        gate,
        SandboxRateLimitConfig::from(cfg.rate_limit.clone()),
        &config.security,
    );
    let bash = alephcore::builtin_tools::BashExecTool::new().with_sandbox(sandbox);
    let session = SessionKey::ephemeral(format!("node-{name}"));
    let mut table = CommandTable::with_bash(bash, session.clone());
    setup_file_commands(&mut table, &cfg.workspace_root, &session).await?;
    Ok((table, slot))
}

/// Register the node's file commands and make sure their jail root exists.
///
/// `file.read`/`file.write` jail to the per-session workspace directory — the
/// SAME directory the node's bash sandbox runs in, derived from the same
/// session key — so a pushed script can be bash-run and a bash-produced
/// artifact pulled. Deriving both from one session key (instead of passing
/// two independent directories) is what keeps them from drifting apart: a
/// drifted pair writes into one directory while bash executes in another, and
/// both report success.
///
/// The jail root is created HERE, once, during the node's setup: the file
/// commands refuse a root that does not exist ("workspace root unresolved"),
/// and the only other creator was the bash sandbox, which creates the
/// directory lazily on its first execution. A node that had not yet run a bash
/// command therefore failed EVERY `file.read`/`file.write` while still
/// advertising both commands in its declared catalog — so the center's
/// "command not declared by node" check passed and the user only saw a broken
/// tool.
async fn setup_file_commands(
    table: &mut CommandTable,
    workspace_root: &Path,
    session: &SessionKey,
) -> Result<(), Box<dyn std::error::Error>> {
    let jail_root = alephcore::sandbox::workspace::session_workspace_dir(workspace_root, session);
    tokio::fs::create_dir_all(&jail_root).await.map_err(|e| {
        format!(
            "failed to create node workspace dir {}: {e}",
            jail_root.display()
        )
    })?;
    // The jail root the commands are registered with comes from the SAME
    // (workspace_root, session) pair as the directory created above — one
    // derivation, two consumers, so they cannot diverge.
    table.register_file_commands_for_session(workspace_root, session);
    Ok(())
}

/// Run one connected session.
///
/// `on_identity(node_id, persist)` fires as soon as the center's `connect` reply
/// lands — i.e. before the (arbitrarily long) read loop — so the node's identity
/// reaches disk immediately rather than only if the session terminates cleanly.
///
/// Errors carry [`Deregistered`] when the center refused this node outright;
/// the caller treats that as terminal rather than backing off forever.
async fn run_session<F, Fut>(
    url: &str,
    node_id: Option<&str>,
    name: &str,
    declared: &[CommandDeclaration],
    tags: &[String],
    table: &Arc<CommandTable>,
    approval_slot: &ApprovalSlot,
    on_identity: &F,
) -> Result<(), Box<dyn std::error::Error>>
where
    F: Fn(&str, bool) -> Fut + Send + Sync,
    Fut: std::future::Future<Output = ()> + Send,
{
    let (ws, _resp) = tokio_tungstenite::connect_async(url).await?;
    let (mut write, mut read) = ws.split();

    // LAN-trust connect. `commands` + `tags` are the node-detection signal (no
    // other client sends them). `device_id` is our persisted id — omitted on the
    // very first boot, in which case the center mints one and returns it below.
    // No token.
    let mut params = serde_json::Map::new();
    if let Some(id) = node_id {
        params.insert("device_id".into(), json!(id));
    }
    params.insert("device_name".into(), json!(name));
    params.insert("commands".into(), json!(declared));
    params.insert("tags".into(), json!(tags));
    // Version handshake (observation only — the center never refuses a skewed
    // node, see `cluster::maybe_register_node`). Without it a fleet member three
    // releases behind is indistinguishable from a current one, and "that node
    // behaves oddly" has no correlatable signal anywhere.
    params.insert("version".into(), json!(env!("ALEPH_VERSION")));
    let connect = json!({
        "jsonrpc": "2.0", "id": 1, "method": "connect",
        "params": Value::Object(params)
    });
    write
        .send(Message::Text(connect.to_string().into()))
        .await?;

    // Read the connect reply — this is where enrollment happens, so it must NOT
    // be discarded (the old code dropped it and never noticed a refusal).
    let reply = read
        .next()
        .await
        .ok_or("center closed before connect reply")??;
    let Message::Text(text) = reply else {
        return Err("unexpected non-text connect reply".into());
    };
    let reply: Value = serde_json::from_str(text.as_str())?;
    if let Some(err) = reply.get("error") {
        return Err(format!("center refused connect: {err}").into());
    }
    match parse_connect_verdict(&reply) {
        Some(ConnectVerdict::Deregistered { reason, code }) => {
            return Err(Box::new(Deregistered { reason, code }));
        }
        Some(ConnectVerdict::Registered { node_id, persist }) => {
            on_identity(&node_id, persist).await;
        }
        // A center that says nothing about nodes accepted the socket but did not
        // register us — surface it instead of silently idling as a zombie.
        None => {
            return Err(format!("center did not register this node: {reply}").into());
        }
    }
    tracing::info!("node '{name}' connected to center");

    // Bidirectional channel for this connection: outbound mpsc drained by a
    // writer task; a node-side PendingInvokes resolves center responses. This
    // is what lets a blocked bash command (awaiting approval) NOT deadlock the
    // read loop — dispatch runs on spawned tasks while the read loop keeps
    // pumping frames.
    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<String>(64);
    // The node binds the SAME close signal the center does. When the center
    // stops draining our frames, `ReverseRpcChannel::call` reports
    // `OutboundWedged` and asks the owning connection to tear itself down.
    // Without it the node's own wedge was invisible to the node: the socket
    // stayed half-open, the center kept the node in its ONLINE registry, and
    // every command to it timed out until the center's inbound watchdog
    // reaped it — and that watchdog watches INBOUND activity, so it cannot
    // see a write wedge at all.
    let close = Arc::new(tokio::sync::Notify::new());
    let channel = ReverseRpcChannel::with_close(out_tx.clone(), Arc::clone(&close));
    let pending = channel.pending();
    *approval_slot
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(channel);

    let writer = tokio::spawn(async move {
        // BIN-R4-08: surface writer-task errors to the operator log
        // instead of silently breaking on the first send error. A panic
        // inside this body is still invisible to the read loop
        // (tokio::spawn swallows it); the JoinHandle returned below lets
        // a future cleanup pass abort and await it.
        while let Some(frame) = out_rx.recv().await {
            if let Err(e) = write.send(Message::Text(frame.into())).await {
                tracing::warn!(error = %e, "node writer: outbound WS send failed; breaking writer loop");
                break;
            }
        }
    });

    // Run the read loop in an inner block so the cleanup below (fail-close the
    // approval slot + stop the writer) runs on EVERY exit path — including a WS
    // error early-return via `?`, not just the normal loop fall-through.
    let loop_result: Result<(), Box<dyn std::error::Error>> = async {
        loop {
            // The close signal is polled FIRST: a wedged outbound must tear the
            // session down NOW, not after the next inbound frame — which may
            // never come, because the peer is the one that stopped reading.
            let msg = tokio::select! {
                biased;
                () = close.notified() => {
                    tracing::warn!(
                        "node: outbound reverse-RPC channel is wedged (the center stopped reading \
                         our frames); tearing down the session so the node can reconnect"
                    );
                    break;
                }
                msg = read.next() => match msg {
                    Some(msg) => msg,
                    None => break,
                },
            };
            let Message::Text(text) = msg? else { continue };
            let text = text.to_string();

            // Center → node RESPONSE: resolve a node-initiated reverse-RPC call.
            // Same discriminator as the center's own demux
            // (`gateway::server::connection::parse_response_frame`): one rule
            // for both ends of the wire, so a frame can never be a response on
            // one side and a request on the other.
            if let Some(resp) = parse_response_frame(&text) {
                if let Some(id) = resp.id.clone() {
                    pending.resolve(&id, resp);
                }
                continue;
            }

            // Center → node REQUEST (tool.call): dispatch on a spawned task so a
            // long-running command (awaiting approval) does not block this loop.
            let table = Arc::clone(table);
            let out = out_tx.clone();
            tokio::spawn(async move {
                if let Some(reply) = handle_frame(&table, &text).await {
                    let _ = out.send(reply).await;
                }
            });
        }
        Ok(())
    }
    .await;

    // Cleanup on every exit path: fail-close the approval slot + stop the writer.
    *approval_slot
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    writer.abort();
    loop_result?;
    Ok(())
}

/// Parse a frame; if it is a `tool.call` request, dispatch and return the
/// response frame JSON; otherwise `None`.
async fn handle_frame(table: &CommandTable, text: &str) -> Option<String> {
    let v: Value = serde_json::from_str(text).ok()?;
    if v.get("method").and_then(|m| m.as_str()) != Some("tool.call") {
        return None;
    }
    let id = v.get("id").cloned().unwrap_or(Value::Null);
    let params = v.get("params").cloned().unwrap_or(Value::Null);
    let resp = match table.dispatch("tool.call", &params).await {
        Ok(result) => JsonRpcResponse::success(Some(id), result),
        Err(message) => JsonRpcResponse::error(Some(id), -32000, message),
    };
    serde_json::to_string(&resp).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alephcore::sandbox::{Sandbox, SandboxCommand, SandboxError, SandboxOutput};

    /// Inline canned-output sandbox. The library's `MockSandbox` lives under
    /// `#[cfg(test)]` in the alephcore crate, so it is invisible to this
    /// binary's separate test compilation — we stand up a tiny equivalent
    /// here to keep the frame tests meaningful without the real OS driver.
    struct CannedSandbox(SandboxOutput);

    #[async_trait::async_trait]
    impl Sandbox for CannedSandbox {
        async fn execute(&self, _cmd: SandboxCommand) -> Result<SandboxOutput, SandboxError> {
            Ok(self.0.clone())
        }
    }

    fn bash_table() -> CommandTable {
        let sandbox = Arc::new(CannedSandbox(SandboxOutput {
            stdout: b"hi\n".to_vec(),
            exit_code: Some(0),
            duration_ms: 1,
            ..Default::default()
        }));
        let bash = alephcore::builtin_tools::BashExecTool::new().with_sandbox(sandbox);
        CommandTable::with_bash(bash, SessionKey::ephemeral("node-frame-test"))
    }

    #[tokio::test]
    async fn handle_frame_dispatches_tool_call() {
        let table = bash_table();
        let frame = json!({
            "jsonrpc": "2.0", "id": "rpc-1", "method": "tool.call",
            "params": {"tool": "bash", "args": {"cmd": "echo hi"}}
        })
        .to_string();
        let reply = handle_frame(&table, &frame).await.expect("a reply");
        let v: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(v["id"], "rpc-1");
        assert!(v.get("result").is_some(), "success envelope: {v}");
    }

    #[tokio::test]
    async fn handle_frame_rejects_unlisted_tool_with_error() {
        let table = bash_table();
        let frame = json!({
            "jsonrpc": "2.0", "id": 7, "method": "tool.call",
            "params": {"tool": "rm", "args": {}}
        })
        .to_string();
        let reply = handle_frame(&table, &frame).await.expect("a reply");
        let v: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(v["id"], 7);
        assert!(v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not permitted"));
    }

    #[tokio::test]
    async fn handle_frame_ignores_non_tool_call() {
        let table = bash_table();
        let frame = json!({"jsonrpc": "2.0", "id": 1, "result": {"ok": true}}).to_string();
        assert!(handle_frame(&table, &frame).await.is_none());
    }

    /// A center answer of `"result": null` HAS answered. serde maps a JSON
    /// `null` to `None`, so a value-presence test classified that frame as a
    /// REQUEST and the pending reverse-RPC call waited out its full timeout
    /// even though the peer had completed. The node demux must use the shared
    /// shape discriminator.
    #[tokio::test]
    async fn a_null_result_response_resolves_the_pending_call() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(8);
        let channel = ReverseRpcChannel::new(tx);
        let caller = tokio::spawn({
            let channel = channel.clone();
            async move { channel.call("tool.call", json!({}), 2_000).await }
        });

        // The outbound request frame carries the id the call is waiting on.
        let frame = rx.recv().await.expect("outbound request frame");
        let id: Value =
            serde_json::from_str::<Value>(&frame).expect("request frame is JSON")["id"].clone();

        // The center answers with a null result.
        let reply = format!(r#"{{"jsonrpc":"2.0","id":{id},"result":null}}"#);
        let resp = parse_response_frame(&reply).expect("a null result is a completed response");
        assert_eq!(resp.id, Some(id.clone()));
        channel.pending().resolve(&id, resp);

        let answered = caller
            .await
            .expect("call task")
            .expect("resolved, not timed out");
        assert!(answered.result.is_none());
    }

    /// A center REQUEST carries a `method` — it must never be mistaken for
    /// the answer to a node-initiated call, or the request would be swallowed
    /// by the pending table instead of reaching the node's request path.
    #[tokio::test]
    async fn a_center_request_frame_is_not_a_response() {
        let frame = json!({
            "jsonrpc": "2.0", "id": "rpc-7", "method": "tool.call",
            "params": {"tool": "bash", "args": {"cmd": "echo hi"}}
        })
        .to_string();
        assert!(parse_response_frame(&frame).is_none());
    }

    /// The file commands jail to the per-session workspace dir and refuse a
    /// root that does not exist ("workspace root unresolved"). The node
    /// creates it during setup, so `file.read`/`file.write` work on a node
    /// that has not run a bash command yet.
    #[tokio::test]
    async fn setup_creates_the_file_command_jail_root() {
        let scratch = tempfile::tempdir().unwrap();
        let session = SessionKey::ephemeral("node-workspace-test");
        let sandbox = Arc::new(CannedSandbox(SandboxOutput::default()));
        let bash = alephcore::builtin_tools::BashExecTool::new().with_sandbox(sandbox);
        let mut table = CommandTable::with_bash(bash, session.clone());
        setup_file_commands(&mut table, scratch.path(), &session)
            .await
            .expect("file command setup");
        let jail_root =
            alephcore::sandbox::workspace::session_workspace_dir(scratch.path(), &session);
        assert!(
            jail_root.is_dir(),
            "the file commands' jail root must exist before they run: {}",
            jail_root.display()
        );
    }

    #[test]
    fn node_identity_round_trips_through_disk() {
        let id = NodeIdentity {
            node_id: "n-1".into(),
            center: "ws://c".into(),
        };
        // Guard bound here, in the frame that uses the path: dropping it
        // removes the tree. (`alephcore::utils::scratch` is gated to the
        // library's own tests, so this binary spells it out.)
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("identity.json");
        write_identity(&path, &id).unwrap();
        let loaded = read_identity(&path).expect("reads back");
        assert_eq!(loaded, id);
    }

    #[test]
    fn legacy_node_credential_file_parses_and_keeps_node_id() {
        // Pre-LAN-trust `NodeCredential` files carry an extra `bearer` field.
        // serde must drop it and keep the enrolled node_id so an upgraded
        // node does NOT re-enroll (see the `read_identity` migration note).
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("legacy.json");
        std::fs::write(
            &path,
            r#"{"node_id":"n-legacy","bearer":"tok:sig","center":"ws://c"}"#,
        )
        .unwrap();
        let loaded = read_identity(&path).expect("legacy credential file still parses");
        assert_eq!(loaded.node_id, "n-legacy");
        assert_eq!(loaded.center, "ws://c");
    }

    #[test]
    fn connect_verdict_reads_minted_id_and_persist_flag() {
        // First boot: the center mints an id and tells us to persist it.
        let minted = json!({"result": {"node": {"node_id": "uuid-123", "status": "registered", "persist": true}}});
        match parse_connect_verdict(&minted).expect("a verdict") {
            ConnectVerdict::Registered { node_id, persist } => {
                assert_eq!(node_id, "uuid-123");
                assert!(persist);
            }
            ConnectVerdict::Deregistered { .. } => panic!("must be registered"),
        }

        // Reconnect: same id echoed back, nothing new to write to disk.
        let reconnect = json!({"result": {"node": {"node_id": "uuid-123", "status": "registered", "persist": false}}});
        match parse_connect_verdict(&reconnect).expect("a verdict") {
            ConnectVerdict::Registered { node_id, persist } => {
                assert_eq!(node_id, "uuid-123");
                assert!(
                    !persist,
                    "an unchanged id must not rewrite the identity file"
                );
            }
            ConnectVerdict::Deregistered { .. } => panic!("must be registered"),
        }
    }

    #[test]
    fn connect_verdict_detects_deregistration() {
        let kicked = json!({"result": {"node": {"node_id": "uuid-123", "status": "deregistered"}}});
        // An old center sends the status alone — no reason, so the node keeps
        // its generic "deregistered by the center" message.
        assert!(matches!(
            parse_connect_verdict(&kicked),
            Some(ConnectVerdict::Deregistered { reason: None, .. })
        ));
    }

    #[test]
    fn connect_verdict_carries_the_centers_refusal_reason() {
        // A new center explains WHY the node was refused (e.g. the name is
        // shared by several enrolled nodes). The reason must survive the parse
        // so the node can print an accurate, actionable message.
        let refused = json!({"result": {"node": {"status": "deregistered",
            "reason": "3 enrolled nodes share the name 'worker-3'; an operator must deregister the duplicates by id"}}});
        match parse_connect_verdict(&refused).expect("a verdict") {
            ConnectVerdict::Deregistered { reason, code } => {
                let reason = reason.expect("the reason must be carried");
                assert!(reason.contains("share the name"), "{reason}");
                // No code in the reply: the case stays unknown, so the node
                // keeps its generic message rather than guessing.
                assert_eq!(code, RefusalCode::Unknown);
            }
            ConnectVerdict::Registered { .. } => panic!("must be refused"),
        }
    }

    #[test]
    fn connect_verdict_carries_the_refusal_code() {
        // The code names the CASE; the reason carries the center-side detail.
        // The node picks the operator's recovery step from the code, so a
        // revoked identity and an ambiguous name must not read alike.
        let refused = json!({"result": {"node": {"status": "deregistered",
            "reason_code": "revoked",
            "reason": "this node's device record was revoked by cluster.deregister"}}});
        match parse_connect_verdict(&refused).expect("a verdict") {
            ConnectVerdict::Deregistered { reason, code } => {
                assert_eq!(code, RefusalCode::Revoked);
                assert!(reason
                    .expect("the reason must be carried")
                    .contains("revoked"));
            }
            ConnectVerdict::Registered { .. } => panic!("must be refused"),
        }
    }

    #[test]
    fn refusal_codes_map_to_their_recovery_step() {
        // Each known code must carry an operator step; an unknown code must
        // not guess one (the node falls back to the generic message).
        assert!(RefusalCode::Revoked
            .recovery_hint("worker-1", Path::new("/tmp/worker-1.json"))
            .expect("the revoked case needs a step")
            .contains("--reset-identity"));
        assert!(RefusalCode::AmbiguousName
            .recovery_hint("worker-1", Path::new("/tmp/worker-1.json"))
            .expect("the ambiguous case needs a step")
            .contains("deregister"));
        assert!(RefusalCode::IdentityConflict
            .recovery_hint("worker-1", Path::new("/tmp/worker-1.json"))
            .expect("the collision case needs a step")
            .contains("another device"));
        assert!(RefusalCode::Unknown
            .recovery_hint("worker-1", Path::new("/tmp/worker-1.json"))
            .is_none());
    }

    #[test]
    fn reset_identity_file_removes_the_credential_and_is_idempotent() {
        let dir =
            std::env::temp_dir().join(format!("aleph-node-identity-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("worker-1.json");
        std::fs::write(
            &path,
            r#"{"node_id":"uuid-123","center":"ws://127.0.0.1:18790"}"#,
        )
        .expect("seed the identity file");

        assert!(
            reset_identity_file(&path).expect("remove"),
            "the file must go"
        );
        assert!(!path.exists(), "the credential must be gone");
        // A second reset is not an error: the node is already in the wanted state.
        assert!(
            !reset_identity_file(&path).expect("reset again"),
            "a missing file is not a removal"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn connect_verdict_absent_when_center_says_nothing_about_nodes() {
        // A plain Panel-style connect reply, or an error envelope: no node block
        // ⇒ the session errors out instead of idling as an unregistered zombie.
        assert!(parse_connect_verdict(&json!({"result": {"role": "operator"}})).is_none());
        assert!(parse_connect_verdict(&json!({"error": {"code": -32000}})).is_none());
    }

    #[test]
    fn jitter_stays_within_a_quarter_of_the_backoff() {
        for backoff in [BACKOFF_INITIAL_MS, 8_000, BACKOFF_MAX_MS] {
            let spread = backoff / 4;
            for _ in 0..64 {
                let j = with_jitter(backoff);
                assert!(
                    j >= backoff - spread && j <= backoff + spread,
                    "jitter {j} out of ±25% band around {backoff}"
                );
            }
        }
        // Degenerate backoffs must not panic on an empty range.
        assert_eq!(with_jitter(0), 0);
        assert_eq!(with_jitter(3), 3);
    }
}
