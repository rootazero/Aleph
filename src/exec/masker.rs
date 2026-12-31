use crate::exec::secret_patterns::{
    mask_incomplete_private_key, redact_pattern, secret_masker_patterns,
};
use regex::{NoExpand, Regex};
use std::borrow::Cow;
use std::sync::{Arc, LazyLock, RwLock};

static SECRET_PATTERNS: LazyLock<Vec<(regex::Regex, &'static str)>> = LazyLock::new(|| {
    secret_masker_patterns()
        .into_iter()
        .map(|p| (p.regex, p.replacement))
        .collect()
});

/// Upper bound on operator-installed redaction patterns. See
/// [`install_operator_patterns`] for the rationale; the cap is the only thing
/// standing between a misconfigured `[[security.mask_patterns]]` and a regex
/// DoS on every outbound JSON payload.
pub const MAX_OPERATOR_PATTERNS: usize = 64;

/// Operator-configured patterns from `[[security.mask_patterns]]`, compiled
/// once at boot by [`install_operator_patterns`].
///
/// **Process-global on purpose.** `SecretMasker::new()` has *seven* production
/// construction sites (background persistence, the guardian requester, the
/// redacting emitter, the unattended trace sink, `execute.rs`, the sandbox
/// approval card, the cron executor). Threading config to one of them would
/// have redacted one leg and left six spelling the secret out — which is the
/// failure this whole type exists to prevent, and which no test would have
/// caught because each leg is tested alone. Config reaches the *type*, so
/// every site inherits it whether or not its author knew this existed.
static OPERATOR_PATTERNS: LazyLock<RwLock<Arc<Vec<(Regex, String)>>>> =
    LazyLock::new(|| RwLock::new(Arc::new(Vec::new())));

fn operator_patterns() -> Arc<Vec<(Regex, String)>> {
    OPERATOR_PATTERNS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Compile and install the operator's `[[security.mask_patterns]]`, replacing
/// any previous set. Returns the number installed.
///
/// Invalid regexes are **reported, not swallowed**: a redaction pattern that
/// silently failed to compile is a secret printed in the clear with no symptom
/// anywhere. The valid ones still install, because dropping the whole list
/// over one typo is the worse failure.
///
/// **Capped at [`MAX_OPERATOR_PATTERNS`] entries.** A config typo or a future
/// "user-supplied redaction" tool that points at a multi-thousand-entry file
/// would otherwise make every `mask()` call run thousands of regex passes,
/// turning the redacting emitter's hot path into a regex DoS. Truncated
/// installs are logged at `warn!` so the operator can see "installed 64 of
/// 1000 patterns; remainder refused — see the docs".
pub fn install_operator_patterns<'a>(
    patterns: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> (usize, Vec<(String, regex::Error)>) {
    let mut compiled = Vec::new();
    let mut rejected = Vec::new();
    let mut truncated = 0usize;
    for (pattern, replacement) in patterns {
        if compiled.len() >= MAX_OPERATOR_PATTERNS {
            truncated += 1;
            continue;
        }
        match crate::security::safe_regex::bounded_builder(pattern).build() {
            Ok(re) => compiled.push((re, replacement.to_string())),
            Err(e) => rejected.push((pattern.to_string(), e)),
        }
    }
    let installed = compiled.len();
    if truncated > 0 {
        tracing::warn!(
            truncated,
            installed,
            cap = MAX_OPERATOR_PATTERNS,
            "install_operator_patterns: cap reached; remainder of [[security.mask_patterns]] refused"
        );
    }
    for (pattern, err) in &rejected {
        tracing::warn!(pattern = %pattern, error = %err, "install_operator_patterns: invalid regex");
    }
    *OPERATOR_PATTERNS.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(compiled);
    (installed, rejected)
}

/// `SecretMasker` for redacting sensitive information.
///
/// Carries no per-instance state: the vendor floor and the operator's patterns
/// are both process-wide, and they are read at `mask()` time rather than
/// snapshotted at construction so a masker built before boot finished seeding
/// still redacts. Kept as a struct rather than free functions because the two
/// redaction legs pass it around as a value.
#[derive(Debug, Clone, Default)]
pub struct SecretMasker;

impl SecretMasker {
    /// Create a new secret masker with default patterns.
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Mask text and return a borrowed `Cow` if no secrets matched, avoiding
    /// heap allocation on clean text.
    pub fn mask_cow<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let mut result = mask_incomplete_private_key(text);
        for (regex, replacement) in SECRET_PATTERNS.iter() {
            if let Cow::Owned(masked) = redact_pattern(regex, &result, replacement) {
                result = Cow::Owned(masked);
            }
        }
        for (regex, replacement) in operator_patterns().iter() {
            if let Cow::Owned(masked) = regex.replace_all(&result, NoExpand(replacement.as_str())) {
                result = Cow::Owned(masked);
            }
        }
        result
    }

    pub fn mask(&self, text: &str) -> String {
        self.mask_cow(text).into_owned()
    }
}

/// Mask every string leaf of a JSON value in place; `true` when anything
/// changed. Depth-first over arrays and objects.
///
/// Single source for both redaction legs of an unattended run — the trace sink
/// (`gateway::execution_engine::UnattendedRedactingSink`) and the event emitter
/// (`gateway::event_emitter::RedactingEmitter`). They must agree byte for byte:
/// the same tool result reaches a human down both, and one masked copy plus one
/// clear copy is not redaction.
pub fn mask_json_strings(masker: &SecretMasker, value: &mut serde_json::Value) -> bool {
    match value {
        serde_json::Value::String(s) => match masker.mask_cow(s) {
            Cow::Borrowed(_) => false,
            Cow::Owned(masked) => {
                *s = masked;
                true
            }
        },
        // Plain loops on purpose: `.any(..)` (clippy's suggestion for the
        // former fold) short-circuits on the first masked item and would
        // leave every later secret unmasked. Masking must visit ALL items.
        serde_json::Value::Array(items) => {
            let mut changed = false;
            for item in items.iter_mut() {
                changed |= mask_json_strings(masker, item);
            }
            changed
        }
        serde_json::Value::Object(map) => {
            let mut changed = false;
            for item in map.values_mut() {
                changed |= mask_json_strings(masker, item);
            }
            changed
        }
        _ => false,
    }
}

/// Mask every text leaf of a [`aleph_protocol::Presentation`] — the structured
/// UI side-channel a file-mutating tool attaches to its result.
///
/// `HunkLine.text` is **file content verbatim** — every added and deleted line
/// of whatever the tool wrote. A `file_write` / `file_edit` touching a `.env`,
/// a config carrying a token, or a key file puts that credential here in
/// plaintext, and on the live `tool_end` frame it is the *same string*
/// `result.output` gets masked for, on the *same frame*. Skipping this walk
/// masks a secret in one field and ships it in another — so this is not
/// cosmetic and must not be optimised away as redundant with the text fields
/// beside it.
///
/// # Two passes, because one of the patterns is multi-line
///
/// The per-line pass alone could not deliver on the "or a key file" this doc
/// names. Every pattern in `secret_patterns.rs` is single-line except
/// `-----BEGIN[A-Z ]*PRIVATE KEY-----[\s\S]*?-----END…`, which needs both
/// markers **inside one string**; a `.pem` is one base64 chunk per line, and
/// those body lines match nothing else (dot-free base64: the Discord pattern
/// needs two dots, `AKIA…` needs its prefix, and nothing here is
/// entropy-based). And the other half of the frame does not cover for it —
/// `file_write`'s `output` is only `"Wrote N bytes to <path>"`, so for a
/// `.pem` the content exists **only** here.
///
/// So after the per-line pass, the already-masked lines are joined and run
/// through the masker once more. A change on that second pass means a
/// multi-line pattern matched, and the answer is to **degrade**, not to write
/// the joined result back: the PEM replacement itself contains newlines, so
/// splitting a masked join would change the line count and make `old_start` /
/// `new_start` / `added` / `removed` lie. Dropping the hunks and setting
/// [`Unavailable::Redacted`](aleph_protocol::Unavailable::Redacted) keeps the
/// stats — which are still exact — and says plainly that the diff is withheld.
///
/// The join spans the whole `FileChange`, not each `Hunk` separately, and that
/// is deliberate in both directions: a key whose middle survived as unchanged
/// context is split across two hunks with its shown halves still leaking, and
/// a cross-hunk false positive costs one withheld diff — the fail-closed side.
///
/// `FileChange.path` is masked too, deliberately, for the reason the trace leg
/// already settled (see `unattended_redacting_sink`'s module doc): an
/// identifier-shaped field costs one regex pass that will not match, and that
/// is cheaper than a rule which needs a person to re-classify each new field
/// correctly. It is also not ours to promise that a path is never
/// credential-shaped — `[[security.mask_patterns]]` lets an operator install
/// arbitrary regexes, and an operator masking their own internal format has no
/// reason to expect one field on one frame to be exempt.
///
/// Every level destructures **without `..`** (here and in
/// `mask_file_change`) and the variant match has no wildcard, so a new
/// text-bearing field on `Presentation` / `FileChange` / `Hunk` / `HunkLine` —
/// and a second `Presentation` variant — is a compile error. That is the axis
/// a caller's arm-level exhaustiveness cannot reach: `presentation` itself
/// arrived as a new field on a **type nested inside** an existing
/// `StreamEvent` variant, so binding the variant's own five fields would not
/// have caught it.
///
/// Single source for the **three** surfaces that carry a presentation to a
/// human: the live `tool_end` frame (`gateway::event_emitter::
/// RedactingEmitter`), the replayed `tool_call_completed`
/// (`gateway::handlers::trace_replay::handle_by_runs`, which reads it out of
/// the deliberately-unmasked `session_events` log), and the raw tool value
/// `tools.invoke` returns (`gateway::handlers::tools_invoke::
/// mask_presentation_in_place` — that handler dispatches off the registry
/// directly, so `apply_layer_two` never hoists the key away from it). They
/// must agree byte for byte — the same diff reaches the same person down all
/// of them, and one masked copy plus one clear copy is not redaction.
///
/// The count above is the kind of prose that rots (判据 §1); what keeps it
/// honest is that a face is a **call site of this function**, so
/// `grep -rn "mask_presentation(" src/` is the census, not this sentence.
pub fn mask_presentation(masker: &SecretMasker, presentation: &mut aleph_protocol::Presentation) {
    match presentation {
        aleph_protocol::Presentation::FileChanges { changes } => {
            for change in changes.iter_mut() {
                mask_file_change(masker, change);
            }
        }
    }
}

/// One `FileChange`: mask every text leaf, then degrade if a multi-line
/// pattern survived. See [`mask_presentation`] for why both passes exist.
fn mask_file_change(masker: &SecretMasker, change: &mut aleph_protocol::FileChange) {
    let aleph_protocol::FileChange {
        path,
        kind,
        hunks,
        added: _,
        removed: _,
        versions,
        unavailable,
    } = change;

    if let Cow::Owned(masked) = masker.mask_cow(path) {
        *path = masked;
        *versions = None;
    }
    for aleph_protocol::Hunk {
        old_start: _,
        new_start: _,
        lines,
    } in hunks.iter_mut()
    {
        for aleph_protocol::HunkLine { tag: _, text } in lines.iter_mut() {
            if let Cow::Owned(masked) = masker.mask_cow(text) {
                *text = masked;
                *versions = None;
            }
        }
    }

    // A masked digest is no longer a usable revision. Drop the pair together.
    if let Some(aleph_protocol::file_change::FileChangeVersions { before, after }) = versions {
        let intact = |value: &str| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                && matches!(masker.mask_cow(value), Cow::Borrowed(_))
        };
        if *kind != aleph_protocol::FileChangeKind::Modified
            || hunks.is_empty()
            || unavailable.is_some()
            || !intact(before)
            || !intact(after)
        {
            *versions = None;
        }
    }
    if hunks.is_empty() {
        return;
    }
    // The lines here are ALREADY per-line-masked, so a change on this pass can
    // only come from a pattern that needs more than one line.
    let joined = hunks
        .iter()
        .flat_map(|h| h.lines.iter())
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if masker.mask(&joined) != joined {
        hunks.clear();
        *versions = None;
        *unavailable = Some(aleph_protocol::Unavailable::Redacted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mask_openai_key() {
        let masker = SecretMasker::new();
        let input = "API key is sk-abcdefghijklmnopqrstuvwxyz123456789012345678";
        let output = masker.mask(input);
        assert!(output.contains("sk-***REDACTED***"));
        assert!(!output.contains("abcdefgh"));
    }

    #[test]
    fn test_mask_anthropic_key() {
        let masker = SecretMasker::new();
        let input = "Key: sk-ant-api03-abcdefghijklmnopqrstuvwxyz";
        let output = masker.mask(input);
        assert!(output.contains("sk-ant-***REDACTED***"));
    }

    #[test]
    fn test_mask_openai_project_and_hyphenated_key_shapes() {
        let masker = SecretMasker::new();
        for (key, prefix) in [
            (
                "sk-proj-abcdefghijklmnopqrst_uvwx-123456",
                "sk-proj-***REDACTED***",
            ),
            (
                "sk-ant-api03-abcdefgh_ijkl-mnopqrstuv",
                "sk-ant-***REDACTED***",
            ),
            ("sk-abcde-fghij_klmnopqrstuvwxyz", "sk-***REDACTED***"),
        ] {
            let output = masker.mask(key);
            assert!(output.contains(prefix), "got: {output}");
            assert!(!output.contains(key), "key survived in: {output}");
        }
    }

    #[test]
    fn test_mask_aws_key() {
        let masker = SecretMasker::new();
        let input = "AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE";
        let output = masker.mask(input);
        assert!(output.contains("AKIA***REDACTED***"));
    }

    #[test]
    fn test_mask_github_token() {
        let masker = SecretMasker::new();
        let input = "GITHUB_TOKEN=ghp_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
        let output = masker.mask(input);
        assert!(output.contains("gh*_***REDACTED***"));
    }

    #[test]
    fn test_mask_shared_vendor_key_also_blocked_by_leak_detector() {
        let key = "sk_live_abcdefghijklmnopqrstuvwxyz1234";
        assert!(crate::secrets::leak_detector::LeakDetector::new()
            .scan_outbound(key)
            .is_blocked());
        let output = SecretMasker::new().mask(key);
        assert!(output.contains("***REDACTED***"), "got: {output}");
        assert!(!output.contains(key), "vendor key survived in: {output}");
    }

    #[test]
    fn test_mask_private_key() {
        let masker = SecretMasker::new();
        let input = r#"-----BEGIN RSA PRIVATE KEY-----
MIIEpAIBAAKCAQEA0Z3VS5JJcds3xfn/ygWyF8DHGP...
-----END RSA PRIVATE KEY-----"#;
        let output = masker.mask(input);
        assert!(output.contains("***REDACTED***"));
        assert!(!output.contains("MIIEpAIBAAKCAQEA"));
    }

    #[test]
    fn test_mask_pkcs8_private_key_without_algorithm_word() {
        // Regression: the standard PKCS#8 header has no algorithm word
        // (`-----BEGIN PRIVATE KEY-----`); it must still be fully redacted.
        let masker = SecretMasker::new();
        let input = r#"-----BEGIN PRIVATE KEY-----
MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQ...
-----END PRIVATE KEY-----"#;
        let output = masker.mask(input);
        assert!(output.contains("***REDACTED***"));
        assert!(
            !output.contains("MIIEvQIBADANBgkqhkiG"),
            "PKCS#8 key body must be redacted"
        );
    }

    #[test]
    fn test_mask_github_fine_grained_pat() {
        let masker = SecretMasker::new();
        let input = "GH_PAT=github_pat_11ABCDE0Y0abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";
        let output = masker.mask(input);
        assert!(output.contains("github_pat_***REDACTED***"));
        assert!(!output.contains("11ABCDE0Y0abcdefghij"));
    }

    #[test]
    fn test_mask_password_in_url() {
        let masker = SecretMasker::new();
        let input = "postgres://user:secretpassword123@localhost:5432/db";
        let output = masker.mask(input);
        assert!(output.contains("***REDACTED***"));
        assert!(!output.contains("secretpassword123"));
    }

    #[test]
    fn test_mask_generic_password() {
        let masker = SecretMasker::new();
        let input = "DATABASE_PASSWORD=mysupersecretpassword";
        let output = masker.mask(input);
        assert!(output.contains("***REDACTED***"));
        assert!(!output.contains("mysupersecret"));
    }

    #[test]
    fn generic_password_mask_consumes_escaped_quotes() {
        let input = r#"password="abcdefgh\"secret""#;
        let output = SecretMasker::new().mask(input);
        assert_eq!(output, r#"password="***REDACTED***""#);
        assert!(!output.contains("secret"), "value tail survived: {output}");
    }

    /// The operator's patterns must reach a masker that was constructed
    /// *without* ever being told about them — that is the whole point of
    /// hanging them off the type instead of a constructor argument, and it is
    /// what makes the other six construction sites correct for free.
    ///
    /// Serialised with the other operator-pattern test: the patterns are
    /// process-global, so two tests installing them at the same time would
    /// reset each other's set mid-assertion.
    #[test]
    #[serial_test::serial(exec_operator_patterns)]
    fn operator_patterns_reach_a_masker_nobody_configured() {
        let (installed, rejected) = install_operator_patterns([
            (r"CUSTOM_SECRET_\d+", "CUSTOM_***"),
            ("([unclosed", "never"),
        ]);
        assert_eq!(installed, 1, "the valid pattern still installs");
        assert_eq!(rejected.len(), 1, "the broken one is reported, not dropped");

        let masker = SecretMasker::new();
        let output = masker.mask("Value: CUSTOM_SECRET_12345");
        assert!(output.contains("CUSTOM_***"));
        assert!(!output.contains("12345"));

        // Leave the process as we found it — this static outlives the test.
        let _ = install_operator_patterns(std::iter::empty());
    }

    /// The operator's replacement is what the operator WROTE: the config
    /// documents the field as "what the match is replaced with", with no `$`
    /// semantics. A regex template reads `$` as a capture reference and an
    /// unknown one expands to the empty string — so `***$REDACTED***` used to
    /// reach the model as `***`, and the operator's own marker was gone.
    ///
    /// Serialised with the other operator-pattern test: the pattern set is
    /// process-global.
    #[test]
    #[serial_test::serial(exec_operator_patterns)]
    fn an_operator_replacement_is_emitted_verbatim() {
        let (installed, rejected) =
            install_operator_patterns([(r"OPERATOR_SECRET_\d+", "***$REDACTED***")]);
        assert_eq!(installed, 1, "the pattern installs: {rejected:?}");
        assert!(rejected.is_empty(), "the pattern is valid: {rejected:?}");

        let masker = SecretMasker::new();
        let output = masker.mask("Value: OPERATOR_SECRET_12345");
        assert!(
            output.contains("***$REDACTED***"),
            "the operator's `$` must survive: {output}"
        );
        assert!(!output.contains("12345"), "the secret must go: {output}");

        // Leave the process as we found it — this static outlives the test.
        let _ = install_operator_patterns(std::iter::empty());
    }

    #[test]
    fn test_no_false_positives() {
        let masker = SecretMasker::new();
        // Normal text should not be masked
        let input = "Hello world, this is a normal message";
        let output = masker.mask(input);
        assert_eq!(input, output);
    }

    // ========================================================================
    // The key-adjacent rules — quoted keys, structure, base64 values
    // ========================================================================

    /// A JSON document quotes its keys, so the key's closing quote sits
    /// BETWEEN the name and the colon. A rule that wanted the separator
    /// right after the name could never fire on the JSON leg — and the
    /// replacement rebuilt the payload instead of editing it, so a redacted
    /// document was no longer a document.
    #[test]
    fn a_json_document_is_redacted_and_still_parses() {
        let masker = SecretMasker::new();
        let input = concat!(
            r#"{"password":"hunter2secret","#,
            r#""api_key":"abcdefghijklmnopqrstuvwx","#,
            r#""token":"0123456789abcdefghijkl","#,
            r#""aws_secret_access_key":"AAAABBBBCCCCDDDDEEEEFFFFGGGGHHHHIIIIJJJK"}"#,
        );
        let output = masker.mask(input);

        for secret in [
            "hunter2secret",
            "abcdefghijklmnopqrstuvwx",
            "0123456789abcdefghijkl",
            "AAAABBBBCCCCDDDDEEEEFFFFGGGGHHHHIIIIJJJK",
        ] {
            assert!(
                !output.contains(secret),
                "the credential is still in the document: {output}"
            );
        }

        let parsed: serde_json::Value =
            serde_json::from_str(&output).expect("the redacted document must still parse");
        let serde_json::Value::Object(map) = parsed else {
            panic!("the document must stay an object: {parsed:?}");
        };
        assert_eq!(
            map.len(),
            4,
            "the keys are structure, not the secret: {output}"
        );
    }

    /// The unquoted form is what config files and `.env` files use, and it
    /// must keep its spacing and its quotes: only the value is the secret.
    #[test]
    fn the_unquoted_form_keeps_its_spacing_and_quotes() {
        let masker = SecretMasker::new();
        let output = masker.mask("db_password = \"p@ssw0rd123\"");
        assert_eq!(output, "db_password = \"***REDACTED***\"");
    }

    /// The other direction: the length floor is what keeps prose alive. A
    /// `token:` line that carries words instead of a credential is not a
    /// credential, and eating it would cost the model its own instructions.
    #[test]
    fn a_prose_value_is_not_eaten() {
        let masker = SecretMasker::new();
        let input = "token: please use the default token when calling the api";
        assert_eq!(masker.mask(input), input);
    }

    /// A URL with no userinfo has no credential to redact, so the rule must
    /// not eat the port, the path and the word behind them.
    #[test]
    fn a_url_without_a_credential_keeps_its_port_path_and_prose() {
        let masker = SecretMasker::new();
        let output = masker.mask("http://localhost:3000/x bob@x.com");
        assert!(
            output.contains("localhost:3000/x"),
            "the port and the path are not a credential: {output}"
        );
        assert!(
            output.contains("bob"),
            "a word behind the URL is not a credential: {output}"
        );
    }

    /// And when the password itself contains an `@`, the whole password must
    /// go: stopping at the first `@` left its tail in clear.
    #[test]
    fn a_url_password_containing_an_at_sign_is_fully_redacted() {
        let masker = SecretMasker::new();
        let output = masker.mask("https://user:p@ss@example.com/path");
        assert!(
            !output.contains("p@ss"),
            "the whole password must go: {output}"
        );
        assert!(
            output.contains("example.com/path"),
            "the host and the path are not the credential: {output}"
        );
    }

    /// A standard-base64 credential carries `+`, `/` and `=` padding, none of
    /// which the old value alphabet allowed.
    #[test]
    fn a_base64_token_is_redacted() {
        let masker = SecretMasker::new();
        let output = masker.mask("token=abc+def/ghijklmnopqrstu==");
        assert!(!output.contains("abc+def"), "the token must go: {output}");
        assert!(output.contains("token=***REDACTED***"), "{output}");
    }

    /// The header form carries a scheme word before the blob, and the value
    /// class used to stop at the space — leaving the whole credential in
    /// clear because the scheme word alone is shorter than the floor.
    #[test]
    fn a_base64_authorization_header_is_redacted() {
        let masker = SecretMasker::new();
        let output = masker.mask("Authorization: Basic dXNlcjpwYXNzd29yZA==");
        assert!(
            !output.contains("dXNlcjpwYXNzd29yZA"),
            "the credential must go: {output}"
        );
        assert!(output.contains("***REDACTED***"), "{output}");
    }

    /// A key whose END marker is not in the text is the reachable case, not
    /// the exotic one: an edit that touches only the first lines of a key
    /// file ships the header and the first body lines. A key body continues
    /// past the text, so the only safe reading is "from the BEGIN marker to
    /// the end of the text".
    #[test]
    fn complete_private_keys_preserve_surrounding_prose() {
        let input = "before\n-----BEGIN RSA PRIVATE KEY-----\nFIRSTBODY\n-----END RSA PRIVATE KEY-----\nbetween\n-----BEGIN EC PRIVATE KEY-----\nSECONDBODY\n-----END EC PRIVATE KEY-----\nafter";
        let output = SecretMasker::new().mask(input);
        assert_eq!(output, "before\n-----BEGIN PRIVATE KEY-----\n***REDACTED***\n-----END PRIVATE KEY-----\nbetween\n-----BEGIN PRIVATE KEY-----\n***REDACTED***\n-----END PRIVATE KEY-----\nafter");
    }

    #[test]
    fn complete_block_before_truncated_key_keeps_only_safe_prefix() {
        let input = "-----BEGIN RSA PRIVATE KEY-----\nFIRSTBODY\n-----END RSA PRIVATE KEY-----\nsafe prose\n-----BEGIN EC PRIVATE KEY-----\nTRUNCATEDBODY";
        let masker = SecretMasker::new();
        let output = masker.mask(input);
        assert_eq!(output, "-----BEGIN PRIVATE KEY-----\n***REDACTED***\n-----END PRIVATE KEY-----\nsafe prose\n-----BEGIN PRIVATE KEY----- ***REDACTED***");
        assert_eq!(masker.mask(&output), output);
    }

    #[test]
    fn a_private_key_without_its_end_marker_is_redacted() {
        let masker = SecretMasker::new();
        let input = "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAvGqZ0Ym3nQKBgQDR8Xk2LqTf9Nc1sVbWpQ7hJZmKdEyRtUiO";
        let output = masker.mask(input);
        assert!(
            !output.contains("MIIEowIBAAKCAQEA"),
            "the key body must go: {output}"
        );
        assert!(output.contains("***REDACTED***"), "{output}");
    }

    /// The other half of the same rule, and the one a truncated-key rule
    /// breaks when it is written wrong: the text AFTER a COMPLETE key must
    /// survive.
    ///
    /// The two rules run in order, so by the time the truncated-key rule
    /// runs, every complete block is already a redacted frame — and that
    /// frame carries a BEGIN marker of its own. A truncated-key rule that
    /// matches on the marker alone therefore re-matches that frame and eats
    /// the rest of the document. This is the check that keeps the two rules
    /// apart, so it is pinned here and not only implied by the frame test.
    #[test]
    fn a_complete_private_key_leaves_the_text_after_it_alone() {
        let masker = SecretMasker::new();
        let input = "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA0Z3VS5JJcds3xfn/ygWyF8DHGP...\n-----END RSA PRIVATE KEY-----\nkeep this prose";
        let output = masker.mask(input);
        assert!(
            !output.contains("MIIEpAIBAAKCAQEA"),
            "the key body must go: {output}"
        );
        assert!(
            output.contains("keep this prose"),
            "the text after a complete key must survive: {output}"
        );
    }

    // ========================================================================
    // `mask_presentation` — the per-line pass and the multi-line degrade
    // ========================================================================

    fn change_with(lines: &[&str]) -> aleph_protocol::FileChange {
        aleph_protocol::FileChange {
            path: "key.pem".into(),
            kind: aleph_protocol::FileChangeKind::Created,
            hunks: vec![aleph_protocol::Hunk {
                old_start: 1,
                new_start: 1,
                lines: lines
                    .iter()
                    .map(|t| aleph_protocol::HunkLine {
                        tag: aleph_protocol::LineTag::Add,
                        text: (*t).to_string(),
                    })
                    .collect(),
            }],
            added: lines.len() as u32,
            removed: 0,
            versions: None,
            unavailable: None,
        }
    }

    #[test]
    fn versions_survive_only_an_unchanged_presentation() {
        let masker = SecretMasker::new();
        let secret = "AKIAIOSFODNN7EXAMPLE";
        for (path, line, keep) in [
            ("clean", "clean", true),
            (secret, "clean", false),
            ("clean", secret, false),
            ("clean", "-----BEGIN PRIVATE KEY-----", false),
        ] {
            let mut change = change_with(&[line]);
            change.path = path.into();
            change.kind = aleph_protocol::FileChangeKind::Modified;
            change.versions = Some(aleph_protocol::file_change::FileChangeVersions {
                before: "a".repeat(64),
                after: "b".repeat(64),
            });
            mask_file_change(&masker, &mut change);
            assert_eq!(change.versions.is_some(), keep);
        }
    }

    #[test]
    fn untrusted_version_text_is_never_forwarded_as_a_revision() {
        use aleph_protocol::file_change::FileChangeVersions;

        let masker = SecretMasker::new();
        for invalid in ["AKIAIOSFODNN7EXAMPLE", "abc"] {
            let mut change = change_with(&["clean"]);
            change.kind = aleph_protocol::FileChangeKind::Modified;
            change.versions = Some(FileChangeVersions {
                before: "a".repeat(64),
                after: invalid.into(),
            });
            mask_file_change(&masker, &mut change);
            assert!(change.versions.is_none());
            assert_eq!(change.hunk_line_count(), 1);
        }
    }

    fn only_change(p: &aleph_protocol::Presentation) -> &aleph_protocol::FileChange {
        let aleph_protocol::Presentation::FileChanges { changes } = p;
        assert_eq!(changes.len(), 1);
        &changes[0]
    }

    /// The shape the per-line walk alone could never catch: a real `.pem` is
    /// one base64 chunk per line, so no single `HunkLine` holds both the BEGIN
    /// and END markers the one multi-line pattern requires, and the body lines
    /// match nothing else. Before the second pass this shipped whole.
    ///
    /// The assertion is on the DEGRADE, not on the text: writing the masked
    /// join back would change the line count (the PEM replacement contains
    /// newlines) and make the hunk offsets and `added`/`removed` lie.
    #[test]
    fn a_private_key_spanning_several_hunk_lines_degrades_the_change() {
        let masker = SecretMasker::new();
        let mut p = aleph_protocol::Presentation::FileChanges {
            changes: vec![change_with(&[
                "-----BEGIN RSA PRIVATE KEY-----",
                "MIIEowIBAAKCAQEAvGqZ0Ym3nQKBgQDR8Xk2LqTf9Nc1sVbWpQ7hJZmKdEyRtUiO",
                "pAsDfGhJkLzXcVbNm1234567890QwErTyUiOpAsDfGhJkLzXcVbNm0987654321",
                "-----END RSA PRIVATE KEY-----",
            ])],
        };

        mask_presentation(&masker, &mut p);

        let change = only_change(&p);
        assert!(
            change.hunks.is_empty(),
            "a diff whose lines cannot be masked without corrupting the line \
             count must be withheld, not shipped: {:?}",
            change.hunks
        );
        assert_eq!(
            change.unavailable,
            Some(aleph_protocol::Unavailable::Redacted)
        );
        assert_eq!(
            (change.added, change.removed),
            (4, 0),
            "the stats stay exact — they are the honest half of the answer"
        );
    }

    /// The reachable case, and the one the per-line walk alone cannot catch:
    /// an edit that touches only the FIRST lines of a key file ships the
    /// header and the first body lines — and a key body continues past the
    /// text, so there is no END marker to anchor on. The only safe reading is
    /// "from the BEGIN marker to the end of the text", and the change has to
    /// degrade rather than ship the header with the key body attached.
    #[test]
    fn a_hunk_with_only_the_key_header_is_withheld() {
        let masker = SecretMasker::new();
        let mut p = aleph_protocol::Presentation::FileChanges {
            changes: vec![change_with(&[
                "-----BEGIN RSA PRIVATE KEY-----",
                "MIIEowIBAAKCAQEAvGqZ0Ym3nQKBgQDR8Xk2LqTf9Nc1sVbWpQ7hJZmKdEyRtUiO",
            ])],
        };

        mask_presentation(&masker, &mut p);

        let change = only_change(&p);
        assert!(
            change.hunks.is_empty(),
            "a key body that continues past the diff must not ship: {:?}",
            change.hunks
        );
        assert_eq!(
            change.unavailable,
            Some(aleph_protocol::Unavailable::Redacted)
        );
    }

    /// The other direction, and the reason the first test is not enough on its
    /// own: an implementation that degraded EVERY change would pass that one.
    /// A single-line secret is fully handled by the per-line pass, so the
    /// second pass finds nothing and the user keeps their diff.
    #[test]
    fn a_single_line_secret_is_masked_in_place_and_keeps_its_diff() {
        let masker = SecretMasker::new();
        let mut p = aleph_protocol::Presentation::FileChanges {
            changes: vec![change_with(&[
                "AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE",
                "REGION=us-east-1",
            ])],
        };

        mask_presentation(&masker, &mut p);

        let change = only_change(&p);
        assert_eq!(change.unavailable, None, "nothing to degrade here");
        assert_eq!(change.hunks.len(), 1);
        let lines = &change.hunks[0].lines;
        assert!(
            lines[0].text.contains("REDACTED") && !lines[0].text.contains("AKIAIOSFODNN7EXAMPLE"),
            "the credential line is masked in place: {}",
            lines[0].text
        );
        assert_eq!(
            lines[1].text, "REGION=us-east-1",
            "an ordinary line is untouched"
        );
    }
}
