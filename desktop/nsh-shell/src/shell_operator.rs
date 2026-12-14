//! Native-only presentation and one-shot selection of a private enrollment offer.

use aleph_desktop::shell_auth::enrollment::{
    BindingAction, EnrollmentEndpoint, EnrollmentPurpose, HostEnrollment, HostEnrollmentOffer,
    NativeEnrollmentIntent, MAX_CREDENTIAL,
};
use aleph_desktop::shell_auth::identity::{IdentityError, VerifiedRelease};
use nsh_core::element::desktop::MenuItem;
use nsh_core::prelude::{blocking, cleanup, spawn};
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio_util::sync::{CancellationToken, DropGuard};
use zeroize::Zeroizing;

/// Input from the private native launcher, with the device credential borrowed
/// from native pairing storage before constructing this value. The signed Core
/// sends the scope and provider generation over the authenticated connection.
/// It must maintain capture and automation isolation through native consent and
/// retire the link before releasing that isolation or changing scope or session.
pub struct PrivateEnrollmentLink {
    pub stream: EnrollmentEndpoint,
    pub release: Arc<VerifiedRelease>,
    pub nonce: [u8; 32],
    pub retired: CancellationToken,
    pub expires: Instant,
    pub device_credential: Zeroizing<String>,
}

/// An authenticated local offer with a single native menu selection. There is
/// no serialized representation or Panel handler for this value.
#[derive(Clone)]
pub struct NativeEnrollmentSelection {
    review: Review,
    permit: Arc<Mutex<Option<Permit>>>,
}

impl NativeEnrollmentSelection {
    /// Check the signed local installation, both processes and the interactive
    /// account before exposing the launcher-supplied selection to the menu.
    pub fn authenticate(
        link: PrivateEnrollmentLink,
        intent: NativeEnrollmentIntent,
    ) -> Result<Self, IdentityError> {
        let host = HostEnrollment::open(
            link.stream,
            link.release,
            link.nonce,
            link.retired,
            link.expires,
        )?;
        let offer = host.prepare()?;
        if offer.intent() != &intent {
            return Err(IdentityError::InvalidProof);
        }
        Self::from_offer(offer, link.device_credential)
    }

    /// Keep Core's authenticated scope, generation and endpoint through native selection.
    pub fn from_authenticated(
        host: HostEnrollment,
        device_credential: Zeroizing<String>,
    ) -> Result<Self, IdentityError> {
        Self::from_offer(host.prepare()?, device_credential)
    }

    fn from_offer(
        offer: HostEnrollmentOffer,
        device_credential: Zeroizing<String>,
    ) -> Result<Self, IdentityError> {
        if !(1..=MAX_CREDENTIAL).contains(&device_credential.len()) {
            return Err(IdentityError::InvalidProof);
        }
        let (retired, expires) = offer.lifetime();
        let retire_on_drop = retired.clone().drop_guard();
        let review = Review::new(
            offer.intent(),
            offer.account().to_owned(),
            hex::encode(offer.archive_fingerprint()),
            offer.generation(),
        );
        let selection = Self {
            review,
            permit: Arc::new(Mutex::new(Some(Permit {
                retired: retired.clone(),
                retire_on_drop,
                expires,
                execute: Box::new(move || offer.complete(&device_credential)),
            }))),
        };
        Ok(selection)
    }

    fn take(&self) -> Option<Permit> {
        self.permit.lock().ok()?.take().filter(Permit::is_current)
    }

    fn item(&self, refresh: impl Fn() + Clone + 'static) -> Option<MenuItem> {
        if !self
            .permit
            .lock()
            .ok()?
            .as_ref()
            .is_some_and(Permit::is_current)
        {
            return None;
        }
        let selection = self.clone();
        Some(self.review.item(move || {
            let Some(permit) = selection.take() else {
                refresh();
                return;
            };
            refresh();
            let action = selection.review.action;
            let result = blocking(move || permit.run());
            spawn(async move {
                let message = match result.await {
                    Ok(Ok(generation)) => match action {
                        BindingAction::Enroll => {
                            format!("Enrolled binding generation {generation}.")
                        }
                        BindingAction::Inspect => {
                            format!("Current binding generation is {generation}.")
                        }
                        BindingAction::Revoke { .. } => {
                            format!("Revoked binding generation {generation}.")
                        }
                    },
                    _ => "Aleph could not confirm the binding result.".into(),
                };
                let _ = nsh_base::alert_dialog()
                    .title("Shell Authority")
                    .description(message)
                    .action("close", "OK")
                    .show()
                    .await;
            });
        }))
    }

    pub(crate) fn watch(&self, refresh: impl Fn() + 'static) {
        let Some((retired, expires)) = self.permit.lock().ok().and_then(|pending| {
            pending
                .as_ref()
                .map(|permit| (permit.retired.clone(), permit.expires))
        }) else {
            return;
        };
        let pending = Arc::clone(&self.permit);
        let on_cleanup = retired.clone();
        let clear = move || {
            on_cleanup.cancel();
            if let Ok(mut pending) = pending.lock() {
                pending.take();
            }
        };
        cleanup(clear.clone());
        spawn(async move {
            tokio::select! {
                _ = retired.cancelled() => {}
                _ = tokio::time::sleep_until(expires.into()) => {}
            }
            clear();
            refresh();
        });
    }
}

pub(crate) fn menu(
    selections: &[NativeEnrollmentSelection],
    refresh: impl Fn() + Clone + 'static,
) -> Option<MenuItem> {
    let items: Vec<_> = selections
        .iter()
        .filter_map(|selection| selection.item(refresh.clone()))
        .collect();
    (!items.is_empty()).then(|| MenuItem::submenu("Shell Authority", items))
}

struct Permit {
    retired: CancellationToken,
    retire_on_drop: DropGuard,
    expires: Instant,
    execute: Box<dyn FnOnce() -> Result<NonZeroU64, IdentityError> + Send>,
}

impl Permit {
    fn is_current(&self) -> bool {
        !self.retired.is_cancelled() && Instant::now() < self.expires
    }

    fn run(self) -> Result<NonZeroU64, IdentityError> {
        if !self.is_current() {
            return Err(IdentityError::Retired);
        }
        let Self {
            retire_on_drop,
            execute,
            ..
        } = self;
        let result = execute();
        drop(retire_on_drop);
        result
    }
}

#[derive(Clone)]
struct Review {
    action: BindingAction,
    operator: String,
    requester: String,
    os_account: String,
    archive: String,
    provider_generation: NonZeroU64,
    purpose: EnrollmentPurpose,
}

impl Review {
    fn new(
        intent: &NativeEnrollmentIntent,
        os_account: String,
        archive: String,
        provider_generation: NonZeroU64,
    ) -> Self {
        let (action, requester, purpose) = intent.clone().into_scope();
        Self {
            action,
            operator: intent.operator().to_owned(),
            requester,
            os_account,
            archive,
            provider_generation,
            purpose,
        }
    }

    fn item(&self, select: impl Fn() + 'static) -> MenuItem {
        let verb = match self.action {
            BindingAction::Enroll => "Enroll",
            BindingAction::Inspect => "Inspect",
            BindingAction::Revoke { .. } => "Revoke",
        };
        let detail = |label: String| MenuItem::new(label).disabled(true);
        let mut items = vec![
            detail(format!("Operator: {}", self.operator)),
            detail(format!("Requester: {}", self.requester)),
            detail(format!("Local OS account: {}", self.os_account)),
            detail(format!("Local release SHA-256: {}", self.archive)),
        ];
        let purpose = match &self.purpose {
            EnrollmentPurpose::Install => {
                items.push(detail("Purpose: Software installation".into()));
                items.push(detail("Target: This desktop installation".into()));
                "Software installation"
            }
            EnrollmentPurpose::Unlock { purpose } => {
                items.push(detail("Purpose: Unlock protected credentials".into()));
                items.push(detail(format!("Credential purpose: {purpose}")));
                "Credential unlock"
            }
            EnrollmentPurpose::Login {
                host,
                account,
                scopes,
            } => {
                items.push(detail("Purpose: Sign in to GitHub".into()));
                items.push(detail(format!("Target: {account} at {host}")));
                items.extend(scopes.iter().map(|scope| detail(format!("Scope: {scope}"))));
                "GitHub sign-in"
            }
        };
        items.push(detail(format!(
            "Provider generation: {}",
            self.provider_generation
        )));
        if let BindingAction::Revoke { binding_generation } = self.action {
            items.push(detail(format!("Binding generation: {binding_generation}")));
        }
        items.extend([
            MenuItem::separator(),
            MenuItem::new(format!("{verb} binding")).on_select(select),
        ]);
        MenuItem::submenu(format!("{verb} · {} · {purpose}", self.requester), items)
    }
}

#[cfg(test)]
mod tests;
