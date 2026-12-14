//! One HTTPS agent for both services: the OS trust store, a timeout per call, and how answers map to
//! [`CallError`].

use std::time::Duration;

use hotswap_core::secret::Secret;
use hotswap_core::service::CallError;
use hotswap_engine::ports::RenewedTokens;
use jiff::SignedDuration;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use ureq::Agent;
use ureq::http::{Response, StatusCode};
use ureq::tls::{RootCerts, TlsConfig};

/// The time a profile or usage call gets.
pub(super) const API_TIMEOUT: Duration = Duration::from_secs(10);
/// The time a token renewal gets.
pub(super) const TOKEN_TIMEOUT: Duration = Duration::from_secs(15);

/// The header that carries a call's token.
pub(super) const AUTHORIZATION: &str = "authorization";
/// The header that says what a request's body is.
pub(super) const CONTENT_TYPE: &str = "content-type";
/// The media type of every body sent and read.
pub(super) const JSON_MEDIA_TYPE: &str = "application/json";
/// The OAuth grant that renews tokens with a refresh token.
pub(super) const REFRESH_GRANT: &str = "refresh_token";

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
            .header(CONTENT_TYPE, JSON_MEDIA_TYPE);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        answer(request.send(body))
    }
}

/// A request's JSON body. A failure stops the call before it is sent, as a missing request ID does.
pub(super) fn json_body(request: &impl Serialize) -> Result<Vec<u8>, CallError> {
    crate::json::to_bytes(request).map_err(|error| CallError::Network(format!("couldn't write the request: {error}")))
}

/// A UUID's size in bytes.
const UUID_BYTES: usize = 16;
/// The byte whose high four bits hold the version, and version 4, random.
const VERSION_BYTE: usize = 6;
const VERSION_BITS: u8 = 0xf0;
const VERSION_4: u8 = 0x40;
/// The byte whose high two bits hold the variant, and the standard variant, `10`.
const VARIANT_BYTE: usize = 8;
const VARIANT_BITS: u8 = 0xc0;
const STANDARD_VARIANT: u8 = 0x80;
/// How many hex digits each of a UUID's hyphen-separated groups has.
const UUID_GROUP_DIGITS: [usize; 5] = [8, 4, 4, 4, 12];

/// A new random UUID (version 4), which names a request so the service can tell a repeat of it.
pub(super) fn request_id() -> Result<String, CallError> {
    let mut bytes = [0_u8; UUID_BYTES];
    getrandom::fill(&mut bytes).map_err(|error| CallError::Network(format!("no random bytes: {error}")))?;
    bytes[VERSION_BYTE] = (bytes[VERSION_BYTE] & !VERSION_BITS) | VERSION_4;
    bytes[VARIANT_BYTE] = (bytes[VARIANT_BYTE] & !VARIANT_BITS) | STANDARD_VARIANT;
    let hex = crate::hex(&bytes);
    let mut groups = Vec::with_capacity(UUID_GROUP_DIGITS.len());
    let mut rest = hex.as_str();
    for digits in UUID_GROUP_DIGITS {
        let (group, after) = rest.split_at(digits);
        groups.push(group);
        rest = after;
    }
    Ok(groups.join("-"))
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
    refresh_token_expires_in: Option<i64>,
    id_token: Option<Secret<String>>,
}

impl TokenAnswer {
    /// The renewed tokens. An endpoint that issues no new refresh token leaves the old one working.
    pub(super) fn renewed(self, old_refresh_token: Secret<String>) -> RenewedTokens {
        RenewedTokens {
            access_token: self.access_token,
            refresh_token: self.refresh_token.unwrap_or(old_refresh_token),
            expires_in: self.expires_in.map(SignedDuration::from_secs),
            refresh_expires_in: self.refresh_token_expires_in.map(SignedDuration::from_secs),
            id_token: self.id_token,
        }
    }
}

fn answer<T: DeserializeOwned>(result: Result<Response<ureq::Body>, ureq::Error>) -> Result<T, CallError> {
    let mut response = result.map_err(call_error)?;
    let status = response.status();
    if status == StatusCode::TOO_MANY_REQUESTS {
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<i64>().ok())
            .map(SignedDuration::from_secs);
        return Err(CallError::RateLimited { retry_after });
    }
    if !status.is_success() {
        return Err(CallError::Status(status.as_u16()));
    }
    // Past the success status the service has answered, so a body cut short or timed out is an answer
    // that couldn't be read, not a call that never reached it.
    let body = Secret::new(
        response
            .body_mut()
            .read_to_vec()
            .map_err(|error| CallError::BadAnswer(error.to_string()))?,
    );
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

    use std::io;
    use std::sync::mpsc;
    use std::thread;

    use tiny_http::{Header, Response, Server};

    use super::{TokenAnswer, answer};
    use hotswap_core::service::CallError;

    #[test]
    fn a_renewal_with_success_headers_and_a_cut_short_body_has_an_unreadable_answer() {
        struct CutShort;

        impl io::Read for CutShort {
            fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::UnexpectedEof.into())
            }
        }

        let response = ureq::http::Response::builder()
            .status(200)
            .body(ureq::Body::builder().reader(CutShort))
            .unwrap();

        let error = answer::<TokenAnswer>(Ok(response)).err();

        assert!(matches!(error, Some(CallError::BadAnswer(_))), "{error:?}");
    }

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
        assert!(
            groups
                .iter()
                .flat_map(|group| group.bytes())
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
            "{a}"
        );
    }
}
