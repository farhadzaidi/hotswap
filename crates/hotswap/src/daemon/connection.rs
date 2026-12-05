//! One client's connection: the daemon's hello, the client's hello and request within 10 seconds, the
//! request to the engine, and its messages back until the result or error, or for a subscription until
//! its events end, or for a hold until either side closes it. This is the only code that awaits a socket,
//! so the async framing lives here, on the contract's `encode`, `body_length`, and `decode`.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use hotswap_core::output::messages;
use hotswap_engine::{Inbox, Responder};
use hotswap_protocol::error::{ApiError, ErrorCode, ErrorDetails};
use hotswap_protocol::frame::{FrameError, PREFIX_BYTES, body_length, decode, encode};
use hotswap_protocol::hello::{API_VERSION, ClientHello};
use hotswap_protocol::reply::{DaemonMessage, Outcome};
use hotswap_protocol::request::Request;
use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

use super::Log;

/// How long a client gets to send its hello and its request after connecting.
const REQUEST_WAIT: Duration = Duration::from_secs(10);
/// The field a request names its kind in.
const KIND_FIELD: &str = "type";

/// How a connection ended before its request reached the engine.
enum Opening {
    /// The client gets this error, then the connection closes. `client` names it for the log.
    Refused { error: ApiError, client: String },
    /// The client closed the connection.
    Ended,
    /// The client broke the framing; the connection just closes.
    Broken(FrameError),
    /// The client sent JSON that isn't an object; the connection just closes.
    NotAnObject,
}

impl From<FrameError> for Opening {
    fn from(error: FrameError) -> Self {
        match error {
            FrameError::Io(error) if error.kind() == io::ErrorKind::UnexpectedEof => Opening::Ended,
            error => Opening::Broken(error),
        }
    }
}

/// Serves one client: says hello, reads its hello and request, hands the request to the engine, and
/// forwards the request's messages until its result or error.
pub(super) async fn serve<S: AsyncRead + AsyncWrite + Unpin>(stream: S, inbox: Inbox, hello: Arc<[u8]>, log: Log) {
    let (mut reader, mut writer) = tokio::io::split(stream);
    if write(&mut writer, &hello).await.is_err() {
        return;
    }
    let request = match timeout(REQUEST_WAIT, opening(&mut reader)).await {
        Ok(Ok(request)) => request,
        Ok(Err(Opening::Refused { error, client })) => {
            log.write(&format!("daemon: refused a request from {client}: {:?}", error.code));
            let _ = send(&mut writer, &DaemonMessage::Error { error }).await;
            return;
        }
        Ok(Err(Opening::Ended)) => return,
        Ok(Err(Opening::Broken(error))) => return log.write(&format!("daemon: a client's request failed: {error}")),
        Ok(Err(Opening::NotAnObject)) => return log.write("daemon: a client sent a message that isn't a JSON object"),
        Err(_) => return log.write("daemon: a client sent no request"),
    };
    let (responder, mut messages) = Responder::new();
    if inbox.request(request, responder).is_err() {
        let _ = send(&mut writer, &shutting_down()).await;
        return;
    }
    // A verdict can wait for hours, and a subscription or a hold lasts until either side ends it. If the client
    // goes away meanwhile, such as a hook whose session ended, dropping the receiver tells the engine to cancel
    // what it holds for it.
    let mut stays_open = false;
    loop {
        let message = tokio::select! {
            message = messages.recv() => message,
            () = gone(&mut reader) => return,
        };
        let message = match message {
            Some(message) => message,
            // A subscription's events, or a hold, end when the engine ends them: a subscriber fell behind, or
            // the daemon stops.
            None if stays_open => return,
            // The engine drops a request unanswered only when it stops.
            None => shutting_down(),
        };
        let last = match &message {
            DaemonMessage::Result {
                result: Outcome::Subscribed { .. } | Outcome::SessionHeld { .. },
            } => {
                stays_open = true;
                false
            }
            DaemonMessage::Result { .. } | DaemonMessage::Error { .. } => true,
            _ => false,
        };
        if let Err(error) = send(&mut writer, &message).await {
            return log.write(&format!("daemon: couldn't answer a client: {error}"));
        }
        if last {
            return;
        }
    }
}

/// Reads the client's hello and its request.
async fn opening<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Request, Opening> {
    let hello = object(&read(reader).await?)?;
    let hello = ClientHello::deserialize(&hello).map_err(|_| Opening::Refused {
        error: bad_request("hello", "the first message is the client's hello"),
        client: String::from("a client"),
    })?;
    let client = messages::client_label(&hello.client.name, &hello.client.version);
    if hello.api_version != API_VERSION {
        return Err(Opening::Refused {
            error: ApiError {
                code: ErrorCode::UnsupportedVersion,
                message: messages::unsupported_version(API_VERSION, hello.api_version),
                details: Some(ErrorDetails::UnsupportedVersion {
                    api_version: API_VERSION,
                }),
            },
            client,
        });
    }
    let message = object(&read(reader).await?)?;
    request(&message).map_err(|error| Opening::Refused { error, client })
}

/// The request in a message, or the error for one this daemon can't take: `unknown_request` for a kind it
/// doesn't know, `bad_request` for a known kind that doesn't parse.
fn request(message: &Value) -> Result<Request, ApiError> {
    match message.get(KIND_FIELD).and_then(Value::as_str) {
        Some(kind) if Request::KINDS.contains(&kind) => {
            Request::deserialize(message).map_err(|error| malformed(message, &error))
        }
        Some(kind) => Err(ApiError {
            code: ErrorCode::UnknownRequest,
            message: messages::unknown_request(kind),
            details: None,
        }),
        None => Err(bad_request(KIND_FIELD, "a request names its kind in type")),
    }
}

/// The error for a request of a known kind that doesn't parse, naming the field: the missing one, else
/// the one whose value it can't take.
fn malformed(message: &Value, error: &serde_json::Error) -> ApiError {
    let problem = error.to_string();
    let field = missing_field(&problem)
        .map(str::to_owned)
        .or_else(|| culprit(message))
        .unwrap_or_else(|| String::from(KIND_FIELD));
    bad_request(&field, &problem)
}

/// The field a parse error says is missing.
fn missing_field(problem: &str) -> Option<&str> {
    problem.strip_prefix("missing field `")?.split('`').next()
}

/// The field whose value the request can't take: one without which the request parses, else a required
/// one without which only that field is missing. A request is parsed whole, so the error itself doesn't
/// say where it failed.
fn culprit(message: &Value) -> Option<String> {
    let fields = message.as_object()?;
    let without = |field: &str| {
        let mut rest = fields.clone();
        rest.remove(field);
        Request::deserialize(&Value::Object(rest))
    };
    let mut candidates = fields.keys().filter(|&field| field != KIND_FIELD);
    let parses_without = candidates.clone().find(|field| without(field).is_ok());
    parses_without
        .or_else(|| {
            candidates
                .find(|field| matches!(without(field), Err(error) if missing_field(&error.to_string()) == Some(field)))
        })
        .cloned()
}

fn bad_request(field: &str, problem: &str) -> ApiError {
    ApiError {
        code: ErrorCode::BadRequest,
        message: messages::bad_request(problem),
        details: Some(ErrorDetails::BadRequest {
            field: field.to_owned(),
        }),
    }
}

fn shutting_down() -> DaemonMessage {
    DaemonMessage::Error {
        error: ApiError {
            code: ErrorCode::ShuttingDown,
            message: String::from(messages::SHUTTING_DOWN),
            details: None,
        },
    }
}

/// A message's JSON, which must be an object; anything else ends the connection.
fn object(body: &[u8]) -> Result<Value, Opening> {
    match decode::<Value>(body)? {
        value @ Value::Object(_) => Ok(value),
        _ => Err(Opening::NotAnObject),
    }
}

/// Reads one message's bytes, refusing a length over the limit before reading the body.
async fn read<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Vec<u8>, FrameError> {
    let mut prefix = [0; PREFIX_BYTES];
    reader.read_exact(&mut prefix).await?;
    let mut body = vec![0; body_length(prefix)?];
    reader.read_exact(&mut body).await?;
    Ok(body)
}

async fn send<W: AsyncWrite + Unpin>(writer: &mut W, message: &DaemonMessage) -> Result<(), FrameError> {
    write(writer, &encode(message)?).await
}

async fn write<W: AsyncWrite + Unpin>(writer: &mut W, bytes: &[u8]) -> Result<(), FrameError> {
    writer.write_all(bytes).await?;
    Ok(writer.flush().await?)
}

/// Returns once the client is done: a client sends nothing after its request, so a read that ends, fails,
/// or returns bytes all mean it has gone or broken the protocol.
async fn gone<R: AsyncRead + Unpin>(reader: &mut R) {
    let _ = reader.read(&mut [0; 1]).await;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn field(error: &ApiError) -> Option<&str> {
        match &error.details {
            Some(ErrorDetails::BadRequest { field }) => Some(field),
            _ => None,
        }
    }

    #[test]
    fn a_request_of_a_known_kind_parses() {
        let request = request(&json!({"type": "accounts.next", "app": "codex"})).unwrap();
        assert_eq!(request.kind(), "accounts.next");
    }

    #[test]
    fn a_kind_the_daemon_does_not_know_is_an_unknown_request() {
        let error = request(&json!({"type": "accounts.merge", "app": "codex"})).unwrap_err();
        assert_eq!(error.code, ErrorCode::UnknownRequest);
        assert!(error.message.contains("accounts.merge"), "{}", error.message);
    }

    #[test]
    fn a_known_kind_that_does_not_parse_is_a_bad_request_naming_the_field() {
        let missing = request(&json!({"type": "accounts.next"})).unwrap_err();
        assert_eq!(missing.code, ErrorCode::BadRequest);
        assert_eq!(field(&missing), Some("app"));

        let wrong_type = request(&json!({"type": "accounts.list", "refresh": "yes", "apps": null})).unwrap_err();
        assert_eq!(field(&wrong_type), Some("refresh"));

        let turn = json!({
            "type": "session.turn_ended",
            "app": "codex",
            "session": {"id": "t1", "transcript_path": "C:\\t\\t1.jsonl"},
            "outcome": "crashed",
        });
        assert_eq!(field(&request(&turn).unwrap_err()), Some("outcome"));

        let nested =
            json!({"type": "session.turn_ended", "app": "codex", "session": {"id": 7}, "outcome": "completed"});
        assert_eq!(field(&request(&nested).unwrap_err()), Some("session"));
    }

    #[test]
    fn an_account_named_both_ways_names_a_field_it_must_not_carry() {
        let both = json!({"type": "accounts.remove", "app": "codex", "key": "u/w", "name": "work"});
        let error = request(&both).unwrap_err();
        assert!(matches!(field(&error), Some("key" | "name")), "{error:?}");
        assert!(error.message.contains("by key or by name"), "{}", error.message);
    }

    #[test]
    fn a_message_without_a_kind_is_a_bad_request() {
        let error = request(&json!({"app": "codex"})).unwrap_err();
        assert_eq!(field(&error), Some("type"));
    }
}
