use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use aleph_protocol::desktop_bridge::methods::ax::{AxMutation, AX_REFERENCE_TTL_SECS};
use aleph_protocol::desktop_capability::{
    valid_request_id, DesktopActRequest, DesktopCommandError, DesktopDelivery, DesktopEffect,
    DesktopErrorCode, DesktopReceipt, DesktopReceiptState, DesktopSessionOpened, MAX_VALUE_BYTES,
};
use sha2::{Digest, Sha256};
use tokio::sync::{watch, Notify};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::capability::computer_use::ComputerUseCall;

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
    native_snapshot: Option<(Instant, ComputerUseCall)>,
    snapshot_changed: Arc<Notify>,
}

struct ActionEntry {
    fingerprint: [u8; 32],
    deadline: Instant,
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
    pub(super) approval_cancel: CancellationToken,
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

    fn settle_elapsed_action(&mut self, now: Instant) {
        let Some(action) = self.in_flight.as_ref().and_then(|id| self.actions.get(id)) else {
            return;
        };
        let code = if !self.active_at(now) {
            DesktopErrorCode::SessionUnavailable
        } else if now >= action.deadline {
            DesktopErrorCode::ApprovalRefused
        } else {
            return;
        };
        let mut receipt = action.receipt.borrow().clone();
        if receipt.delivery == DesktopDelivery::Undelivered {
            receipt.state = DesktopReceiptState::Refused;
            receipt.error = Some(super::dispatch::command_error(code));
            action.receipt.send_replace(receipt);
            self.in_flight = None;
        }
    }
}

impl DesktopSessions {
    pub(super) fn open(&self, owner: &str) -> Result<DesktopSessionOpened, DesktopErrorCode> {
        let mut expired_pins = Vec::new();
        let mut entries = self.0.lock().expect("desktop sessions poisoned");
        let now = Instant::now();
        entries.retain(|_, entry| {
            if entry.retained_at(now) {
                true
            } else {
                expired_pins.extend(entry.native_snapshot.take());
                false
            }
        });
        if entries.len() >= SESSION_LIMIT {
            return Err(DesktopErrorCode::CapacityExceeded);
        }
        let id = Uuid::new_v4().to_string();
        let expires = now + SESSION_LIFETIME;
        let cancellation = CancellationToken::new();
        let snapshot_changed = Arc::new(Notify::new());
        entries.insert(
            id.clone(),
            SessionEntry {
                owner: owner.into(),
                expires,
                closed: None,
                cancellation: cancellation.clone(),
                actions: HashMap::new(),
                in_flight: None,
                native_snapshot: None,
                snapshot_changed: Arc::clone(&snapshot_changed),
            },
        );
        let authority = Arc::downgrade(&self.0);
        tokio::spawn(reclaim_session(
            authority,
            id.clone(),
            expires,
            cancellation,
            snapshot_changed,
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
        entry.settle_elapsed_action(now);
        entry.cancellation.cancel();
        let snapshot = entry.native_snapshot.take();
        drop(entries);
        drop(snapshot);
        Ok(())
    }

    pub(super) fn get_receipt(
        &self,
        owner: &str,
        id: &str,
        request_id: &str,
    ) -> Result<DesktopReceipt, DesktopErrorCode> {
        let mut entries = self.0.lock().expect("desktop sessions poisoned");
        let now = Instant::now();
        let entry = entries
            .get_mut(id)
            .filter(|entry| entry.owner == owner && entry.retained_at(now))
            .ok_or(DesktopErrorCode::SessionUnavailable)?;
        entry.settle_elapsed_action(now);
        let action = entry
            .actions
            .get(request_id)
            .ok_or(DesktopErrorCode::RequestUnavailable)?;
        let receipt = action.receipt.borrow().clone();
        Ok(receipt)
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
        entry.settle_elapsed_action(now);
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
        let deadline = entry.expires.min(now + PRE_SUBMISSION_LIFETIME);
        entry.actions.insert(
            request.request_id.clone(),
            ActionEntry {
                fingerprint,
                deadline,
                receipt: sender,
            },
        );
        entry.in_flight = Some(request.request_id.clone());
        Ok(DesktopActionAdmission::New(DesktopActionTicket {
            session: self.session(&request.session_id, entry),
            deadline,
            approval_cancel: entry.cancellation.child_token(),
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
    snapshot_changed: Arc<Notify>,
) {
    let remove_at = loop {
        let Some(book) = authority.upgrade() else {
            return;
        };
        let (deadline, released, remove_at) = {
            let mut entries = book.lock().expect("desktop sessions poisoned");
            let Some(entry) = entries.get_mut(&id) else {
                return;
            };
            let now = Instant::now();
            let ended = cancellation.is_cancelled() || !entry.active_at(now);
            let released = if ended
                || entry
                    .native_snapshot
                    .as_ref()
                    .is_some_and(|(until, _)| now >= *until)
            {
                entry.native_snapshot.take()
            } else {
                None
            };
            let deadline = entry
                .native_snapshot
                .as_ref()
                .map_or(expires, |(until, _)| expires.min(*until));
            (
                deadline,
                released,
                ended.then(|| entry.ended_at() + RECEIPT_LIFETIME),
            )
        };
        drop(released);
        drop(book);
        if let Some(remove_at) = remove_at {
            cancellation.cancel();
            break remove_at;
        }
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => {},
            _ = snapshot_changed.notified() => {},
            _ = cancellation.cancelled() => {},
        }
    };
    tokio::time::sleep_until(remove_at).await;
    if let Some(authority) = authority.upgrade() {
        let removed = authority
            .lock()
            .expect("desktop sessions poisoned")
            .remove(&id);
        drop(removed);
    }
}

impl DesktopSession {
    /// Keep a generation warm while the session has unexpired native references.
    pub(super) fn publish_snapshot<T, E>(
        &self,
        call: Option<ComputerUseCall>,
        publish: impl FnOnce() -> Result<T, E>,
    ) -> Result<Result<T, E>, DesktopErrorCode> {
        let authority = self
            .authority
            .upgrade()
            .ok_or(DesktopErrorCode::SessionUnavailable)?;
        let mut entries = authority.lock().expect("desktop sessions poisoned");
        let entry = entries
            .get_mut(&self.id)
            .ok_or(DesktopErrorCode::SessionUnavailable)?;
        if !entry.active_at(Instant::now()) {
            return Err(DesktopErrorCode::SessionUnavailable);
        }
        let published = publish();
        let mut call = call;
        let prior = if published.is_ok() {
            call.take().and_then(|call| {
                entry.snapshot_changed.notify_one();
                entry.native_snapshot.replace((
                    Instant::now() + Duration::from_secs(AX_REFERENCE_TTL_SECS),
                    call,
                ))
            })
        } else {
            None
        };
        drop(entries);
        drop(prior);
        Ok(published)
    }
}

impl DesktopActionTicket {
    pub(super) fn current(&self) -> DesktopReceipt {
        self.receipt.borrow().clone()
    }

    pub(super) async fn wait(&self, until: Instant) -> DesktopReceipt {
        let mut receipt = self.receipt.clone();
        let _ = tokio::time::timeout_at(
            until,
            receipt.wait_for(|value| value.state != DesktopReceiptState::Pending),
        )
        .await;
        let value = receipt.borrow().clone();
        value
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
        // The guard has authorized the native boundary. Until the provider
        // reports back, it may still refuse before issuing the write.
        receipt.delivery = DesktopDelivery::Unknown;
        action.receipt.send_replace(receipt);
        Ok(())
    }

    pub(super) async fn wait_for_claim_or_settlement(&self) {
        let _ = self
            .receipt
            .clone()
            .wait_for(|receipt| {
                receipt.state != DesktopReceiptState::Pending
                    || receipt.delivery != DesktopDelivery::Undelivered
            })
            .await;
    }

    pub(super) fn refuse_before_submission(&self, error: DesktopCommandError) -> bool {
        self.finish(DesktopReceiptState::Refused, None, Some(error), true)
    }

    pub(super) fn settle(
        &self,
        state: DesktopReceiptState,
        effect: Option<DesktopEffect>,
        error: Option<DesktopCommandError>,
    ) {
        self.finish(state, effect, error, false);
    }

    fn finish(
        &self,
        state: DesktopReceiptState,
        effect: Option<DesktopEffect>,
        error: Option<DesktopCommandError>,
        undelivered_only: bool,
    ) -> bool {
        let Some(authority) = self.session.authority.upgrade() else {
            return false;
        };
        let mut entries = authority.lock().expect("desktop sessions poisoned");
        let Some(entry) = entries.get_mut(&self.session.id) else {
            return false;
        };
        let mut receipt = self.current();
        if receipt.state != DesktopReceiptState::Pending
            || state == DesktopReceiptState::Pending
            || (undelivered_only && receipt.delivery != DesktopDelivery::Undelivered)
        {
            return false;
        }
        receipt.delivery = match state {
            DesktopReceiptState::Succeeded | DesktopReceiptState::Failed => {
                DesktopDelivery::Submitted
            }
            DesktopReceiptState::Refused => DesktopDelivery::Undelivered,
            _ => receipt.delivery,
        };
        receipt.state = state;
        receipt.effect = effect;
        receipt.error = error;
        let Some(action) = entry.actions.get(&receipt.request_id) else {
            return false;
        };
        action.receipt.send_replace(receipt);
        entry.in_flight = None;
        true
    }
}

#[cfg(test)]
mod tests;
