use nsh_updater::Available;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Available(Arc<Available>, String),
    Installing {
        package: Arc<Available>,
        latest: Option<Arc<Available>>,
    },
    Failed(Arc<Available>, String),
}

struct Check {
    asked: bool,
}

#[derive(Default)]
pub(crate) struct Offers {
    state: State,
    revision: u32,
    check: Option<Check>,
}

pub(crate) enum Notice {
    Offer { id: String, version: String },
    Current,
    Error(String),
}

impl Offers {
    #[cfg(any(test, feature = "tsx-panel"))]
    pub(crate) fn status(&self) -> serde_json::Value {
        use serde_json::json;
        let (state, package) = match &self.state {
            State::Idle => return json!({"state":"idle", "revision":self.revision}),
            State::Available(package, _) => ("available", package),
            State::Installing { package, .. } => ("installing", package),
            State::Failed(package, _) => ("failed", package),
        };
        json!({"state":state, "revision":self.revision, "version":package.version})
    }

    fn transition(&mut self, state: State) {
        self.state = state;
        self.revision = self.revision.wrapping_add(1);
    }

    pub(crate) fn begin_check(&mut self, asked: bool) -> bool {
        if matches!(self.state, State::Installing { .. }) {
            return false;
        }
        if let Some(check) = &mut self.check {
            check.asked |= asked;
            return false;
        }
        self.check = Some(Check { asked });
        true
    }

    pub(crate) fn checked(&mut self, result: Result<Option<Available>, String>) -> Option<Notice> {
        let check = self.check.take()?;
        if let State::Installing { latest, .. } = &mut self.state {
            if let Ok(offer) = result {
                if offer.as_ref() != latest.as_deref() {
                    *latest = offer.map(Arc::new);
                }
            }
            return None;
        }
        match result {
            Ok(Some(package)) => {
                if let State::Available(current, id) | State::Failed(current, id) = &self.state {
                    if current.as_ref() == &package {
                        return check.asked.then(|| Notice::Offer {
                            id: id.clone(),
                            version: package.version,
                        });
                    }
                }
                let id = Uuid::new_v4().to_string();
                let version = package.version.clone();
                self.transition(State::Available(Arc::new(package), id.clone()));
                Some(Notice::Offer { id, version })
            }
            Ok(None) => {
                if !matches!(self.state, State::Idle) {
                    self.transition(State::Idle);
                }
                check.asked.then_some(Notice::Current)
            }
            Err(error) => check.asked.then_some(Notice::Error(error)),
        }
    }

    pub(crate) fn notification_revision(&self, press: &str) -> Option<u32> {
        match &self.state {
            State::Available(_, id) | State::Failed(_, id) if id == press => Some(self.revision),
            _ => None,
        }
    }

    pub(crate) fn begin_install(&mut self, revision: u32) -> Option<Arc<Available>> {
        if revision != self.revision {
            return None;
        }
        let (State::Available(package, _) | State::Failed(package, _)) = &self.state else {
            return None;
        };
        let install = Arc::clone(package);
        self.transition(State::Installing {
            package: Arc::clone(package),
            latest: Some(Arc::clone(package)),
        });
        Some(install)
    }

    pub(crate) fn failed(&mut self) {
        let State::Installing { package, latest } = &mut self.state else {
            return;
        };
        let state = match latest.take() {
            None => State::Idle,
            Some(offer) if offer == *package => State::Failed(offer, Uuid::new_v4().to_string()),
            Some(offer) => State::Available(offer, Uuid::new_v4().to_string()),
        };
        self.transition(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn package(hash: &str) -> Available {
        let mut package = Available::default();
        package.version = "26.9.2".into();
        package.url = "https://example.com/aleph.zip".into();
        package.sha256 = Some(hash.into());
        package
    }

    fn offer(offers: &mut Offers, hash: &str) -> (u32, String) {
        assert!(offers.begin_check(false));
        let Some(Notice::Offer { id, .. }) = offers.checked(Ok(Some(package(hash)))) else {
            panic!("a new package must be announced")
        };
        (offers.notification_revision(&id).unwrap(), id)
    }

    #[test]
    fn same_version_replacement_invalidates_confirmation_and_notification() {
        let mut offers = Offers::default();
        assert_eq!(offers.status(), json!({"state":"idle","revision":0}));
        let (old_revision, old) = offer(&mut offers, "a");
        assert_eq!(
            offers.status(),
            json!({"state":"available","revision":1,"version":"26.9.2"})
        );
        assert!(offers.begin_check(false));
        assert!(offers.checked(Ok(Some(package("a")))).is_none());
        assert_eq!(offers.notification_revision(&old), Some(old_revision));
        let (current_revision, _) = offer(&mut offers, "b");
        assert_eq!(current_revision, 2);
        assert_eq!(offers.notification_revision(&old), None);
        assert!(offers.begin_install(old_revision).is_none());
        assert_eq!(
            offers.begin_install(current_revision).as_deref(),
            Some(&package("b"))
        );
        assert!(offers.begin_install(current_revision).is_none());
        assert_eq!(
            offers.status(),
            json!({"state":"installing","revision":3,"version":"26.9.2"})
        );
        assert!(!offers.begin_check(true));
    }

    #[test]
    fn coalesced_manual_check_reports_errors_and_withdrawal_clears_the_offer() {
        let mut offers = Offers::default();
        let (revision, id) = offer(&mut offers, "a");
        assert!(offers.begin_check(false));
        assert!(!offers.begin_check(true));
        assert!(matches!(
            offers.checked(Err("offline".into())),
            Some(Notice::Error(_))
        ));
        assert_eq!(
            offers.notification_revision(super::super::NOTIFICATION),
            None
        );
        assert_eq!(offers.notification_revision(&id), Some(revision));
        assert!(offers.begin_check(true));
        assert!(matches!(offers.checked(Ok(None)), Some(Notice::Current)));
        assert_eq!(offers.status(), json!({"state":"idle","revision":2}));
        assert_eq!(offers.notification_revision(&id), None);
        assert!(offers.begin_install(revision).is_none());
    }

    fn check_during_install(result: Option<Available>, fail_first: bool) -> Offers {
        let mut offers = Offers::default();
        let (revision, id) = offer(&mut offers, "a");
        assert!(offers.begin_check(false));
        assert_eq!(
            offers.begin_install(revision).as_deref(),
            Some(&package("a"))
        );
        if fail_first {
            offers.failed();
            offers.checked(Ok(result));
        } else {
            let installing = offers.status();
            assert!(offers.checked(Ok(result)).is_none());
            assert_eq!(offers.status(), installing);
            assert!(offers.begin_install(2).is_none());
            offers.failed();
        }
        assert_eq!(offers.notification_revision(&id), None);
        assert!(offers.begin_install(revision).is_none());
        offers
    }

    #[test]
    fn withdrawal_before_install_failure_prevents_retry() {
        let mut offers = check_during_install(None, false);
        assert_eq!(offers.status(), json!({"state":"idle","revision":3}));
        assert!(offers.begin_install(3).is_none());
    }

    #[test]
    fn withdrawal_after_install_failure_prevents_retry() {
        let mut offers = check_during_install(None, true);
        assert_eq!(offers.status(), json!({"state":"idle","revision":4}));
        assert!(offers.begin_install(3).is_none());
        assert!(offers.begin_install(4).is_none());
    }

    #[test]
    fn same_version_replacement_before_or_after_failure_offers_only_the_new_package() {
        for (fail_first, revision) in [(false, 3), (true, 4)] {
            let mut offers = check_during_install(Some(package("b")), fail_first);
            assert_eq!(offers.status()["state"], "available");
            assert!(offers.begin_install(revision - 1).is_none());
            assert_eq!(
                offers.begin_install(revision).as_deref(),
                Some(&package("b"))
            );
        }
    }

    #[test]
    fn unchanged_offer_before_or_after_failure_allows_retry() {
        for fail_first in [false, true] {
            let mut offers = check_during_install(Some(package("a")), fail_first);
            assert_eq!(offers.status()["state"], "failed");
            assert_eq!(offers.begin_install(3).as_deref(), Some(&package("a")));
        }
    }

    #[test]
    fn a_check_error_cannot_replace_an_install_and_failure_needs_new_confirmation() {
        let mut offers = Offers::default();
        let (revision, id) = offer(&mut offers, "a");
        assert!(offers.begin_check(true));
        assert!(offers.begin_install(revision).is_some());
        assert_eq!(offers.notification_revision(&id), None);
        assert!(offers.checked(Err("offline".into())).is_none());
        offers.failed();
        assert_eq!(
            offers.status(),
            json!({"state":"failed","revision":3,"version":"26.9.2"})
        );
        assert!(offers.begin_install(revision).is_none());
        assert_eq!(offers.begin_install(3).as_deref(), Some(&package("a")));
    }
}
