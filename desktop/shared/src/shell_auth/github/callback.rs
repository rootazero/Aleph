//! The callback is never serialized, forwarded to Core, or accepted from a UI.
use oauth2::{
    basic::BasicClient, AuthUrl, ClientId, CsrfToken, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, Scope,
};
use std::{
    io::{ErrorKind, Read, Write},
    net::{SocketAddr, TcpListener},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

#[derive(Debug)]
pub(super) struct LoginError;
pub(super) enum CallbackResponse {
    Granted {
        code: Zeroizing<String>,
        state: String,
    },
    Denied,
}
pub(super) struct Loopback {
    listener: TcpListener,
    address: SocketAddr,
    state: CsrfToken,
    deadline: Instant,
    used: bool,
}
impl Loopback {
    pub(super) fn bind(deadline: Instant) -> Result<Self, LoginError> {
        let listener =
            TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).map_err(|_| LoginError)?;
        listener.set_nonblocking(true).map_err(|_| LoginError)?;
        let address = listener.local_addr().map_err(|_| LoginError)?;
        Ok(Self {
            listener,
            address,
            state: CsrfToken::new_random(),
            deadline,
            used: false,
        })
    }
    pub(super) fn state(&self) -> &str {
        self.state.secret()
    }
    pub(super) fn address(&self) -> SocketAddr {
        self.address
    }
    fn redirect(&self) -> String {
        format!("http://{}/oauth/callback", self.address())
    }
    pub(super) fn accept(&mut self, request: &str) -> Result<CallbackResponse, LoginError> {
        if self.used
            || Instant::now() >= self.deadline
            || request.len() > 8192
            || !request.is_ascii()
        {
            return Err(LoginError);
        }
        let mut lines = request
            .strip_suffix("\r\n\r\n")
            .ok_or(LoginError)?
            .split("\r\n");
        let query = lines
            .next()
            .and_then(|s| s.strip_prefix("GET /oauth/callback?"))
            .and_then(|s| s.strip_suffix(" HTTP/1.1"))
            .ok_or(LoginError)?;
        let mut host = false;
        for line in lines {
            let (name, value) = line.split_once(':').ok_or(LoginError)?;
            if name.is_empty()
                || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                || value.chars().any(char::is_control)
                || name.eq_ignore_ascii_case("transfer-encoding")
                || name.eq_ignore_ascii_case("content-length")
            {
                return Err(LoginError);
            }
            if name.eq_ignore_ascii_case("host") {
                if host || value.trim() != self.address.to_string() {
                    return Err(LoginError);
                }
                host = true;
            }
        }
        let (mut code, mut state) = (None, None);
        let mut denied = false;
        let mut description = false;
        let mut uri = false;
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').ok_or(LoginError)?;
            if matches!(key, "error_description" | "error_uri") {
                let seen = if key == "error_description" {
                    &mut description
                } else {
                    &mut uri
                };
                if std::mem::replace(seen, true)
                    || value.is_empty()
                    || !value.bytes().all(|b| b.is_ascii_graphic() && b != b'#')
                {
                    return Err(LoginError);
                }
                continue;
            }
            if value.is_empty()
                || value.len() > 512
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            {
                return Err(LoginError);
            }
            match key {
                "error" if !denied && value == "access_denied" => denied = true,
                "code" if code.is_none() => code = Some(value),
                "state" if state.is_none() => state = Some(value),
                _ => return Err(LoginError),
            }
        }
        if !host || state != Some(self.state()) {
            return Err(LoginError);
        }
        if denied && code.is_none() {
            self.used = true;
            return Ok(CallbackResponse::Denied);
        }
        if denied || description || uri {
            return Err(LoginError);
        }
        let code = Zeroizing::new(code.ok_or(LoginError)?.to_owned());
        self.used = true;
        Ok(CallbackResponse::Granted {
            code,
            state: self.state().to_owned(),
        })
    }
    fn receive(&mut self, current: &impl Fn() -> bool) -> Result<CallbackResponse, LoginError> {
        let deadline = self.deadline;
        let live = || Instant::now() < deadline && current();
        // Drain one already queued response on retirement. Only a validated
        // refusal may survive, and an incomplete request must never delay exit.
        while Instant::now() < deadline {
            let (mut stream, peer) = match self.listener.accept() {
                Ok(pair) => pair,
                Err(e) if e.kind() == ErrorKind::WouldBlock && live() => {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                _ => return Err(LoginError),
            };
            if !peer.ip().is_loopback() {
                return Err(LoginError);
            }
            stream.set_nonblocking(true).map_err(|_| LoginError)?;
            let mut bytes = Zeroizing::new([0u8; 8192]);
            let mut n = 0;
            while Instant::now() < deadline && n < bytes.len() {
                match stream.read(&mut bytes[n..]) {
                    Ok(0) => break,
                    Ok(count) => n += count,
                    Err(e) if e.kind() == ErrorKind::WouldBlock && live() => {
                        std::thread::sleep(Duration::from_millis(20));
                        continue;
                    }
                    _ => return Err(LoginError),
                }
                if bytes[..n].ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let result = self.accept(std::str::from_utf8(&bytes[..n]).map_err(|_| LoginError)?);
            if !live() && !matches!(result, Ok(CallbackResponse::Denied)) {
                return Err(LoginError);
            }
            let _=stream.write_all(b"HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'\r\nConnection: close\r\n\r\nReturn to Aleph.");
            return result;
        }
        Err(LoginError)
    }
}

pub(super) struct Authorization {
    callback: Loopback,
    verifier: PkceCodeVerifier,
    url: oauth2::url::Url,
}
impl Authorization {
    pub(super) fn new(client: &str, login: &str, deadline: Instant) -> Result<Self, LoginError> {
        let callback = Loopback::bind(deadline.min(Instant::now() + Duration::from_secs(180)))?;
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let auth = BasicClient::new(ClientId::new(client.to_owned()))
            .set_auth_uri(
                AuthUrl::new("https://github.com/login/oauth/authorize".into())
                    .map_err(|_| LoginError)?,
            )
            .set_redirect_uri(RedirectUrl::new(callback.redirect()).map_err(|_| LoginError)?);
        let (url, _) = auth
            .authorize_url(|| callback.state.clone())
            .set_pkce_challenge(challenge)
            .add_scope(Scope::new("read:org".into()))
            .add_extra_param("login", login)
            .url();
        Ok(Self {
            callback,
            verifier,
            url,
        })
    }
    pub(super) fn url(&self) -> &str {
        self.url.as_str()
    }
    pub(super) fn wait(
        &mut self,
        current: &impl Fn() -> bool,
    ) -> Result<CallbackResponse, LoginError> {
        self.callback.receive(current)
    }
    pub(super) fn exchange<T>(
        self,
        response: CallbackResponse,
        exchange: impl FnOnce(&str, &str, &str) -> Result<T, LoginError>,
    ) -> Result<T, LoginError> {
        let CallbackResponse::Granted { code, state } = response else {
            return Err(LoginError);
        };
        if !self.callback.used
            || self.callback.state() != state
            || Instant::now() >= self.callback.deadline
        {
            return Err(LoginError);
        }
        let redirect = self.callback.redirect();
        drop(self.callback);
        exchange(&code, self.verifier.secret(), &redirect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guided_only_queued_refusal_survives_disconnect() {
        for (query, denied) in [
            ("error=access_denied", true),
            ("code=synthetic", false),
            ("error=other", false),
        ] {
            let mut callback = Loopback::bind(Instant::now() + Duration::from_secs(3)).unwrap();
            let mut stream = std::net::TcpStream::connect(callback.address()).unwrap();
            write!(
                stream,
                "GET /oauth/callback?{query}&state={} HTTP/1.1\r\nHost: {}\r\n\r\n",
                callback.state(),
                callback.address()
            )
            .unwrap();
            let result = callback.receive(&|| false);
            assert_eq!(matches!(result, Ok(CallbackResponse::Denied)), denied);
            assert!(!matches!(result, Ok(CallbackResponse::Granted { .. })));
        }
    }

    #[test]
    fn guided_authenticated_access_denied_once() {
        let mut callback = Loopback::bind(Instant::now() + Duration::from_secs(5)).unwrap();
        let request = format!("GET /oauth/callback?error=access_denied&error_description=The+user%20denied&error_uri=https%3A%2F%2Fdocs.github.com&state={} HTTP/1.1\r\nHost: {}\r\n\r\n",callback.state(),callback.address());
        for bad in [
            request.replace("state=", "state=X"),
            request.replace("Host: ", "Host: X"),
            request.replace("error=", "code=X&error="),
            request.replace("error=", "error=access_denied&error="),
            request.replace("access_denied", "other"),
        ] {
            assert!(callback.accept(&bad).is_err());
        }
        assert!(matches!(
            callback.accept(&request),
            Ok(CallbackResponse::Denied)
        ));
        assert!(callback.accept(&request).is_err());
    }

    #[test]
    fn guided_real_loopback_closes_before_exchange() {
        let mut attempt = Authorization::new(
            "synthetic",
            "alice",
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap();
        let address = attempt.callback.address();
        let mut stream = std::net::TcpStream::connect(address).unwrap();
        write!(
            stream,
            "GET /oauth/callback?code=syntheticMarker&state={} HTTP/1.1\r\nHost: {address}\r\n\r\n",
            attempt.callback.state()
        )
        .unwrap();
        let response = attempt.wait(&|| true).unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        assert!(!text.contains("syntheticMarker"));
        assert!(!text.contains(attempt.callback.state()));
        let expected = attempt.callback.redirect();
        attempt
            .exchange(response, |code, verifier, redirect| {
                assert_eq!(code, "syntheticMarker");
                assert!((43..=128).contains(&verifier.len()));
                assert_eq!(redirect, expected);
                assert!(
                    std::net::TcpStream::connect_timeout(&address, Duration::from_millis(100))
                        .is_err()
                );
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn guided_exact_callback_and_cancel() {
        let mut attempt = Authorization::new(
            "synthetic",
            "alice",
            Instant::now() + Duration::from_secs(3),
        )
        .unwrap();
        assert!(attempt
            .url()
            .starts_with("https://github.com/login/oauth/authorize?"));
        assert!(attempt.url().contains("code_challenge_method=S256"));
        let address = attempt.callback.address();
        let request = format!(
            "GET /oauth/callback?state={}&code=syntheticMarker HTTP/1.1\r\nHost: {address}\r\n\r\n",
            attempt.callback.state()
        );
        for invalid in [
            request.replace("/oauth/", "/other/"),
            request.replace("state=", "state=wrong"),
            request.replace("&code=", "&code=X&code="),
            request.replace("Host: ", "Host: wrong"),
            request.replace("GET ", "POST "),
        ] {
            assert!(attempt.callback.accept(&invalid).is_err());
        }
        let err = attempt.wait(&|| false).err().unwrap();
        assert!(!format!("{err:?}").contains("syntheticMarker"));
        drop(attempt);
        assert!(
            std::net::TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_err()
        );
        let mut expired = Loopback::bind(Instant::now()).unwrap();
        let expired_request = format!(
            "GET /oauth/callback?code=syntheticMarker&state={} HTTP/1.1\r\nHost: {}\r\n\r\n",
            expired.state(),
            expired.address()
        );
        assert!(expired.accept(&expired_request).is_err());
    }
}
