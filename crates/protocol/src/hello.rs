//! The first message each side sends: the API version, who is speaking, and what the daemon can do.

use schemars::{JsonSchema, Schema};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::event::Event;
use crate::request::Request;

/// The API version both sides speak. It changes only when something breaks; within a version the API
/// only grows, and the capabilities say what this build has.
pub const API_VERSION: u32 = 1;

/// The client's first message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename = "hello")]
#[schemars(rename = "ClientHello", transform = with_hello_type)]
pub struct ClientHello {
    pub api_version: u32,
    pub client: ClientInfo,
}

/// The field that names a message's kind, as the hello's `#[serde(tag)]` names it.
const TAG: &str = "type";

/// serde writes a struct's `type` tag, but schemars leaves it out of the struct's schema.
fn with_hello_type(schema: &mut Schema) {
    if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        properties.insert(TAG.to_owned(), json!({"type": "string", "const": "hello"}));
    }
    if let Some(required) = schema.get_mut("required").and_then(Value::as_array_mut) {
        required.insert(0, Value::from(TAG));
    }
}

/// Who the client is. It goes only into the daemon's log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

/// The daemon's first message, sent as soon as a client connects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DaemonHello {
    pub api_version: u32,
    pub daemon: DaemonInfo,
    /// Each request kind the daemon handles, each event kind it sends (`event.<kind>`), and each optional
    /// request field added after the version began (`<request kind>.<field>`).
    pub capabilities: Vec<String>,
}

/// Which daemon is answering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DaemonInfo {
    /// hotswap's own version, for display and bug reports.
    pub version: String,
    /// Changes each time the daemon starts.
    pub run_id: String,
}

/// What this build's daemon can do: every request kind, every event kind, then every request field added
/// after its request kind.
pub fn capabilities() -> Vec<String> {
    let requests = Request::KINDS.iter().map(|&kind| kind.to_owned());
    let events = Event::KINDS.iter().map(|kind| format!("event.{kind}"));
    let fields = Request::FIELDS.iter().map(|&field| field.to_owned());
    requests.chain(events).chain(fields).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_client_hello_says_it_is_a_hello() {
        let hello = ClientHello {
            api_version: API_VERSION,
            client: ClientInfo {
                name: "example-app".into(),
                version: "1.2.0".into(),
            },
        };
        assert_eq!(
            serde_json::to_value(&hello).unwrap(),
            json!({"type": "hello", "api_version": 1, "client": {"name": "example-app", "version": "1.2.0"}})
        );
    }

    #[test]
    fn the_capabilities_name_requests_then_events_then_added_fields() {
        let capabilities = capabilities();
        assert_eq!(capabilities.first().map(String::as_str), Some("accounts.list"));
        let requests = &capabilities[..Request::KINDS.len()];
        for kind in ["session.turn_ended", "session.hold"] {
            assert!(requests.iter().any(|capability| capability == kind), "{kind}");
        }
        let events_end = Request::KINDS.len() + Event::KINDS.len();
        assert_eq!(capabilities[events_end - 1], "event.daemon_stopping");
        assert_eq!(capabilities[events_end], "session.turn_ended.remote");
        assert_eq!(capabilities.last().map(String::as_str), Some("accounts.reset.kind"));
        assert_eq!(capabilities.len(), events_end + Request::FIELDS.len());
    }
}
