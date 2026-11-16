//! One HTTPS agent for both services: the OS trust store, a timeout per call, and how answers map to
//! [`CallError`].

use std::fmt::Write as _;
use std::time::Duration;

use hotswap_core::secret::Secret;
use hotswap_core::service::CallError;
use hotswap_engine::ports::RenewedTokens;
use jiff::SignedDuration;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use ureq::Agent;
use ureq::http::Response;
use ureq::tls::{RootCerts, TlsConfig};

/// The time a profile or usage call gets.
pub(super) const API_TIMEOUT: Duration = Duration::from_secs(10);
/// The time a token renewal gets.
pub(super) const TOKEN_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub(super) struct Http(Agent);

impl Http {
    pub(super) fn new() -> Self {
        let tls = TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build();
        let agent = Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .build()
            .new_agent();
        Self(agent)
    }

    /// GETs `url` and reads the JSON answer.
    pub(super) fn get<T: DeserializeOwned>(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        timeout: Duration,
    ) -> Result<T, CallError> {
        let mut request = self.0.get(url).config().timeout_global(Some(timeout)).build();
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        answer(request.call())
    }

    /// POSTs a JSON `body` to `url` and reads the JSON answer.
    pub(super) fn post_json<T: DeserializeOwned>(
        &self,
        url: &str,
        body: &Secret<Vec<u8>>,
        timeout: Duration,
    ) -> Result<T, CallError> {
        self.post(url, &[], body.expose(), timeout)
    }

    /// POSTs a JSON `body` to `url` with `headers` and reads the JSON answer.
    pub(super) fn post<T: DeserializeOwned>(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        timeout: Duration,
    ) -> Result<T, CallError> {
        let mut request = self
            .0
            .post(url)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .header("content-type", "application/json");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        answer(request.send(body))
    }
}

/// A new random UUID (version 4), which names a request so the service can tell a repeat of it.
pub(super) fn request_id() -> Result<String, CallError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| CallError::Network(format!("no random bytes: {error}")))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = bytes.iter().fold(String::new(), |mut hex, byte| {
        // Writing to a `String` can't fail.
        let _ = write!(hex, "{byte:02x}");
        hex
    });
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// Runs a blocking call on tokio's blocking pool.
pub(super) async fn call<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, CallError> + Send + 'static,
) -> Result<T, CallError> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| Err(CallError::Network(format!("the call was cut short: {error}"))))
}

/// The `authorization` header's value for a token.
pub(super) fn bearer(token: &Secret<String>) -> Secret<String> {
    Secret::new(format!("Bearer {}", token.expose()))
}

/// Joins a base URL and a path, whether or not the base ends with a slash.
pub(super) fn url(base: &str, path: &str) -> String {
    format!("{}{path}", base.trim_end_matches('/'))
}

/// What both services' token endpoints answer.
#[derive(Deserialize)]
pub(super) struct TokenAnswer {
    access_token: Secret<String>,
    refresh_token: Option<Secret<String>>,
    expires_in: Option<i64>,
    id_token: Option<Secret<String>>,
}

impl TokenAnswer {
    /// The renewed tokens. An endpoint that issues no new refresh token leaves the old one working.
    pub(super) fn renewed(self, old_refresh_token: Secret<String>) -> RenewedTokens {
        RenewedTokens {
            access_token: self.access_token,
            refresh_token: self.refresh_token.unwrap_or(old_refresh_token),
            expires_in: self.expires_in.map(SignedDuration::from_secs),
            id_token: self.id_token,
        }
    }
}

fn answer<T: DeserializeOwned>(result: Result<Response<ureq::Body>, ureq::Error>) -> Result<T, CallError> {
    let mut response = result.map_err(call_error)?;
    let status = response.status().as_u16();
    match status {
        200..=299 => {}
        429 => {
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse::<i64>().ok())
                .map(SignedDuration::from_secs);
            return Err(CallError::RateLimited { retry_after });
        }
        _ => return Err(CallError::Status(status)),
    }
    let body = Secret::new(response.body_mut().read_to_vec().map_err(call_error)?);
    // serde's messages can quote the body, which holds tokens, so only the position is kept.
    serde_json::from_slice(body.expose()).map_err(|error| {
        CallError::BadAnswer(format!(
            "unexpected JSON at line {}, column {}",
            error.line(),
            error.column()
        ))
    })
}

fn call_error(error: ureq::Error) -> CallError {
    match error {
        ureq::Error::Timeout(_) => CallError::Timeout,
        ureq::Error::Io(error) if error.kind() == std::io::ErrorKind::TimedOut => CallError::Timeout,
        error => CallError::Network(error.to_string()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! A local server that answers one request with a canned response and reports what it received.

    use std::sync::mpsc;
    use std::thread;

    use tiny_http::{Header, Response, Server};

    /// One request as the server saw it.
    #[derive(Debug)]
    pub(crate) struct Seen {
        pub(crate) method: String,
        pub(crate) path: String,
        pub(crate) headers: Vec<(String, String)>,
        pub(crate) body: String,
    }

    impl Seen {
        pub(crate) fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        }
    }

    /// What the server answers.
    pub(crate) struct Canned {
        pub(crate) status: u16,
        pub(crate) body: &'static str,
        pub(crate) headers: Vec<(&'static str, &'static str)>,
        /// Wait this long before answering, to make the client time out.
        pub(crate) delay: std::time::Duration,
    }

    impl Canned {
        pub(crate) fn json(body: &'static str) -> Self {
            Self::status(200, body)
        }

        pub(crate) fn status(status: u16, body: &'static str) -> Self {
            Self {
                status,
                body,
                headers: Vec::new(),
                delay: std::time::Duration::ZERO,
            }
        }
    }

    /// Starts a server for one request. Returns its base URL and where the request arrives.
    pub(crate) fn serve(canned: Canned) -> (String, mpsc::Receiver<Seen>) {
        serve_each(vec![canned])
    }

    /// Starts a server that answers one request with each canned response, in order.
    pub(crate) fn serve_each(answers: Vec<Canned>) -> (String, mpsc::Receiver<Seen>) {
        let server = Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr().to_ip().unwrap());
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            for canned in answers {
                let Ok(mut request) = server.recv() else { return };
                let mut body = String::new();
                request.as_reader().read_to_string(&mut body).unwrap();
                let seen = Seen {
                    method: request.method().to_string(),
                    path: request.url().to_owned(),
                    headers: request
                        .headers()
                        .iter()
                        .map(|h| (h.field.to_string(), h.value.to_string()))
                        .collect(),
                    body,
                };
                let _ = sender.send(seen);
                thread::sleep(canned.delay);
                let mut response = Response::from_string(canned.body).with_status_code(canned.status);
                for (name, value) in canned.headers {
                    response.add_header(Header::from_bytes(name, value).unwrap());
                }
                let _ = request.respond(response);
            }
        });
        (base, receiver)
    }

    #[test]
    fn a_request_id_is_a_random_version_4_uuid() {
        let (a, b) = (super::request_id().unwrap(), super::request_id().unwrap());
        assert_ne!(a, b);
        let groups: Vec<&str> = a.split('-').collect();
        assert_eq!(
            groups.iter().map(|group| group.len()).collect::<Vec<_>>(),
            [8, 4, 4, 4, 12]
        );
        assert!(groups[2].starts_with('4'), "{a}");
        assert!(matches!(&groups[3][..1], "8" | "9" | "a" | "b"), "{a}");
    }
}
