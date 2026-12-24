// SSRF (Server-Side Request Forgery) protection for browser navigation.
// Thin wrapper over the core SSRF engine (`crate::security::ssrf`).

use std::borrow::Cow;
use std::fmt;

use crate::security::ssrf::{self, SsrfPolicy as CoreSsrfPolicy};

pub use aleph_browser_provider_ipc::config::SsrfConfig;

/// Reasons a URL can be rejected by SSRF policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyViolation {
    /// The host resolves to a private/loopback network address.
    PrivateNetwork(String),
    /// The domain matches a blocked pattern.
    BlockedDomain(String),
    /// The domain is not in the allowed whitelist.
    NotInAllowlist(String),
    /// The URL could not be parsed.
    InvalidUrl(String),
    /// The URL embeds a credential (potential secret exfiltration). Carries the
    /// matched secret-rule name (e.g. "`api_key`").
    SecretInUrl(String),
}

impl fmt::Display for PolicyViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PrivateNetwork(host) => {
                write!(f, "blocked: host '{host}' resolves to a private network")
            }
            Self::BlockedDomain(domain) => {
                write!(f, "blocked: domain '{domain}' matches a block pattern")
            }
            Self::NotInAllowlist(domain) => {
                write!(f, "blocked: domain '{domain}' is not in the allowlist")
            }
            Self::InvalidUrl(reason) => {
                write!(f, "invalid URL: {reason}")
            }
            Self::SecretInUrl(rule) => {
                write!(
                    f,
                    "blocked: URL embeds a secret ({rule}) — refusing to exfiltrate a credential via navigation"
                )
            }
        }
    }
}

impl std::error::Error for PolicyViolation {}

impl From<ssrf::SsrfError> for PolicyViolation {
    fn from(err: ssrf::SsrfError) -> Self {
        match &err {
            ssrf::SsrfError::InvalidUrl(_) | ssrf::SsrfError::NoHost => {
                Self::InvalidUrl(err.to_string())
            }
            ssrf::SsrfError::BlockedAddress(addr) => {
                // Distinguish private-network blocks from domain blocks.
                // The core engine prefixes blocklist hits with "host in blocklist: ".
                if let Some(domain) = addr.strip_prefix("host in blocklist: ") {
                    Self::BlockedDomain(domain.to_string())
                } else {
                    Self::PrivateNetwork(addr.clone())
                }
            }
            ssrf::SsrfError::DnsResolutionFailed { host, .. } => {
                Self::InvalidUrl(format!("DNS resolution failed for host: {host}"))
            }
            ssrf::SsrfError::TooManyRedirects(_) | ssrf::SsrfError::FetchFailed(_) => {
                Self::InvalidUrl(err.to_string())
            }
        }
    }
}

/// SSRF protection guard for browser navigation.
/// Delegates to the core SSRF engine for IP/hostname validation.
#[derive(Debug, Clone, Default)]
pub struct BrowserSsrfGuard {
    config: SsrfConfig,
    preview_port: Option<u16>,
}

impl BrowserSsrfGuard {
    #[must_use]
    pub const fn new(config: SsrfConfig) -> Self {
        Self {
            config,
            preview_port: None,
        }
    }

    pub(crate) fn for_preview(&self, port: u16) -> Self {
        Self {
            config: self.config.clone(),
            preview_port: Some(port),
        }
    }

    pub(crate) fn is_preview(&self) -> bool {
        self.preview_port.is_some()
    }

    /// Whether this policy lets a browser reach private / loopback ranges.
    ///
    /// The engine launch needs the same bit `Self::build_core_policy` reads
    /// (`allow_private_network: !self.config.block_private`), so it is derived
    /// here rather than re-read at the launch site: two readers of one field
    /// are how `--allow-private-network` ends up disagreeing with the guard
    /// that vets the navigation (判据 §9 — one verb, several faces, one
    /// derivation). `build_core_policy`'s other branch answers the same
    /// question by turning the policy OFF entirely, which is reachable only
    /// when `block_private` is already false — so the two faces agree there
    /// too, and `the_launch_bit_and_the_navigation_guard_answer_alike` pins
    /// that rather than leaving it to this sentence.
    #[must_use]
    pub const fn allows_private_network(&self) -> bool {
        !self.config.block_private
    }

    /// Build the core SSRF policy from browser config.
    /// When `block_private` is false and no allow/blocklists are configured,
    /// the policy is disabled entirely so that loopback, localhost, and
    /// private ranges are all reachable (useful for local development and
    /// self-hosted deployments).
    fn build_core_policy(&self) -> CoreSsrfPolicy {
        if !self.config.block_private
            && self.config.blocked_domains.is_empty()
            && self.config.allowed_domains.is_empty()
        {
            CoreSsrfPolicy::disabled()
        } else {
            CoreSsrfPolicy {
                enabled: true,
                allow_private_network: !self.config.block_private,
                allowed_hosts: self.config.allowed_domains.clone(),
                blocked_hosts: self.config.blocked_domains.clone(),
                ..CoreSsrfPolicy::default()
            }
        }
    }

    /// Validate a URL against the SSRF policy.
    pub async fn check_url(&self, url_str: &str) -> Result<(), PolicyViolation> {
        self.checked_url(url_str).await.map(|_| ())
    }

    pub(crate) async fn checked_url(
        &self,
        url_str: &str,
    ) -> Result<(url::Url, Option<std::net::SocketAddr>), PolicyViolation> {
        // Browser navigation is web-only: reject any non-HTTP(S) scheme up-front.
        // The sync SSRF engine validates the *host* but not the scheme, so a
        // host-bearing alternate scheme (e.g. `gopher://internal:6379/…`,
        // `ftp://host/…`) would otherwise pass the host checks — a classic
        // SSRF-via-alternate-scheme vector. Schemeless / hostless URLs
        // (`about:blank`, `data:`, `file:///…`) still fall through to the
        // engine's no-host rejection below.
        if let Ok(parsed) = url::Url::parse(url_str) {
            let scheme = parsed.scheme();
            if scheme != "http" && scheme != "https" {
                return Err(PolicyViolation::InvalidUrl(format!(
                    "unsupported scheme '{scheme}': browser navigation allows only http/https"
                )));
            }
        }

        let core_policy = self.build_core_policy();

        // Delegate to core engine (async validation) — resolves hostnames and
        // validates every returned IP against the blocklist, so a hostname
        // that currently maps to loopback / private / link-local / metadata
        // is rejected before being handed to Playwright/Chrome.
        let (url, pinned) = if let Some(port) = self.preview_port {
            // A target-local exception for the literal approved origin only. Keep
            // explicit domain restrictions and navigation secret checks intact.
            let url =
                url::Url::parse(url_str).map_err(|e| PolicyViolation::InvalidUrl(e.to_string()))?;
            if port == 0
                || url.scheme() != "http"
                || url.host_str() != Some("127.0.0.1")
                || url.port_or_known_default() != Some(port)
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err(PolicyViolation::InvalidUrl(
                    "outside managed preview origin".into(),
                ));
            }
            match ssrf::validate_url_with_pinned(url_str, &core_policy).await {
                Err(ssrf::SsrfError::BlockedAddress(ip)) if ip == "127.0.0.1" => (url, None),
                result => result.map_err(PolicyViolation::from)?,
            }
        } else {
            ssrf::validate_url_with_pinned(url_str, &core_policy)
                .await
                .map_err(PolicyViolation::from)?
        };

        // Additional browser-specific: allowlist-only mode
        // (when allowed_domains is non-empty, ONLY those domains are permitted)
        if !self.config.allowed_domains.is_empty() {
            if let Some(host) = url.host_str() {
                // The core engine's allowlist BYPASSES blocks, but browser needs allowlist-ONLY mode.
                // Check if host matches any allowed domain pattern.
                let host_lower = host.to_ascii_lowercase();
                let matched = self.config.allowed_domains.iter().any(|pat| {
                    let pat_lower = pat.to_ascii_lowercase();
                    if let Some(base) = pat_lower.strip_prefix("*.") {
                        host_lower == base || host_lower.ends_with(&format!(".{base}"))
                    } else {
                        host_lower == pat_lower
                    }
                });
                if !matched {
                    return Err(PolicyViolation::NotInAllowlist(host.to_string()));
                }
            }
        }

        Ok((url, pinned))
    }

    // Deliberately no DNS pin here (removed 2026-08-12).
    //
    // A `--host-resolver-rules=MAP <host> <ip>` flag used to be built here and
    // staged for the next Chrome launch. It never protected anything and is not
    // fixable, so it is gone rather than repaired:
    //
    // 1. **Unreachable on the path that matters.** The flag can only be passed
    //    at process start, and `ChromeMcpDriver::ensure_chrome_running` refuses
    //    (returns `Err`) whenever Chrome is already running — which is the
    //    entire point of existing-session mode. Attaching to the user's Chrome
    //    therefore could never be pinned, and restarting it to pin it would be
    //    hostile (R5).
    // 2. **Process-wide and single-host even when it did fire.** The flag lives
    //    for Chrome's whole lifetime, so it could pin at most the first
    //    navigated hostname of the session; every later host was unpinned.
    // 3. It was also malformed: the value embedded literal double quotes and
    //    was handed to `Command::arg` with no shell, so Chrome ignored it.
    //
    // What actually guards DNS on this path: `check_url` resolves and validates
    // every returned IP before the navigation is issued, and `post_nav`
    // re-checks the *landed* URL afterwards and quarantines the tab. The
    // residual window (Chrome re-resolving between those two points) is a real
    // limitation and is now stated instead of being papered over by a control
    // that never fired.

    /// Validate a URL for an **agent-initiated navigation target**: the full
    /// SSRF policy ([`Self::check_url`]) plus, when `block_secrets_in_url` is
    /// set, a scan for embedded credentials. Use this for `goto`/`open`; the
    /// post-navigation active-URL re-check stays on [`Self::check_url`] so a
    /// landed page whose URL legitimately carries a token is still readable.
    pub async fn check_navigation(&self, url_str: &str) -> Result<(), PolicyViolation> {
        self.check_url(url_str).await?;
        if self.config.block_secrets_in_url {
            if let Some(rule) = super::secret_guard::scan_url_for_secrets(url_str) {
                return Err(PolicyViolation::SecretInUrl(rule));
            }
        }
        Ok(())
    }

    /// Scan `text` about to be typed into a page form (type/fill/select/dialog
    /// prompt) for an embedded credential, when `block_secrets_in_input` is
    /// set. Third leg of the secret-egress boundary, symmetric to
    /// [`Self::check_navigation`]'s URL scan: a `Critical`-severity secret in
    /// the model's context must not be typed into a web form on an otherwise
    /// policy-allowed host. Returns the matched rule name on the first hit, or
    /// `None` when the flag is off or the input is clean.
    #[must_use]
    pub fn check_input(&self, text: &str) -> Option<String> {
        if self.config.block_secrets_in_input {
            super::secret_guard::scan_text_for_secrets(text)
        } else {
            None
        }
    }

    /// Redact embedded credentials from page-derived `text` before it is handed
    /// back to the LLM, when `redact_secrets_in_content` is set. This is the OUT
    /// half of the secret-egress boundary (page content → model); the navigation
    /// guards above are the IN half (model context → navigation URL). Returns
    /// the input unchanged (zero-copy) when redaction is disabled or no secret
    /// is present.
    #[must_use]
    pub fn redact_content<'a>(&self, text: &'a str) -> Cow<'a, str> {
        if self.config.redact_secrets_in_content {
            super::secret_guard::redact_secrets(text)
        } else {
            Cow::Borrowed(text)
        }
    }
}

#[cfg(test)]
mod tests {
    /// The bit handed to an engine's argv and the bit the navigation guard
    /// vets URLs with must be one answer, on EVERY branch of
    /// `build_core_policy` — including the one that answers by disabling the
    /// policy outright rather than by setting the field.
    ///
    /// A launch flag that says "private ranges are fine" while the guard still
    /// refuses them is not a contradiction anything reports: the browser
    /// simply gets a permission it can never use, and the operator reads the
    /// refusal as an Aleph bug (判据 §9).
    #[test]
    fn the_launch_bit_and_the_navigation_guard_answer_alike() {
        use super::{BrowserSsrfGuard, SsrfConfig};

        // Both branches of `build_core_policy`, in both directions of the bit.
        let cases = [
            (true, vec![], vec![]),
            (false, vec![], vec![]),
            (true, vec!["evil.test".to_string()], vec![]),
            (false, vec![], vec!["ok.test".to_string()]),
        ];
        for (block_private, blocked_domains, allowed_domains) in cases {
            let guard = BrowserSsrfGuard::new(SsrfConfig {
                block_private,
                blocked_domains,
                allowed_domains,
                ..SsrfConfig::default()
            });
            let core = guard.build_core_policy();
            // A disabled policy permits everything, so its answer to "may a
            // browser reach a private range" is yes regardless of the field.
            let core_allows = !core.enabled || core.allow_private_network;
            assert_eq!(
                guard.allows_private_network(),
                core_allows,
                "the launch flag and the navigation guard disagree for \
                 block_private={block_private}"
            );
        }
    }

    use super::*;

    #[tokio::test]
    async fn worktree_preview_ownership_only_grants_one_http_origin() {
        let ordinary = BrowserSsrfGuard::default();
        let preview = ordinary.for_preview(4100);
        let url = "http://127.0.0.1:4100/app";
        assert!(preview.check_navigation(url).await.is_ok());
        assert!(ordinary.check_navigation(url).await.is_err());
        assert!(!preview.allows_private_network());
        for other in [
            "http://127.0.0.1:4101/",
            "https://127.0.0.1:4100/",
            "http://localhost:4100/",
            "http://127.0.0.2:4100/",
            "http://user@127.0.0.1:4100/",
        ] {
            assert!(preview.check_url(other).await.is_err(), "{other}");
        }
        let mut policy = SsrfConfig::default();
        policy.blocked_domains.push("127.0.0.1".into());
        assert!(matches!(
            BrowserSsrfGuard::new(policy)
                .for_preview(4100)
                .check_navigation(url)
                .await,
            Err(PolicyViolation::BlockedDomain(_))
        ));
        let mut policy = SsrfConfig::default();
        policy.allowed_domains.push("example.com".into());
        assert!(matches!(
            BrowserSsrfGuard::new(policy)
                .for_preview(4100)
                .check_navigation(url)
                .await,
            Err(PolicyViolation::NotInAllowlist(_))
        ));
    }

    #[tokio::test]
    async fn test_blocks_localhost() {
        let policy = BrowserSsrfGuard::default();

        assert!(matches!(
            policy.check_url("http://localhost/path").await,
            Err(PolicyViolation::PrivateNetwork(_))
        ));
        assert!(matches!(
            policy.check_url("http://127.0.0.1:8080/api").await,
            Err(PolicyViolation::PrivateNetwork(_))
        ));
        assert!(matches!(
            policy.check_url("http://[::1]/").await,
            Err(PolicyViolation::PrivateNetwork(_))
        ));
    }

    #[tokio::test]
    async fn test_blocks_private_networks() {
        let policy = BrowserSsrfGuard::default();

        // 10.x.x.x
        assert!(matches!(
            policy.check_url("http://10.0.0.1/").await,
            Err(PolicyViolation::PrivateNetwork(_))
        ));
        // 172.16.x.x
        assert!(matches!(
            policy.check_url("http://172.16.0.1/").await,
            Err(PolicyViolation::PrivateNetwork(_))
        ));
        // 172.31.x.x (upper bound)
        assert!(matches!(
            policy.check_url("http://172.31.255.255/").await,
            Err(PolicyViolation::PrivateNetwork(_))
        ));
        // 192.168.x.x
        assert!(matches!(
            policy.check_url("http://192.168.1.1/").await,
            Err(PolicyViolation::PrivateNetwork(_))
        ));
    }

    #[tokio::test]
    async fn test_allows_public_urls() {
        let _lock = serial_test_lock();
        let _scope = install_resolved("example.com", "8.8.8.8".parse().unwrap());
        let policy = BrowserSsrfGuard::default();

        assert!(policy.check_url("https://example.com/page").await.is_ok());
        assert!(policy.check_url("https://8.8.8.8/dns").await.is_ok());
        assert!(policy.check_url("https://172.32.0.1/").await.is_ok()); // 172.32 is NOT private
    }

    #[tokio::test]
    async fn test_blocked_domain_patterns() {
        let _lock = serial_test_lock();
        let _scope = install_resolved("safe.com", "8.8.8.8".parse().unwrap());
        let policy = BrowserSsrfGuard::new(SsrfConfig {
            block_private: false,
            blocked_domains: vec!["*.malware.com".to_string(), "evil.org".to_string()],
            allowed_domains: vec![],
            block_secrets_in_url: false,
            block_secrets_in_input: false,
            redact_secrets_in_content: false,
        });

        // Subdomain match
        assert!(
            policy
                .check_url("https://payload.malware.com/x")
                .await
                .is_err(),
            "subdomain of blocked wildcard should be blocked"
        );
        // Bare domain match for wildcard
        assert!(
            policy.check_url("https://malware.com/x").await.is_err(),
            "bare domain of blocked wildcard should be blocked"
        );
        // Exact match
        assert!(
            policy.check_url("https://evil.org/").await.is_err(),
            "exact blocked domain should be blocked"
        );
        // Non-matching domain is fine
        assert!(policy.check_url("https://safe.com/").await.is_ok());
    }

    #[tokio::test]
    async fn test_allowed_domains_whitelist() {
        let _lock = serial_test_lock();
        // Every host this test navigates to needs a resolver override, not just
        // the rejected one: `check_url` resolves before the allowlist gate, so a
        // host left to real DNS turns "is it allowed?" into "does it exist on
        // the internet right now?". `app.trusted.com` / `api.example.org` do not
        // resolve on a CI runner, which failed the two allow assertions below
        // while passing anywhere with a wildcard-answering resolver.
        let _scope = install_resolved_multi(
            [
                ("app.trusted.com", "8.8.8.8"),
                ("api.example.org", "8.8.8.8"),
                ("random.com", "8.8.8.8"),
            ]
            .into_iter()
            .map(|(host, ip)| (host.to_string(), vec![ip.parse().unwrap()]))
            .collect(),
        );
        let policy = BrowserSsrfGuard::new(SsrfConfig {
            block_private: false,
            blocked_domains: vec![],
            allowed_domains: vec!["*.trusted.com".to_string(), "api.example.org".to_string()],
            block_secrets_in_url: false,
            block_secrets_in_input: false,
            redact_secrets_in_content: false,
        });

        // Allowed
        assert!(policy.check_url("https://app.trusted.com/").await.is_ok());
        assert!(policy.check_url("https://api.example.org/v1").await.is_ok());

        // Not in allowlist (after DNS passes, the browser-level allowlist-only
        // gate kicks in for any host not matching `allowed_domains`).
        assert!(matches!(
            policy.check_url("https://random.com/").await,
            Err(PolicyViolation::NotInAllowlist(_))
        ));
    }

    #[tokio::test]
    async fn test_disabled_ssrf_allows_everything() {
        let _lock = serial_test_lock();
        let _scope = install_resolved("example.com", "8.8.8.8".parse().unwrap());
        let policy = BrowserSsrfGuard::new(SsrfConfig {
            block_private: false,
            blocked_domains: vec![],
            allowed_domains: vec![],
            block_secrets_in_url: false,
            block_secrets_in_input: false,
            redact_secrets_in_content: false,
        });

        assert!(policy.check_url("http://localhost/").await.is_ok());
        assert!(policy.check_url("http://10.0.0.1/").await.is_ok());
        assert!(policy.check_url("http://192.168.1.1/").await.is_ok());
        assert!(policy.check_url("https://example.com/").await.is_ok());
    }

    #[tokio::test]
    async fn test_invalid_url() {
        let policy = BrowserSsrfGuard::default();

        assert!(matches!(
            policy.check_url("not-a-url").await,
            Err(PolicyViolation::InvalidUrl(_))
        ));
    }

    #[tokio::test]
    async fn test_rejects_non_http_schemes() {
        // Host-bearing alternate schemes must not slip past the host-only SSRF
        // checks (SSRF-via-alternate-scheme). Disable host blocking so the only
        // thing that can reject these is the scheme guard itself.
        let policy = BrowserSsrfGuard::new(SsrfConfig {
            block_private: false,
            blocked_domains: vec![],
            allowed_domains: vec![],
            block_secrets_in_url: false,
            block_secrets_in_input: false,
            redact_secrets_in_content: false,
        });
        for url in [
            "gopher://internal-host:6379/_data",
            "ftp://files.example.com/etc/passwd",
            "file:///etc/passwd",
            "data:text/html,<script>alert(1)</script>",
        ] {
            assert!(
                matches!(
                    policy.check_url(url).await,
                    Err(PolicyViolation::InvalidUrl(_))
                ),
                "scheme of {url} should be rejected"
            );
        }
        // http/https still pass when host policy is disabled.
        assert!(policy.check_url("http://example.com/").await.is_ok());
        assert!(policy.check_url("https://example.com/").await.is_ok());
    }

    #[test]
    fn test_policy_violation_display() {
        let v = PolicyViolation::PrivateNetwork("127.0.0.1".to_string());
        assert!(v.to_string().contains("private network"));

        let v = PolicyViolation::BlockedDomain("evil.com".to_string());
        assert!(v.to_string().contains("block pattern"));

        let v = PolicyViolation::NotInAllowlist("random.com".to_string());
        assert!(v.to_string().contains("allowlist"));

        let v = PolicyViolation::InvalidUrl("missing scheme".to_string());
        assert!(v.to_string().contains("invalid URL"));

        let v = PolicyViolation::SecretInUrl("api_key".to_string());
        assert!(v.to_string().contains("secret"));
    }

    #[tokio::test]
    async fn check_navigation_blocks_secret_in_url() {
        let _lock = serial_test_lock();
        let _scope = install_resolved("public.example", "8.8.8.8".parse().unwrap());
        // Default guard has block_secrets_in_url = true.
        let policy = BrowserSsrfGuard::default();
        let url = "https://public.example/?leak=sk-ant-api03-0123456789abcdefghijklmnop";
        // SSRF alone allows the public host…
        assert!(policy.check_url(url).await.is_ok());
        // …but navigation rejects the embedded credential.
        assert!(matches!(
            policy.check_navigation(url).await,
            Err(PolicyViolation::SecretInUrl(_))
        ));
        // Clean public URL still navigates.
        assert!(policy
            .check_navigation("https://public.example/docs")
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn check_navigation_respects_disabled_secret_scan() {
        let policy = BrowserSsrfGuard::new(SsrfConfig {
            block_private: false,
            blocked_domains: vec![],
            allowed_domains: vec![],
            block_secrets_in_url: false,
            block_secrets_in_input: false,
            redact_secrets_in_content: false,
        });
        let url = "https://public.example/?leak=sk-ant-api03-0123456789abcdefghijklmnop";
        assert!(policy.check_navigation(url).await.is_ok());
    }

    #[test]
    fn check_input_scans_form_text_when_enabled() {
        // Default guard has block_secrets_in_input = true.
        let policy = BrowserSsrfGuard::default();
        let input = "token sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789";
        assert_eq!(policy.check_input(input).as_deref(), Some("api_key"));
        // Clean input passes.
        assert!(policy.check_input("alice@example.com").is_none());
        // Flag off → never blocks, even with a credential-shaped value.
        let policy = BrowserSsrfGuard::new(SsrfConfig {
            block_secrets_in_input: false,
            ..SsrfConfig::default()
        });
        assert!(policy.check_input(input).is_none());
    }

    #[test]
    fn redact_content_scrubs_secrets_by_default() {
        // Default guard has redact_secrets_in_content = true.
        let policy = BrowserSsrfGuard::default();
        let page = "API token: sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789 shown";
        let out = policy.redact_content(page);
        assert!(!out.contains("sk-ant-api03"));
        assert!(out.contains("[REDACTED:"));
        // Clean page content is returned untouched (zero-copy).
        let clean = "- button \"Submit\" [ref=e1]";
        assert!(matches!(policy.redact_content(clean), Cow::Borrowed(_)));
    }

    #[test]
    fn redact_content_noop_when_disabled() {
        let policy = BrowserSsrfGuard::new(SsrfConfig {
            block_private: true,
            blocked_domains: vec![],
            allowed_domains: vec![],
            block_secrets_in_url: true,
            block_secrets_in_input: true,
            redact_secrets_in_content: false,
        });
        let page = "API token: sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789 shown";
        let out = policy.redact_content(page);
        assert_eq!(out, page);
        assert!(matches!(out, Cow::Borrowed(_)));
    }

    // --- Hostname→IP DNS rejection (async check_url resolves DNS, blocking
    //     loopback / private / link-local / metadata hosts before Playwright) ---

    use std::sync::Mutex;
    static HOSTNAME_LOCK: Mutex<()> = Mutex::new(());

    fn serial_test_lock() -> std::sync::MutexGuard<'static, ()> {
        HOSTNAME_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn install_resolved_multi(
        map: std::collections::HashMap<String, Vec<std::net::IpAddr>>,
    ) -> crate::security::ssrf::dns::test_hook::ResolverScope {
        crate::security::ssrf::dns::test_hook::ResolverScope::install(map)
    }

    fn install_resolved(
        host: &str,
        ip: std::net::IpAddr,
    ) -> crate::security::ssrf::dns::test_hook::ResolverScope {
        let mut map = std::collections::HashMap::new();
        map.insert(host.to_string(), vec![ip]);
        crate::security::ssrf::dns::test_hook::ResolverScope::install(map)
    }

    // These tests rely on a global test-only resolver hook. They must run
    // serially so concurrent tests don't see each other's resolver state.
    #[tokio::test]
    async fn check_url_blocks_hostname_resolving_to_loopback() {
        let _lock = serial_test_lock();
        let _scope = install_resolved(
            "evil.example",
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        );
        let policy = BrowserSsrfGuard::default();
        let result = policy.check_url("http://evil.example/admin").await;
        assert!(
            matches!(result, Err(PolicyViolation::PrivateNetwork(_))),
            "hostname resolving to 127.0.0.1 must be blocked — got {result:?}"
        );
    }

    #[tokio::test]
    async fn check_url_blocks_hostname_resolving_to_private_10() {
        let _lock = serial_test_lock();
        let _scope = install_resolved("internal.corp", "10.0.0.5".parse().unwrap());
        let policy = BrowserSsrfGuard::default();
        let result = policy.check_url("http://internal.corp/api").await;
        assert!(
            matches!(result, Err(PolicyViolation::PrivateNetwork(_))),
            "RFC1918 10.0.0.0/8 resolution must be blocked — got {result:?}"
        );
    }

    #[tokio::test]
    async fn check_url_blocks_hostname_resolving_to_private_192() {
        let _lock = serial_test_lock();
        let _scope = install_resolved("router.lan", "192.168.0.1".parse().unwrap());
        let policy = BrowserSsrfGuard::default();
        let result = policy.check_url("http://router.lan/admin").await;
        assert!(
            matches!(result, Err(PolicyViolation::PrivateNetwork(_))),
            "RFC1918 192.168.0.0/16 resolution must be blocked — got {result:?}"
        );
    }

    #[tokio::test]
    async fn check_url_blocks_hostname_resolving_to_link_local() {
        let _lock = serial_test_lock();
        let _scope = install_resolved("apipa.host", "169.254.10.20".parse().unwrap());
        let policy = BrowserSsrfGuard::default();
        let result = policy.check_url("http://apipa.host/").await;
        assert!(
            matches!(result, Err(PolicyViolation::PrivateNetwork(_))),
            "link-local 169.254/16 resolution must be blocked — got {result:?}"
        );
    }

    #[tokio::test]
    async fn check_url_blocks_hostname_resolving_to_cloud_metadata() {
        let _lock = serial_test_lock();
        let _scope = install_resolved("aws.example", "169.254.169.254".parse().unwrap());
        let policy = BrowserSsrfGuard::default();
        let result = policy
            .check_url("http://aws.example/latest/meta-data/")
            .await;
        assert!(
            matches!(result, Err(PolicyViolation::PrivateNetwork(_))),
            "cloud-metadata (169.254.169.254) resolution must be blocked — got {result:?}"
        );
    }

    #[tokio::test]
    async fn check_url_blocks_ipv6_loopback_resolution() {
        let _lock = serial_test_lock();
        let _scope = install_resolved("v6.example", "::1".parse().unwrap());
        let policy = BrowserSsrfGuard::default();
        let result = policy.check_url("http://v6.example/").await;
        assert!(
            matches!(result, Err(PolicyViolation::PrivateNetwork(_))),
            "IPv6 loopback ::1 resolution must be blocked — got {result:?}"
        );
    }

    #[tokio::test]
    async fn check_url_blocks_when_any_returned_ip_is_loopback() {
        // A record set mixing a public IP with a loopback must be rejected
        // (TOCTOU floor: if ANY returned IP is blocked, reject entirely).
        let _lock = serial_test_lock();
        let mut map = std::collections::HashMap::new();
        map.insert(
            "mixed.example".to_string(),
            vec!["8.8.8.8".parse().unwrap(), "127.0.0.1".parse().unwrap()],
        );
        let _scope = install_resolved_multi(map);
        let policy = BrowserSsrfGuard::default();
        let result = policy.check_url("http://mixed.example/").await;
        assert!(
            matches!(result, Err(PolicyViolation::PrivateNetwork(_))),
            "mixed A records containing a loopback must be blocked — got {result:?}"
        );
    }

    #[tokio::test]
    async fn check_url_allows_hostname_resolving_to_public_ip() {
        let _lock = serial_test_lock();
        let _scope = install_resolved("good.example", "8.8.8.8".parse().unwrap());
        let policy = BrowserSsrfGuard::default();
        let result = policy.check_url("http://good.example/path").await;
        assert!(
            result.is_ok(),
            "hostname resolving to a public IP must pass — got {result:?}"
        );
    }

    #[tokio::test]
    async fn check_navigation_blocks_hostname_resolving_to_loopback() {
        let _lock = serial_test_lock();
        let _scope = install_resolved(
            "evil.example",
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        );
        let policy = BrowserSsrfGuard::default();
        let result = policy.check_navigation("https://evil.example/admin").await;
        assert!(
            matches!(result, Err(PolicyViolation::PrivateNetwork(_))),
            "navigation guard must inherit DNS resolution — got {result:?}"
        );
    }

    #[tokio::test]
    async fn check_url_dns_resolution_disabled_when_policy_off() {
        // When block_private=false and no allow/blocklists, the policy is
        // disabled entirely — DNS validation is skipped (loopback reachable).
        let _lock = serial_test_lock();
        let _scope = install_resolved(
            "evil.example",
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
        );
        let policy = BrowserSsrfGuard::new(SsrfConfig {
            block_private: false,
            blocked_domains: vec![],
            allowed_domains: vec![],
            block_secrets_in_url: false,
            block_secrets_in_input: false,
            redact_secrets_in_content: false,
        });
        let result = policy.check_url("http://evil.example/admin").await;
        assert!(
            result.is_ok(),
            "with all SSRF gating disabled, even loopback resolution must pass — got {result:?}"
        );
    }
}
