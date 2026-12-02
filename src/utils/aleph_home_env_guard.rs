#[cfg(test)]
pub(crate) static ALEPH_HOME_TEST_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) struct AlephHomeEnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::ffi::OsString>,
}

#[cfg(test)]
impl AlephHomeEnvGuard {
    /// Lock and snapshot `$ALEPH_HOME` without changing it — for a test that
    /// only reads paths derived from it and must not race a test that changes
    /// it. The snapshot is taken under the lock, so it is never another test's
    /// temporary value.
    pub(crate) fn acquire() -> Self {
        let lock = ALEPH_HOME_TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var_os("ALEPH_HOME");
        Self {
            _lock: lock,
            previous,
        }
    }

    pub(crate) fn acquire_and_set(value: impl AsRef<std::ffi::OsStr>) -> Self {
        let guard = Self::acquire();
        std::env::set_var("ALEPH_HOME", value);
        guard
    }

    /// Lock and REMOVE `$ALEPH_HOME` for the guard's lifetime, restoring
    /// whatever it was on drop. For a test that needs `get_config_dir()` to
    /// have no override at all — not a test-supplied one either — because it
    /// is proving the "neither ALEPH_HOME nor HOME resolves" failure mode.
    ///
    /// Unix only: the matching ledger-failure test that uses this guard
    /// (`a_failing_ledger_still_reports_ok_for_a_real_spawn`) is `cfg(unix)`
    /// because Windows' `home_dir()` also honours `USERPROFILE` and the
    /// legacy `HOMEDRIVE`+`HOMEPATH` pair, so a single ALEPH_HOME clear is
    /// not enough to make `aleph_home()` resolve to `None`.
    #[cfg(unix)]
    pub(crate) fn acquire_and_clear() -> Self {
        let lock = ALEPH_HOME_TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var_os("ALEPH_HOME");
        std::env::remove_var("ALEPH_HOME");
        Self {
            _lock: lock,
            previous,
        }
    }
}

#[cfg(test)]
impl Drop for AlephHomeEnvGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => std::env::set_var("ALEPH_HOME", value),
            None => std::env::remove_var("ALEPH_HOME"),
        }
    }
}
