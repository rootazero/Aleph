//! Signed Windows releases may pin one GitHub OAuth App and a bundled gh.
//! The installation owner provisions the client secret in Credential Manager.
use super::{
    callback::{Authorization, CallbackResponse, LoginError},
    *,
};
use crate::{
    platform::ShellConsentIsolation,
    shell_auth::{
        identity::{
            release::{hash_reader, protected_binary},
            IdentityError, VerifiedLocalPeer,
        },
        native::{
            NativeAction, NativeAttempt, NativeLauncher, NativeProbe, NativeService, NativeWorker,
            ProtectedUse, GH_STATUS,
        },
        proof::github_login,
    },
};
use oauth2::{
    basic::BasicClient, AuthType, AuthorizationCode, ClientId, ClientSecret, PkceCodeVerifier,
    RedirectUrl, TokenResponse, TokenUrl,
};
use reqwest::blocking::Client;
use std::{
    io::Read,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_NOT_FOUND},
    Security::Credentials::*,
};
use zeroize::Zeroizing;

const UNAVAILABLE: IdentityError = IdentityError::PlatformUnavailable;
const SCOPES: &[&str] = &["read:org"];
type Secret = Zeroizing<Vec<u8>>;
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
fn read_slot(key: &str) -> Result<Option<Secret>, LoginError> {
    let mut raw = std::ptr::null_mut();
    // SAFETY: CredRead owns the returned allocation until CredFree; copy only the bounded blob.
    unsafe {
        if CredReadW(wide(key).as_ptr(), CRED_TYPE_GENERIC, 0, &mut raw) == 0 {
            return if GetLastError() == ERROR_NOT_FOUND {
                Ok(None)
            } else {
                Err(LoginError)
            };
        }
        let entry = &*raw;
        let result = if !entry.CredentialBlob.is_null()
            && (1..=2560).contains(&entry.CredentialBlobSize)
        {
            Ok(Some(Zeroizing::new(
                std::slice::from_raw_parts(entry.CredentialBlob, entry.CredentialBlobSize as usize)
                    .to_vec(),
            )))
        } else {
            Err(LoginError)
        };
        CredFree(raw.cast());
        result
    }
}
fn save_slot(account: &str, token: &[u8]) -> bool {
    let slot = format!("gh:github.com:{account}");
    if !(1..=2560).contains(&token.len()) || !matches!(read_slot(&slot), Ok(None)) {
        return false;
    }
    let mut target = wide(&slot);
    let mut user = wide(account);
    let entry = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        UserName: user.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        CredentialBlob: token.as_ptr().cast_mut(),
        CredentialBlobSize: token.len() as u32,
        ..Default::default()
    };
    // SAFETY: the native API borrows all three buffers only for this synchronous write.
    unsafe { CredWriteW(&entry, 0) != 0 }
}
fn browser(url: &str) -> bool {
    use ::windows::{
        core::{w, PCWSTR},
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    };
    let url = wide(url);
    // SAFETY: the URI is constructed by oauth2 and its terminated buffer lives through the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(url.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    result.0 as isize > 32
}
fn client(deadline: Instant) -> Result<Client, LoginError> {
    let timeout = deadline
        .checked_duration_since(Instant::now())
        .ok_or(LoginError)?
        .min(Duration::from_secs(12));
    Client::builder()
        .https_only(true)
        .no_proxy()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .user_agent("Aleph-GitHub-Login")
        .build()
        .map_err(|_| LoginError)
}
fn body(response: reqwest::blocking::Response) -> Result<Secret, LoginError> {
    if response.status() != 200 {
        return Err(LoginError);
    }
    let mut data = Zeroizing::new(Vec::new());
    response
        .take(65537)
        .read_to_end(&mut data)
        .map_err(|_| LoginError)?;
    if data.len() > 65536 {
        return Err(LoginError);
    }
    Ok(data)
}
fn exchange(
    id: &str,
    secret: &[u8],
    code: &str,
    verifier: &str,
    redirect: &str,
    deadline: Instant,
) -> Result<Secret, LoginError> {
    let http = client(deadline)?;
    let auth = BasicClient::new(ClientId::new(id.into()))
        .set_client_secret(ClientSecret::new(
            std::str::from_utf8(secret).map_err(|_| LoginError)?.into(),
        ))
        .set_auth_type(AuthType::RequestBody)
        .set_redirect_uri(RedirectUrl::new(redirect.into()).map_err(|_| LoginError)?)
        .set_token_uri(
            TokenUrl::new("https://github.com/login/oauth/access_token".into())
                .map_err(|_| LoginError)?,
        );
    let token = auth
        .exchange_code(AuthorizationCode::new(code.into()))
        .set_pkce_verifier(PkceCodeVerifier::new(verifier.into()))
        .request(
            &|request: oauth2::HttpRequest| -> Result<oauth2::HttpResponse, std::io::Error> {
                let result = (|| {
                    let response = http
                        .post("https://github.com/login/oauth/access_token")
                        .headers(request.headers().clone())
                        .body(request.into_body())
                        .send()
                        .map_err(|_| LoginError)?;
                    oauth2::http::Response::builder()
                        .status(200)
                        .header("content-type", "application/json")
                        .body(body(response)?.to_vec())
                        .map_err(|_| LoginError)
                })();
                result.map_err(|_| std::io::Error::other("OAuth exchange failed"))
            },
        )
        .map_err(|_| LoginError)?;
    if token.expires_in().is_some()
        || token.refresh_token().is_some()
        || token.token_type() != &oauth2::basic::BasicTokenType::Bearer
    {
        return Err(LoginError);
    }
    Ok(Zeroizing::new(
        token.access_token().secret().as_bytes().to_vec(),
    ))
}
fn account<'a>(
    token: &[u8],
    expected: &'a str,
    deadline: Instant,
) -> Result<GitHubGrantReadback<'a>, LoginError> {
    #[derive(serde::Deserialize)]
    struct User {
        login: String,
    }
    let response = client(deadline)?
        .get("https://api.github.com/user")
        .bearer_auth(std::str::from_utf8(token).map_err(|_| LoginError)?)
        .send()
        .map_err(|_| LoginError)?;
    if response.headers().get_all("x-oauth-scopes").iter().count() != 1
        || response
            .headers()
            .get("x-oauth-scopes")
            .and_then(|s| s.to_str().ok())
            != Some(SCOPES[0])
    {
        return Err(LoginError);
    }
    let user: User = serde_json::from_slice(&body(response)?).map_err(|_| LoginError)?;
    if !user.login.eq_ignore_ascii_case(expected) {
        return Err(LoginError);
    }
    Ok(GitHubGrantReadback {
        host: "github.com",
        login: expected,
        scopes: SCOPES,
        expires_at: None,
        observed_at: Instant::now(),
    })
}

// Only account selection is written. gh resolves the per-user keyring slot itself.
fn private_profile(account: &str) -> Option<(tempfile::TempDir, Vec<u8>)> {
    let dir = tempfile::tempdir().ok()?;
    let metadata=serde_json::to_vec(&serde_json::json!({"github.com":{"user":account,"users":{(account):{}},"git_protocol":"https"}})).ok()?;
    std::fs::write(dir.path().join("hosts.yml"), &metadata).ok()?;
    Some((dir, metadata))
}
#[derive(Clone)]
pub(in crate::shell_auth) struct Registration {
    pub(in crate::shell_auth) operation: NativeRequest,
    archive: [u8; 32],
    client: &'static str,
    account: &'static str,
    path: PathBuf,
    digest: [u8; 32],
    profile: [u8; 32],
}
impl Registration {
    pub(in crate::shell_auth) fn discover(archive: [u8; 32]) -> Option<Self> {
        // These public pins are embedded in the verified Core, never read from the runtime environment.
        let client = option_env!("ALEPH_GITHUB_CLIENT_ID")?;
        let account = option_env!("ALEPH_GITHUB_ACCOUNT")?;
        let expected = option_env!("ALEPH_GITHUB_GH_SHA256")?;
        if !github_login(account)
            || !(8..=64).contains(&client.len())
            || !client.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return None;
        }
        let path = std::env::current_exe().ok()?.with_file_name("gh.exe");
        let digest = hash_reader(protected_binary(&path).ok()?).ok()?;
        if digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            != expected
        {
            return None;
        }
        let profile =
            hash_reader(format!("github.com:{client}:{account}:read:org:wincred").as_bytes())
                .ok()?;
        let operation = NativeRequest::GitHubLogin {
            host: TargetLabel::new("github.com")?,
            account: TargetLabel::new(account)?,
            scopes: vec![TargetLabel::new(SCOPES[0])?],
            executable_digest: digest,
            profile_digest: profile,
        };
        let reg = Self {
            operation,
            archive,
            client,
            account,
            path,
            digest,
            profile,
        };
        reg.secret()?;
        reg.token().ok()?;
        Some(reg)
    }
    fn secret(&self) -> Option<Secret> {
        read_slot(&format!("Aleph:GitHub:OAuth:{}", self.client)).ok()?
    }
    fn token(&self) -> Result<Option<Secret>, LoginError> {
        read_slot(&format!("gh:github.com:{}", self.account))
    }
    fn run_gh(
        &self,
        args: &[&str],
        deadline: Instant,
        current: &impl Fn() -> bool,
    ) -> Option<Vec<u8>> {
        let handle = protected_binary(&self.path).ok()?;
        if hash_reader(&handle).ok()? != self.digest || !current() {
            return None;
        }
        let (dir, metadata) = private_profile(self.account)?;
        let path = dir.path().join("hosts.yml");
        let mut child = Command::new(&self.path)
            .args(args)
            .env_clear()
            .env("GH_CONFIG_DIR", dir.path())
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("GH_NO_EXTENSION_UPDATE_NOTIFIER", "1")
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let deadline = deadline.min(Instant::now() + Duration::from_secs(15));
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(None) if current() && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
        let mut status = Vec::new();
        child
            .stdout
            .take()?
            .take(16385)
            .read_to_end(&mut status)
            .ok()?;
        (status.len() <= 16384 && std::fs::read(path).ok()? == metadata).then_some(status)
    }
    fn readback<'a>(
        &self,
        operator: &'a OperatorSession,
        deadline: Instant,
        current: &impl Fn() -> bool,
        expected: Option<&[u8]>,
    ) -> Option<(Vec<u8>, GitHubReadback<'a>)> {
        let token = self.token().ok()??;
        if expected.is_some_and(|value| value != token.as_slice()) {
            return None;
        }
        let store_observed_at = Instant::now();
        let status = self.run_gh(GH_STATUS, deadline, current)?;
        let whoami = self.run_gh(
            &[
                "api",
                "--hostname",
                "github.com",
                "--method",
                "GET",
                "user",
                "--jq",
                ".login",
            ],
            deadline,
            current,
        )?;
        if !std::str::from_utf8(&whoami)
            .ok()?
            .trim_end_matches(['\r', '\n'])
            .eq_ignore_ascii_case(self.account)
        {
            return None;
        }
        if !current() {
            return None;
        }
        let service = account(&token, self.account, deadline).ok()?;
        if !current() || self.token().ok()?? != token {
            return None;
        }
        Some((
            status,
            GitHubReadback {
                operator,
                service,
                executable_digest: self.digest,
                protected_profile: Some(self.profile),
                store_observed_at,
                plaintext_fallback: false,
            },
        ))
    }
}
struct Action {
    registration: Registration,
    operator: OperatorSession,
    peer: Arc<VerifiedLocalPeer>,
    retired: CancellationToken,
}
impl NativeLauncher for Registration {
    fn connect(
        &self,
        service: NativeService,
        peer: Arc<VerifiedLocalPeer>,
        operator: &OperatorSession,
        _: &str,
        retired: CancellationToken,
    ) -> Result<Arc<dyn NativeAction>, IdentityError> {
        if service != NativeService::WindowsCredentialManager
            || peer.archive_fingerprint() != self.archive
            || peer.session() != operator.session()
            || self.secret().is_none()
        {
            return Err(UNAVAILABLE);
        }
        Ok(Arc::new(Action {
            registration: self.clone(),
            operator: operator.clone(),
            peer,
            retired,
        }))
    }
}
impl NativeAction for Action {
    fn resolve(&self) -> Result<NativeRequest, IdentityError> {
        self.peer.revalidate()?;
        if self.retired.is_cancelled() {
            return Err(UNAVAILABLE);
        }
        Ok(self.registration.operation.clone())
    }
    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        operation: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool {
        operator == &self.operator && self.resolve().as_ref() == Ok(operation) && release()
    }
    fn observe(&self, target: &NativeTarget) -> NativeProbe<'_> {
        let current = || self.resolve().as_ref() == Ok(&target.operation);
        if !current() {
            return NativeProbe::Unavailable;
        }
        match self.registration.token() {
            Ok(None) => NativeProbe::Absent,
            Err(_) => NativeProbe::Unavailable,
            Ok(Some(_)) => self
                .registration
                .readback(
                    &self.operator,
                    Instant::now() + Duration::from_secs(30),
                    &current,
                    None,
                )
                .and_then(|(status, evidence)| target.account_proof(&status, &evidence))
                .map_or(NativeProbe::Unavailable, NativeProbe::BrowserAccount),
        }
    }
    fn begin(
        &self,
        attempt: &NativeAttempt,
        isolation: ShellConsentIsolation,
    ) -> Result<NativeWorker, NativeStatus> {
        if attempt.operator != self.operator
            || self.resolve().as_ref() != Ok(&attempt.target.operation)
        {
            return Err(NativeStatus::Unavailable);
        }
        let service = BrowserService {
            registration: self.registration.clone(),
            peer: self.peer.clone(),
            _isolation: isolation,
        };
        Ok(NativeWorker::Protected(Box::new(move || {
            Ok(ProtectedUse::Browser(service))
        })))
    }
}
pub struct BrowserService {
    registration: Registration,
    peer: Arc<VerifiedLocalPeer>,
    _isolation: ShellConsentIsolation,
}
// Keep the one-use release and the private CLI report outside the public readback.
struct BrowserAttempt<'a, 'receipt> {
    flow: Authorization,
    login: ReleasedGitHubLogin,
    service: &'a BrowserService,
    attempt: &'a NativeAttempt,
    receipt: &'receipt mut Option<(PendingGitHubReadback, Vec<u8>)>,
}
impl<'a> BrowserAttempt<'a, '_> {
    fn finish(self, response: CallbackResponse) -> Result<GitHubReadback<'a>, LoginError> {
        let reg = &self.service.registration;
        let current = || self.attempt.current() && self.service.peer.revalidate().is_ok();
        if !current() {
            return Err(LoginError);
        }
        let secret = reg.secret().ok_or(LoginError)?;
        let deadline = self
            .attempt
            .deadline
            .min(self.login.operation.protection.deadline);
        let token = self.flow.exchange(response, |code, verifier, redirect| {
            exchange(reg.client, &secret, code, verifier, redirect, deadline)
        })?;
        drop(secret);
        if !current() {
            return Err(LoginError);
        }
        let grant = account(&token, reg.account, deadline)?;
        let saved = self
            .login
            .save(
                &grant,
                |effect| current() && effect(),
                |digest| digest == &reg.profile && save_slot(reg.account, &token),
            )
            .map_err(|_| LoginError)?;
        if !current() {
            return Err(LoginError);
        }
        let (status, readback) = reg
            .readback(&self.attempt.operator, deadline, &current, Some(&token))
            .ok_or(LoginError)?;
        *self.receipt = Some((saved, status));
        Ok(readback)
    }
}
impl BrowserService {
    pub(in crate::shell_auth) fn commit(
        self,
        released: ReleasedProtectedOperation,
        attempt: &NativeAttempt,
        refusal: tokio::sync::oneshot::Sender<()>,
    ) -> Option<NativeProof> {
        let reg = &self.registration;
        let current = || attempt.current() && self.peer.revalidate().is_ok();
        if !current()
            || released.target.operation != reg.operation
            || reg.token().ok()?.is_some()
            || reg.secret().is_none()
        {
            return None;
        }
        let mut flow = Authorization::new(
            reg.client,
            reg.account,
            attempt.deadline.min(released.protection.deadline),
        )
        .ok()?;
        let opened_at = Instant::now();
        if !released.under_live_authority(|effect| current() && effect(), || browser(flow.url())) {
            return None;
        }
        let response = match flow.wait(&current) {
            Ok(CallbackResponse::Denied) => {
                let _ = refusal.send(());
                return None;
            }
            Ok(grant) => grant,
            Err(_) => return None,
        };
        let mut receipt = None;
        let browser = BrowserAttempt {
            flow,
            login: ReleasedGitHubLogin {
                operation: released,
                opened_at,
            },
            service: &self,
            attempt,
            receipt: &mut receipt,
        };
        let evidence = browser.finish(response).ok()?;
        let (saved, status) = receipt?;
        saved.verify(&status, &evidence)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guided_private_profile_has_no_plaintext_and_is_removed() {
        let (dir, _) = private_profile("alice").unwrap();
        let path = dir.path().join("hosts.yml");
        let bytes = std::fs::read(&path).unwrap();
        let metadata: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let plaintext_created = metadata["github.com"].get("oauth_token").is_some()
            || metadata["github.com"]["users"]["alice"]
                .get("oauth_token")
                .is_some();
        assert!(!plaintext_created);
        assert_eq!(metadata["github.com"]["user"], "alice");
        drop(dir);
        assert!(!path.exists());
    }
    #[test]
    fn guided_no_registered_client_cannot_publish() {
        if option_env!("ALEPH_GITHUB_CLIENT_ID").is_none() {
            assert!(Registration::discover([1; 32]).is_none());
        }
    }
}
