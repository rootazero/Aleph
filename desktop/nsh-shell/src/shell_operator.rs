//! Native-only presentation and one-shot selection of a private enrollment offer.

use aleph_desktop::shell_auth::enrollment::{
    BindingAction, EnrollmentEndpoint, EnrollmentPurpose, HostEnrollment, NativeEnrollmentIntent,
};
use aleph_desktop::shell_auth::identity::{IdentityError, VerifiedRelease};
use nsh_core::element::{desktop::MenuItem, reactive::Owner};
use nsh_core::prelude::{blocking, spawn};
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
    choice: Option<(Review, NativeEnrollmentIntent)>,
    permit: Arc<Mutex<Option<Permit>>>,
    retired: CancellationToken,
    view_closed: CancellationToken,
    reopen: Option<Arc<Reopen>>,
}

type Exchange = Box<dyn FnOnce() -> Result<Vec<NativeEnrollmentSelection>, IdentityError> + Send>;
type OpenMenu = Arc<
    Mutex<
        dyn FnMut(CancellationToken) -> Result<Vec<NativeEnrollmentSelection>, IdentityError>
            + Send,
    >,
>;

struct Reopen {
    owner: CancellationToken,
    exchange: Mutex<Option<OpenMenu>>,
    attempt: Mutex<Option<CancellationToken>>,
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
        let selection = Self::from_authenticated(host, link.device_credential)?;
        if selection.choice.as_ref().map(|(_, scope)| scope) != Some(&intent) {
            return Err(IdentityError::InvalidProof);
        }
        Ok(selection)
    }

    /// Keep Core's authenticated scope, generation and endpoint through native selection.
    pub fn from_authenticated(
        host: HostEnrollment,
        device_credential: Zeroizing<String>,
    ) -> Result<Self, IdentityError> {
        let menu = host.wait_for_local_menu()?.local_menu(&device_credential)?;
        if menu.choices().count() != 1 {
            return Err(IdentityError::InvalidProof);
        }
        Self::from_menu(menu)
            .pop()
            .ok_or(IdentityError::InvalidProof)
    }

    pub(crate) fn from_menu(
        menu: aleph_desktop::shell_auth::enrollment::HostEnrollmentMenu,
    ) -> Vec<Self> {
        let (retired, expires) = menu.lifetime();
        let view_closed = CancellationToken::new();
        let intents: Vec<_> = menu.choices().cloned().collect();
        let account = menu.account().to_owned();
        let archive = hex::encode(menu.archive_fingerprint());
        let generation = menu.generation();
        let permit = Arc::new(Mutex::new(Some(Permit {
            retire_on_drop: retired.clone().drop_guard(),
            retired: retired.clone(),
            expires,
            execute: Box::new(move |selected| menu.select(selected)),
        })));
        intents
            .into_iter()
            .map(|intent| Self {
                choice: Some((
                    Review::new(&intent, account.clone(), archive.clone(), generation),
                    intent,
                )),
                permit: permit.clone(),
                view_closed: view_closed.clone(),
                reopen: None,
                retired: retired.clone(),
            })
            .collect()
    }

    fn take(
        &self,
        visible: bool,
    ) -> Option<impl FnOnce() -> Result<NonZeroU64, IdentityError> + Send + 'static> {
        if !self.can_report(visible) {
            return None;
        }
        let permit = self.permit.lock().ok()?.take().filter(Permit::is_current)?;
        let intent = self.choice.as_ref()?.1.clone();
        Some(move || permit.run(intent))
    }

    #[cfg(any(
        test,
        all(
            feature = "tsx-panel",
            any(target_os = "linux", target_os = "macos", windows)
        )
    ))]
    pub(crate) fn check_unlock(active: bool, deadline: Instant) -> Result<(), IdentityError> {
        if !active {
            return Err(IdentityError::Retired);
        }
        if Instant::now() >= deadline {
            return Err(IdentityError::AccountUnverified);
        }
        Ok(())
    }

    #[cfg(any(
        test,
        all(
            feature = "tsx-panel",
            any(target_os = "linux", target_os = "macos", windows)
        )
    ))]
    pub(crate) fn after_ready(
        menu: Result<Vec<Self>, IdentityError>,
    ) -> Result<Vec<Self>, IdentityError> {
        if !matches!(
            menu,
            Err(IdentityError::AccountUnverified | IdentityError::PeerClosed)
        ) {
            return menu;
        }
        Ok(vec![Self::retry_only()])
    }

    #[cfg(any(
        test,
        all(
            feature = "tsx-panel",
            any(target_os = "linux", target_os = "macos", windows)
        )
    ))]
    pub(crate) fn retry_only() -> Self {
        let retired = CancellationToken::new();
        retired.cancel();
        Self {
            choice: None,
            permit: Arc::new(Mutex::new(None)),
            retired,
            view_closed: CancellationToken::new(),
            reopen: None,
        }
    }

    #[cfg(any(
        test,
        all(
            feature = "tsx-panel",
            any(target_os = "linux", target_os = "macos", windows)
        )
    ))]
    pub(crate) fn allow_reopen(
        &mut self,
        owner: CancellationToken,
        exchange: impl FnMut(CancellationToken) -> Result<Vec<Self>, IdentityError> + Send + 'static,
    ) {
        self.set_reopen(owner, Arc::new(Mutex::new(exchange)));
    }

    fn set_reopen(&mut self, owner: CancellationToken, exchange: OpenMenu) {
        self.reopen = Some(Arc::new(Reopen {
            attempt: Mutex::new(None),
            owner,
            exchange: Mutex::new(Some(exchange)),
        }));
    }

    pub(crate) fn park(&self) -> Option<Self> {
        let slot = self.reopen.as_ref()?;
        let open = slot.exchange.lock().ok()?.take()?;
        self.retire();
        if slot.owner.is_cancelled() {
            return None;
        }
        let mut parked = self.clone();
        parked.view_closed = CancellationToken::new();
        parked.set_reopen(slot.owner.clone(), open);
        Some(parked)
    }

    fn can_reopen(&self) -> bool {
        self.retired.is_cancelled()
            && !self.view_closed.is_cancelled()
            && self.reopen.as_ref().is_some_and(|slot| {
                !slot.owner.is_cancelled()
                    && slot.exchange.lock().is_ok_and(|f| f.is_some())
                    && slot.attempt.lock().is_ok_and(|a| a.is_none())
            })
    }

    fn take_reopen(&self) -> Option<Exchange> {
        if !self.can_reopen() {
            return None;
        }
        let slot = self.reopen.as_ref()?;
        let exchange = slot.exchange.lock().ok()?.clone()?;
        let owner = slot.owner.clone();
        let closed = self.view_closed.clone();
        let attempt = owner.child_token();
        let mut pending = slot.attempt.lock().ok()?;
        if pending.is_some() || closed.is_cancelled() {
            return None;
        }
        *pending = Some(attempt.clone());
        drop(pending);
        let slot = slot.clone();
        Some(Box::new(move || {
            let mut open = exchange.lock().map_err(|_| IdentityError::Retired)?;
            if attempt.is_cancelled() || closed.is_cancelled() {
                return Err(IdentityError::Retired);
            }
            let result = open(attempt);
            slot.attempt
                .lock()
                .map_err(|_| IdentityError::Retired)?
                .take();
            if owner.is_cancelled() || closed.is_cancelled() {
                return Err(IdentityError::Retired);
            }
            result
        }))
    }

    fn can_report(&self, visible: bool) -> bool {
        visible && !self.view_closed.is_cancelled()
    }

    fn item(
        &self,
        locale: aleph_i18n::Locale,
        window: Owner,
        refresh: impl Fn() + Clone + 'static,
        visible: impl Fn() -> bool + Clone + 'static,
    ) -> Option<MenuItem> {
        if self.view_closed.is_cancelled()
            || !self
                .permit
                .lock()
                .ok()?
                .as_ref()
                .is_some_and(Permit::is_current)
        {
            return None;
        }
        let selection = self.clone();
        let (review, _) = self.choice.as_ref()?;
        let action = review.action;
        Some(review.item(locale, move || {
            let Some(permit) = selection.take(visible()) else {
                refresh();
                return;
            };
            refresh();
            let selection = selection.clone();
            let visible = visible.clone();
            in_window(window, move || {
                let result = blocking(permit);
                spawn(async move {
                    let outcome = result.await;
                    if !selection.can_report(visible()) {
                        return;
                    }
                    let message = match outcome {
                        Ok(Ok(generation)) => match action {
                            BindingAction::Enroll => {
                                aleph_i18n::native::enrolled(locale, &generation.to_string())
                            }
                            BindingAction::Inspect => {
                                aleph_i18n::native::current(locale, &generation.to_string())
                            }
                            BindingAction::Revoke { .. } => {
                                aleph_i18n::native::revoked(locale, &generation.to_string())
                            }
                        },
                        _ => aleph_i18n::native::unconfirmed(locale),
                    };
                    let _ = nsh_base::alert_dialog()
                        .title(aleph_i18n::native::authority(locale))
                        .description(message)
                        .action("close", aleph_i18n::native::ok(locale))
                        .show()
                        .await;
                });
            });
        }))
    }

    pub(crate) fn retire(&self) {
        self.view_closed.cancel();
        if let Some(slot) = &self.reopen {
            if let Ok(mut attempt) = slot.attempt.lock() {
                if let Some(stop) = attempt.take() {
                    stop.cancel();
                }
            }
            if let Ok(mut pending) = slot.exchange.lock() {
                pending.take();
            }
        }
        self.cancel_offer();
    }

    fn cancel_offer(&self) {
        self.retired.cancel();
        if let Ok(mut pending) = self.permit.lock() {
            pending.take();
        }
    }

    #[cfg(all(
        feature = "embedded-core",
        feature = "tsx-panel",
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    pub(crate) fn launch_token(&self) -> Option<CancellationToken> {
        Some(self.reopen.as_ref()?.owner.clone())
    }

    pub(crate) fn watch(&self, refresh: impl Fn() + 'static) {
        let Some((retired, expires)) = self.permit.lock().ok().and_then(|pending| {
            pending
                .as_ref()
                .map(|permit| (permit.retired.clone(), permit.expires))
        }) else {
            return;
        };
        let selection = self.clone();
        spawn(async move {
            tokio::select! {
                _ = retired.cancelled() => {}
                _ = tokio::time::sleep_until(expires.into()) => {}
            }
            selection.cancel_offer();
            refresh();
        });
    }
}

// The Panel can open a native review. Only the visible desktop owns the choices and permit.
static ENROLLMENT: std::sync::LazyLock<tokio::sync::broadcast::Sender<()>> =
    std::sync::LazyLock::new(|| tokio::sync::broadcast::channel(1).0);

pub(crate) fn request_enrollment() -> bool {
    ENROLLMENT.send(()).is_ok()
}

pub(crate) fn listen_enrollment(
    read: impl Fn() -> Vec<NativeEnrollmentSelection> + 'static,
    visible: impl Fn() -> bool + 'static,
    publish: impl Fn(Vec<NativeEnrollmentSelection>) + 'static,
    refresh: impl Fn() + 'static,
) {
    use aleph_i18n::native;
    let mut requests = ENROLLMENT.subscribe();
    spawn(async move {
        while !matches!(
            requests.recv().await,
            Err(tokio::sync::broadcast::error::RecvError::Closed)
        ) {
            if !visible() {
                continue;
            }
            let locale = crate::host_locale();
            let mut group = read();
            if let Some(exchange) = group.first().and_then(|s| s.take_reopen()) {
                refresh();
                if let Ok(Ok(fresh)) = blocking(exchange).await {
                    if !visible() || !group[0].can_report(true) {
                        continue;
                    }
                    publish(fresh);
                    group = read();
                }
            }
            let mut sheet = nsh_base::alert_dialog()
                .title(native::authority(locale))
                .action_sheet();
            let mut choices = Vec::new();
            for selection in group {
                let Some((review, _)) = &selection.choice else {
                    continue;
                };
                if !matches!(review.action, BindingAction::Enroll)
                    || !selection
                        .permit
                        .lock()
                        .is_ok_and(|p| p.as_ref().is_some_and(Permit::is_current))
                {
                    continue;
                }
                let (title, _, details) = review.details(locale);
                sheet = sheet.action(choices.len().to_string(), title.clone());
                choices.push((selection, title, details));
            }
            let message = if choices.is_empty() {
                native::unconfirmed(locale)
            } else {
                let Ok(result) = sheet
                    .cancel("close", aleph_i18n::common::cancel(locale))
                    .show()
                    .await
                else {
                    continue;
                };
                let Some(index) = result.action.and_then(|id| id.parse::<usize>().ok()) else {
                    continue;
                };
                let Some((selection, title, details)) = choices.get(index) else {
                    continue;
                };
                if !selection.can_report(visible()) {
                    continue;
                }
                let answer = nsh_base::alert_dialog()
                    .title(title.clone())
                    .description(details.join("\n"))
                    .cancel("close", aleph_i18n::common::cancel(locale))
                    .action("enroll", native::enroll_binding(locale))
                    .show()
                    .await;
                if !matches!(answer,Ok(result) if result.action.as_deref()==Some("enroll")) {
                    continue;
                }
                let Some(permit) = selection.take(visible()) else {
                    continue;
                };
                refresh();
                let result = blocking(permit).await;
                if !selection.can_report(visible()) {
                    continue;
                }
                match result {
                    Ok(Ok(generation)) => native::enrolled(locale, &generation.to_string()),
                    _ => native::unconfirmed(locale),
                }
            };
            if visible() {
                let _ = nsh_base::alert_dialog()
                    .title(native::authority(locale))
                    .description(message)
                    .action("close", native::ok(locale))
                    .show()
                    .await;
            }
        }
    });
}

pub(crate) fn menu_visibility(
    read: impl Fn() -> Option<bool> + 'static,
) -> nsh_core::prelude::Signal<Option<bool>> {
    let visible = nsh_core::prelude::signal(None);
    nsh_core::element::effect(move || visible.set(read()));
    visible
}

pub(crate) fn active_menu(
    group: &mut Vec<NativeEnrollmentSelection>,
    local: bool,
    visible: Option<bool>,
) -> bool {
    if local && visible != Some(false) {
        // Before the first native report, retain the offer without publishing it.
        return visible.is_some();
    }
    let parked = group.first().and_then(|first| first.park());
    for old in group.drain(..) {
        old.retire();
    }
    group.extend(parked);
    false
}

pub(crate) fn menu(
    locale: aleph_i18n::Locale,
    window: Owner,
    selections: &[NativeEnrollmentSelection],
    publish: impl Fn(Vec<NativeEnrollmentSelection>) + Clone + 'static,
    refresh: impl Fn() + Clone + 'static,
    visible: impl Fn() -> bool + Clone + 'static,
) -> Option<MenuItem> {
    let mut items: Vec<_> = selections
        .iter()
        .filter_map(|selection| selection.item(locale, window, refresh.clone(), visible.clone()))
        .collect();
    if let Some(old) = selections
        .first()
        .filter(|old| items.is_empty() && old.can_reopen())
        .cloned()
    {
        items.push(
            MenuItem::new(aleph_i18n::native::reopen(locale)).on_select(move || {
                if !visible() {
                    return;
                }
                let Some(exchange) = old.take_reopen() else {
                    return;
                };
                refresh();
                let visible = visible.clone();
                let old = old.clone();
                let publish = publish.clone();
                let refresh = refresh.clone();
                in_window(window, move || {
                    let result = blocking(exchange);
                    spawn(async move {
                        let result = result.await;
                        refresh();
                        if !old.can_report(visible()) {
                            return;
                        }
                        if let Ok(Ok(fresh)) = result {
                            publish(fresh);
                        } else {
                            let _ = nsh_base::alert_dialog()
                                .title(aleph_i18n::native::authority(locale))
                                .description(aleph_i18n::native::verify_failed(locale))
                                .action("close", aleph_i18n::native::ok(locale))
                                .show()
                                .await;
                        }
                    });
                });
            }),
        );
    }
    (!items.is_empty()).then(|| MenuItem::submenu(aleph_i18n::native::authority(locale), items))
}

fn in_window(owner: Owner, task: impl FnOnce()) {
    if owner.is_live() {
        owner.run(task);
    }
}

struct Permit {
    retired: CancellationToken,
    retire_on_drop: DropGuard,
    expires: Instant,
    execute: Box<dyn FnOnce(NativeEnrollmentIntent) -> Result<NonZeroU64, IdentityError> + Send>,
}

impl Permit {
    fn is_current(&self) -> bool {
        !self.retired.is_cancelled() && Instant::now() < self.expires
    }

    fn run(self, intent: NativeEnrollmentIntent) -> Result<NonZeroU64, IdentityError> {
        if !self.is_current() {
            return Err(IdentityError::Retired);
        }
        let Self {
            retire_on_drop,
            execute,
            ..
        } = self;
        let result = execute(intent);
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

    fn details(&self, locale: aleph_i18n::Locale) -> (String, String, Vec<String>) {
        use aleph_i18n::native;
        let (verb, binding) = match self.action {
            BindingAction::Enroll => (native::enroll(locale), native::enroll_binding(locale)),
            BindingAction::Inspect => (native::inspect(locale), native::inspect_binding(locale)),
            BindingAction::Revoke { .. } => {
                (native::revoke(locale), native::revoke_binding(locale))
            }
        };
        let detail = |label: String| label;
        let mut items = vec![
            detail(native::operator(locale, &self.operator)),
            detail(native::requester(locale, &self.requester)),
            detail(native::os_account(locale, &self.os_account)),
            detail(native::archive(locale, &self.archive)),
        ];
        let purpose = match &self.purpose {
            EnrollmentPurpose::Install => {
                items.push(detail(native::install_purpose(locale)));
                items.push(detail(native::install_target(locale)));
                native::install(locale)
            }
            EnrollmentPurpose::Unlock { purpose } => {
                items.push(detail(native::unlock_purpose(locale)));
                items.push(detail(native::credential(locale, purpose)));
                native::unlock(locale)
            }
            EnrollmentPurpose::SshConnect { host, account } => {
                items.push(detail(native::target(locale, account, host)));
                "SSH".to_owned()
            }
            EnrollmentPurpose::Login {
                host,
                account,
                scopes,
            } => {
                items.push(detail(native::login_purpose(locale)));
                items.push(detail(native::target(locale, account, host)));
                items.extend(
                    scopes
                        .iter()
                        .map(|scope| detail(native::scope(locale, scope))),
                );
                native::login(locale)
            }
        };
        items.push(detail(native::provider_generation(
            locale,
            &self.provider_generation.to_string(),
        )));
        if let BindingAction::Revoke { binding_generation } = self.action {
            items.push(detail(native::binding_generation(
                locale,
                &binding_generation.to_string(),
            )));
        }
        (
            native::review(locale, &purpose, &self.requester, &verb),
            binding,
            items,
        )
    }

    fn item(&self, locale: aleph_i18n::Locale, select: impl Fn() + 'static) -> MenuItem {
        let (title, binding, details) = self.details(locale);
        let mut items: Vec<_> = details
            .into_iter()
            .map(|label| MenuItem::new(label).disabled(true))
            .collect();
        items.extend([
            MenuItem::separator(),
            MenuItem::new(binding).on_select(select),
        ]);
        MenuItem::submenu(title, items)
    }
}

#[cfg(test)]
mod tests;
