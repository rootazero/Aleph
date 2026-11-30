use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use aleph_protocol::desktop_bridge::methods::ax::AxMutation;
use aleph_protocol::desktop_capability::{
    DesktopActRequest, DesktopCommandError, DesktopDelivery, DesktopEffect, DesktopErrorCode,
    DesktopReceipt, DesktopReceiptState, DesktopSessionOpened, MAX_VALUE_BYTES, valid_request_id,
};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const SESSION_LIMIT: usize = 128;
const ACTION_LIMIT: usize = 256;
const SESSION_LIFETIME: Duration = Duration::from_secs(30 * 60);
const RECEIPT_LIFETIME: Duration = Duration::from_secs(5 * 60);
const PRE_SUBMISSION_LIFETIME: Duration = Duration::from_secs(60);

type SessionMap = Mutex<HashMap<String, SessionEntry>>;

#[derive(Clone, Default)]
pub(super) struct DesktopSessions(Arc<SessionMap>);

struct SessionEntry {
    owner: String,
    expires: Instant,
    closed: Option<Instant>,
    cancellation: CancellationToken,
    actions: HashMap<String, ActionEntry>,
    in_flight: Option<String>,
}

struct ActionEntry {
    fingerprint: [u8; 32],
    receipt: watch::Sender<DesktopReceipt>,
}

#[derive(Clone)]
pub(super) struct DesktopSession {
    pub(super) id: String,
    pub(super) expires: Instant,
    pub(super) cancellation: CancellationToken,
    authority: Weak<SessionMap>,
}

pub(super) enum DesktopActionAdmission {
    Existing(DesktopReceipt),
    New(DesktopActionTicket),
}

#[derive(Clone)]
pub(super) struct DesktopActionTicket {
    pub(super) session: DesktopSession,
    pub(super) deadline: Instant,
    receipt: watch::Receiver<DesktopReceipt>,
}

impl SessionEntry {
    fn ended_at(&self) -> Instant {
        self.closed.unwrap_or(self.expires)
    }

    fn active_at(&self, now: Instant) -> bool {
        now < self.ended_at()
    }

    fn retained_at(&self, now: Instant) -> bool {
        now < self.ended_at() + RECEIPT_LIFETIME
    }
}

impl DesktopSessions {
    pub(super) fn open(&self, owner: &str) -> Result<DesktopSessionOpened, DesktopErrorCode> {
        let mut entries = self.0.lock().expect("desktop sessions poisoned");
        let now = Instant::now();
        entries.retain(|_, entry| entry.retained_at(now));
        if entries.len() >= SESSION_LIMIT {
            return Err(DesktopErrorCode::CapacityExceeded);
        }
        let id = Uuid::new_v4().to_string();
        let expires = now + SESSION_LIFETIME;
        let cancellation = CancellationToken::new();
        entries.insert(
            id.clone(),
            SessionEntry {
                owner: owner.into(),
                expires,
                closed: None,
                cancellation: cancellation.clone(),
                actions: HashMap::new(),
                in_flight: None,
            },
        );
        let authority = Arc::downgrade(&self.0);
        tokio::spawn(reclaim_session(
            authority,
            id.clone(),
            expires,
            cancellation,
        ));
        let expires_at = chrono::Utc::now() + SESSION_LIFETIME;
        Ok(DesktopSessionOpened {
            session_id: id,
            expires_at: expires_at.to_rfc3339(),
        })
    }

    pub(super) fn active(&self, owner: &str, id: &str) -> Result<DesktopSession, DesktopErrorCode> {
        let entries = self.0.lock().expect("desktop sessions poisoned");
        let entry = owned_entry(&entries, owner, id)?;
        if !entry.active_at(Instant::now()) {
            return Err(DesktopErrorCode::SessionUnavailable);
        }
        Ok(self.session(id, entry))
    }

    fn session(&self, id: &str, entry: &SessionEntry) -> DesktopSession {
        DesktopSession {
            id: id.into(),
            expires: entry.expires,
            cancellation: entry.cancellation.clone(),
            authority: Arc::downgrade(&self.0),
        }
    }

    pub(super) fn close(&self, owner: &str, id: &str) -> Result<(), DesktopErrorCode> {
        let mut entries = self.0.lock().expect("desktop sessions poisoned");
        let now = Instant::now();
        let entry = entries
            .get_mut(id)
            .filter(|entry| entry.owner == owner && entry.retained_at(now))
            .ok_or(DesktopErrorCode::SessionUnavailable)?;
        if entry.active_at(now) {
            entry.closed = Some(now);
        }
        entry.cancellation.cancel();
        Ok(())
    }

    pub(super) fn get_receipt(
        &self,
        owner: &str,
        id: &str,
        request_id: &str,
    ) -> Result<DesktopReceipt, DesktopErrorCode> {
        let entries = self.0.lock().expect("desktop sessions poisoned");
        let entry = owned_entry(&entries, owner, id)?;
        let action = entry
            .actions
            .get(request_id)
            .ok_or(DesktopErrorCode::RequestUnavailable)?;
        Ok(action.receipt.borrow().clone())
    }

    pub(super) fn admit_action(
        &self,
        owner: &str,
        request: &DesktopActRequest,
    ) -> Result<DesktopActionAdmission, DesktopErrorCode> {
        if !valid_request_id(&request.request_id)
            || request.element.is_empty()
            || matches!(&request.mutation, AxMutation::SetValue { value } if value.len() > MAX_VALUE_BYTES)
            || matches!(&request.mutation, AxMutation::Perform { action } if action.trim().is_empty())
        {
            return Err(DesktopErrorCode::InvalidInput);
        }
        let normalized = serde_json::to_vec(&(&request.element, &request.mutation))
            .map_err(|_| DesktopErrorCode::InvalidInput)?;
        let fingerprint = Sha256::digest(normalized).into();
        let mut entries = self.0.lock().expect("desktop sessions poisoned");
        let now = Instant::now();
        let entry = entries
            .get_mut(&request.session_id)
            .filter(|entry| entry.owner == owner && entry.active_at(now))
            .ok_or(DesktopErrorCode::SessionUnavailable)?;
        if let Some(existing) = entry.actions.get(&request.request_id) {
            if existing.fingerprint != fingerprint {
                return Err(DesktopErrorCode::RequestConflict);
            }
            return Ok(DesktopActionAdmission::Existing(
                existing.receipt.borrow().clone(),
            ));
        }
        if entry.in_flight.is_some() {
            return Err(DesktopErrorCode::ActionPending);
        }
        if entry.actions.len() >= ACTION_LIMIT {
            return Err(DesktopErrorCode::CapacityExceeded);
        }
        let (sender, receipt) = watch::channel(DesktopReceipt {
            session_id: request.session_id.clone(),
            request_id: request.request_id.clone(),
            state: DesktopReceiptState::Pending,
            delivery: DesktopDelivery::Undelivered,
            effect: None,
            error: None,
        });
        entry.actions.insert(
            request.request_id.clone(),
            ActionEntry {
                fingerprint,
                receipt: sender,
            },
        );
        entry.in_flight = Some(request.request_id.clone());
        Ok(DesktopActionAdmission::New(DesktopActionTicket {
            session: self.session(&request.session_id, entry),
            deadline: entry.expires.min(now + PRE_SUBMISSION_LIFETIME),
            receipt,
        }))
    }
}

fn owned_entry<'a>(
    entries: &'a HashMap<String, SessionEntry>,
    owner: &str,
    id: &str,
) -> Result<&'a SessionEntry, DesktopErrorCode> {
    entries
        .get(id)
        .filter(|entry| entry.owner == owner && entry.retained_at(Instant::now()))
        .ok_or(DesktopErrorCode::SessionUnavailable)
}

async fn reclaim_session(
    authority: Weak<SessionMap>,
    id: String,
    expires: Instant,
    cancellation: CancellationToken,
) {
    tokio::select! {
        _ = tokio::time::sleep_until(expires) => cancellation.cancel(),
        () = cancellation.cancelled() => {}
    }
    let remove_at = authority.upgrade().and_then(|authority| {
        let entries = authority.lock().expect("desktop sessions poisoned");
        entries
            .get(&id)
            .map(|entry| entry.ended_at() + RECEIPT_LIFETIME)
    });
    if let Some(remove_at) = remove_at {
        tokio::time::sleep_until(remove_at).await;
        if let Some(authority) = authority.upgrade() {
            authority
                .lock()
                .expect("desktop sessions poisoned")
                .remove(&id);
        }
    }
}

impl DesktopSession {
    /// Run a short synchronous operation serialized with close and submission.
    pub(super) fn with_active<T>(&self, f: impl FnOnce() -> T) -> Result<T, DesktopErrorCode> {
        let authority = self
            .authority
            .upgrade()
            .ok_or(DesktopErrorCode::SessionUnavailable)?;
        let entries = authority.lock().expect("desktop sessions poisoned");
        let entry = entries
            .get(&self.id)
            .ok_or(DesktopErrorCode::SessionUnavailable)?;
        if !entry.active_at(Instant::now()) {
            return Err(DesktopErrorCode::SessionUnavailable);
        }
        Ok(f())
    }
}

impl DesktopActionTicket {
    pub(super) fn current(&self) -> DesktopReceipt {
        self.receipt.borrow().clone()
    }

    pub(super) fn cancellation(&self) -> &CancellationToken {
        &self.session.cancellation
    }

    pub(super) async fn wait(&self, until: Instant) -> DesktopReceipt {
        let mut receipt = self.receipt.clone();
        let _ = tokio::time::timeout_at(
            until,
            receipt.wait_for(|value| value.state != DesktopReceiptState::Pending),
        )
        .await;
        receipt.borrow().clone()
    }

    pub(super) fn claim_submission(&self) -> Result<(), DesktopErrorCode> {
        let authority = self
            .session
            .authority
            .upgrade()
            .ok_or(DesktopErrorCode::SessionUnavailable)?;
        let entries = authority.lock().expect("desktop sessions poisoned");
        let now = Instant::now();
        let entry = entries
            .get(&self.session.id)
            .filter(|entry| entry.active_at(now))
            .ok_or(DesktopErrorCode::SessionUnavailable)?;
        if now >= self.deadline {
            return Err(DesktopErrorCode::ApprovalRefused);
        }
        let mut receipt = self.current();
        if receipt.state != DesktopReceiptState::Pending
            || receipt.delivery != DesktopDelivery::Undelivered
        {
            return Err(DesktopErrorCode::ActionPending);
        }
        let action = entry
            .actions
            .get(&receipt.request_id)
            .ok_or(DesktopErrorCode::RequestUnavailable)?;
        receipt.delivery = DesktopDelivery::Submitted;
        action.receipt.send_replace(receipt);
        Ok(())
    }

    pub(super) fn settle(
        &self,
        state: DesktopReceiptState,
        effect: Option<DesktopEffect>,
        error: Option<DesktopCommandError>,
    ) {
        let Some(authority) = self.session.authority.upgrade() else {
            return;
        };
        let mut entries = authority.lock().expect("desktop sessions poisoned");
        let Some(entry) = entries.get_mut(&self.session.id) else {
            return;
        };
        let mut receipt = self.current();
        if receipt.state != DesktopReceiptState::Pending || state == DesktopReceiptState::Pending {
            return;
        }
        if receipt.delivery == DesktopDelivery::Submitted && state == DesktopReceiptState::Unknown {
            receipt.delivery = DesktopDelivery::Unknown;
        }
        receipt.state = state;
        receipt.effect = effect;
        receipt.error = error;
        let Some(action) = entry.actions.get(&receipt.request_id) else {
            return;
        };
        action.receipt.send_replace(receipt);
        entry.in_flight = None;
    }
}

#[cfg(test)]
mod tests;
