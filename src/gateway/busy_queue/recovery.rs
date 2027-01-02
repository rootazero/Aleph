//! Process-lifetime recovery of withdrawn Panel drafts, under the lane mutex.
use crate::sync_primitives::Mutex;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::OnceLock;

pub const CHUNK_BYTES: usize = 48 * 1024;
const SESSION_BYTES: usize = 16 * 1024 * 1024;
const RECEIPTS: usize = 1024;
pub const REFUSED: &str = "Queued draft is unavailable";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WithdrawAction {
    Edit,
    Remove,
}

#[derive(Clone, Serialize)]
pub struct RecoverySummary {
    pub recovery_id: String,
    pub run_id: String,
    pub byte_len: usize,
}
struct Draft {
    owner: String,
    summary: RecoverySummary,
    bytes: Vec<u8>,
}
struct Receipt {
    session: String,
    owner: String,
    key: String,
    target: String,
    action: Option<WithdrawAction>,
    result: Value,
}

fn receipts() -> crate::sync_primitives::MutexGuard<'static, VecDeque<Receipt>> {
    static RECEIPTS: OnceLock<Mutex<VecDeque<Receipt>>> = OnceLock::new();
    RECEIPTS
        .get_or_init(|| Mutex::new(VecDeque::new()))
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

fn replay(
    receipts: &VecDeque<Receipt>,
    session: &str,
    owner: &str,
    key: &str,
    target: &str,
    action: Option<WithdrawAction>,
) -> Result<Option<Value>, &'static str> {
    // The key is unique per caller and RPC method, including across sessions.
    let existing = receipts.iter().find(|receipt| {
        receipt.owner == owner && receipt.key == key && receipt.action.is_some() == action.is_some()
    });
    match existing {
        Some(receipt)
            if receipt.session == session
                && receipt.target == target
                && receipt.action == action =>
        {
            Ok(Some(receipt.result.clone()))
        }
        Some(_) => Err("Idempotency key was already used for another queue operation"),
        None => Ok(None),
    }
}

fn remember(receipts: &mut VecDeque<Receipt>, receipt: Receipt) {
    if receipts.len() == RECEIPTS {
        receipts.pop_front();
    }
    receipts.push_back(receipt);
}

#[derive(Default)]
pub(super) struct RecoveryStore {
    drafts: Vec<Draft>,
}

impl RecoveryStore {
    pub(super) fn is_empty(&self) -> bool {
        self.drafts.is_empty()
    }
}

/// Caller holds the same session admission lock as try_claim and force insert.
pub(crate) fn withdraw(
    session: &str,
    owner: &str,
    run: &str,
    action: WithdrawAction,
    key: &str,
) -> Result<Value, &'static str> {
    let mut map = super::lock();
    let mut receipts = receipts();
    if let Some(result) = replay(&receipts, session, owner, key, run, Some(action))? {
        return Ok(result);
    }
    let lane = map.get_mut(session).ok_or(REFUSED)?;
    let ticket = lane
        .tickets
        .iter_mut()
        .find(|t| {
            t.run_id == run
                && !t.cancelled
                && t.panel_draft.as_ref().is_some_and(|d| d.issuer == owner)
        })
        .ok_or(REFUSED)?;
    let draft = ticket.panel_draft.as_ref().ok_or(REFUSED)?;
    let result = if action == WithdrawAction::Edit {
        // Prepare the entire payload and check both budgets before cancellation.
        // In-memory Panel uploads must retain bytes; never recover an empty surrogate.
        if draft.attachments.iter().any(|a| a.data.is_none()) {
            return Err("Draft attachment bytes are unavailable; draft was kept queued");
        }
        let attachments: Vec<_> = draft
            .attachments
            .iter()
            .map(|attachment| {
                json!({
                    "name": attachment.filename.as_deref().unwrap_or(&attachment.id),
                    "mime_type": attachment.mime_type,
                    "data": STANDARD.encode(attachment.data.as_deref().unwrap_or_default()),
                })
            })
            .collect();
        let bytes =
            serde_json::to_vec(&json!({"message": draft.message, "attachments": attachments}))
                .map_err(|_| "Cannot encode queued draft")?;
        let used: usize = lane.recovery.drafts.iter().map(|d| d.bytes.len()).sum();
        if lane.recovery.drafts.len() >= lane.panel_capacity
            || bytes.len() > SESSION_BYTES.saturating_sub(used)
        {
            return Err("Draft recovery is full; draft was kept queued");
        }
        let summary = RecoverySummary {
            recovery_id: uuid::Uuid::new_v4().to_string(),
            run_id: run.into(),
            byte_len: bytes.len(),
        };
        let result = json!({"status": "recoverable", "recovery_id": summary.recovery_id, "byte_len": summary.byte_len});
        lane.recovery.drafts.push(Draft {
            owner: owner.into(),
            summary,
            bytes,
        });
        result
    } else {
        json!({"status": "removed"})
    };
    ticket.cancelled = true;
    remember(
        &mut receipts,
        Receipt {
            session: session.into(),
            owner: owner.into(),
            key: key.into(),
            target: run.into(),
            action: Some(action),
            result: result.clone(),
        },
    );
    lane.wake.notify_waiters();
    Ok(result)
}

pub fn summaries(session: &str, owner: &str) -> Vec<RecoverySummary> {
    super::lock()
        .get(session)
        .map(|lane| {
            lane.recovery
                .drafts
                .iter()
                .filter(|d| d.owner == owner)
                .map(|d| d.summary.clone())
                .collect()
        })
        .unwrap_or_default()
}
pub fn read(
    session: &str,
    owner: &str,
    recovery: &str,
    offset: usize,
) -> Result<Value, &'static str> {
    let map = super::lock();
    let draft = map
        .get(session)
        .and_then(|lane| {
            lane.recovery
                .drafts
                .iter()
                .find(|d| d.owner == owner && d.summary.recovery_id == recovery)
        })
        .ok_or(REFUSED)?;
    if offset >= draft.bytes.len() {
        return Err("Invalid recovery offset");
    }
    let end = offset.saturating_add(CHUNK_BYTES).min(draft.bytes.len());
    Ok(
        json!({"offset": offset, "data_base64": STANDARD.encode(&draft.bytes[offset..end]), "next_offset": if end == draft.bytes.len() { None } else { Some(end) }}),
    )
}
pub fn ack(session: &str, owner: &str, recovery: &str, key: &str) -> Result<Value, &'static str> {
    let mut map = super::lock();
    let mut receipts = receipts();
    if let Some(result) = replay(&receipts, session, owner, key, recovery, None)? {
        return Ok(result);
    }
    let lane = map.get_mut(session).ok_or(REFUSED)?;
    let index = lane
        .recovery
        .drafts
        .iter()
        .position(|d| d.owner == owner && d.summary.recovery_id == recovery)
        .ok_or(REFUSED)?;
    lane.recovery.drafts.remove(index);
    if lane.is_empty() {
        map.remove(session);
    }
    let result = json!({"status": "acknowledged"});
    remember(
        &mut receipts,
        Receipt {
            session: session.into(),
            owner: owner.into(),
            key: key.into(),
            target: recovery.into(),
            action: None,
            result: result.clone(),
        },
    );
    Ok(result)
}

pub(super) fn claim_waiter(
    lane: &str,
    max_per_session: usize,
    payload: &super::durable::QueuedRunPayload,
) -> Option<super::TicketGuard> {
    let mut lanes = super::lock();
    if !super::durable::still_queued(payload) {
        return None;
    }
    super::register_locked(
        &mut lanes,
        lane,
        max_per_session,
        &payload.run_id,
        super::Registration::Journaled,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::execution_engine::RunRequest;
    fn gate_test_request(session: &SessionKey, run: &str) -> RunRequest {
        RunRequest {
            run_id: run.into(),
            input: String::new(),
            session_key: session.clone(),
            timeout_secs: None,
            metadata: Default::default(),
            attachments: Vec::new(),
            pending_media: std::sync::Arc::new(tokio::sync::Mutex::new(Vec::new())),
            workspace_override: None,
            max_iterations_override: None,
            model_override: None,
            telecom_public: None,
            telecom_authority: None,
        }
    }
    use crate::routing::session_key::SessionKey;

    #[test]
    fn panel_recovery_reads_full_payload_across_frames() {
        let session = SessionKey::peer("main", "panel-recovery-frames");
        let key = session.to_key_string();
        let mut request = gate_test_request(&session, "large");
        request.input = "文".repeat(384 * 1024 / 3);
        request
            .attachments
            .push(crate::gateway::channel::Attachment {
                id: "file".into(),
                filename: Some("file.bin".into()),
                mime_type: "application/octet-stream".into(),
                data: Some(vec![0xa5; 512 * 1024]),
                size: Some(512 * 1024),
                url: None,
                path: None,
                is_voice_note: false,
                is_video_note: false,
            });
        let expected = serde_json::to_vec(&json!({"message": request.input, "attachments": [{"name": "file.bin", "mime_type": "application/octet-stream", "data": STANDARD.encode(vec![0xa5; 512 * 1024])}]})).unwrap();
        assert!(expected.len() > 1024 * 1024);
        let ticket =
            super::super::register_panel_draft(&mut request, "alice".into(), 2, false).unwrap();
        assert!(withdraw(&key, "bob", "large", WithdrawAction::Edit, "withdraw").is_err());
        assert!(!ticket.is_cancelled());
        let receipt = withdraw(&key, "alice", "large", WithdrawAction::Edit, "withdraw").unwrap();
        drop(ticket);
        assert_eq!(
            withdraw(&key, "alice", "large", WithdrawAction::Edit, "withdraw").unwrap(),
            receipt
        );
        let id = receipt["recovery_id"].as_str().unwrap();
        assert_eq!(
            receipt["byte_len"].as_u64().unwrap() as usize,
            expected.len()
        );
        assert!(read(&key, "bob", id, 0).is_err());
        assert!(read("different-session", "alice", id, 0).is_err());
        assert!(ack("different-session", "alice", id, "ack").is_err());
        assert!(ack(&key, "bob", id, "ack").is_err());
        assert!(summaries(&key, "bob").is_empty());
        assert_eq!(summaries(&key, "alice").len(), 1);
        let mut actual = Vec::new();
        let mut offset = 0;
        loop {
            let chunk = read(&key, "alice", id, offset).unwrap();
            assert_eq!(chunk["offset"], offset);
            let bytes = STANDARD
                .decode(chunk["data_base64"].as_str().unwrap())
                .unwrap();
            assert!(bytes.len() <= CHUNK_BYTES);
            actual.extend(bytes);
            let Some(next) = chunk["next_offset"].as_u64() else {
                break;
            };
            offset = next as usize;
        }
        assert_eq!(actual, expected);
        assert!(read(&key, "alice", id, expected.len()).is_err());
        let result = ack(&key, "alice", id, "ack").unwrap();
        assert_eq!(ack(&key, "alice", id, "ack").unwrap(), result);
        assert!(read(&key, "alice", id, 0).is_err());
        assert!(summaries(&key, "alice").is_empty());
    }

    #[test]
    fn panel_recovery_byte_budget_preserves_waiter() {
        let session = SessionKey::peer("main", "panel-recovery-bytes");
        let key = session.to_key_string();
        let mut request = gate_test_request(&session, "oversize");
        request.input = "x".repeat(SESSION_BYTES);
        let ticket =
            super::super::register_panel_draft(&mut request, "alice".into(), 2, false).unwrap();
        assert_eq!(
            withdraw(&key, "alice", "oversize", WithdrawAction::Edit, "edit"),
            Err("Draft recovery is full; draft was kept queued")
        );
        assert!(!ticket.is_cancelled());
        assert!(summaries(&key, "alice").is_empty());
    }

    #[test]
    fn panel_recovery_capacity_preserves_waiter_and_receipt_binding() {
        let session = SessionKey::peer("main", "panel-recovery-capacity");
        let key = session.to_key_string();
        let mut first = gate_test_request(&session, "first");
        first.input = "original".into();
        let first_ticket =
            super::super::register_panel_draft(&mut first, "alice".into(), 1, false).unwrap();
        let receipt = withdraw(&key, "alice", "first", WithdrawAction::Edit, "first-key").unwrap();
        let mut second = gate_test_request(&session, "second");
        second.input = "must stay".into();
        let second_ticket =
            super::super::register_panel_draft(&mut second, "alice".into(), 1, false).unwrap();
        assert!(withdraw(&key, "alice", "second", WithdrawAction::Edit, "second-key").is_err());
        assert!(!second_ticket.is_cancelled());
        assert!(withdraw(&key, "alice", "second", WithdrawAction::Remove, "first-key").is_err());
        assert!(!second_ticket.is_cancelled());
        let id = receipt["recovery_id"].as_str().unwrap();
        ack(&key, "alice", id, "ack-first").unwrap();
        let removed = withdraw(&key, "alice", "second", WithdrawAction::Remove, "remove").unwrap();
        assert!(second_ticket.is_cancelled());
        drop(second_ticket);
        assert_eq!(
            withdraw(&key, "alice", "second", WithdrawAction::Remove, "remove").unwrap(),
            removed
        );
        drop(first_ticket);
    }
}
