//! The JSON Schema of every message, generated from the types. `api/schema.json` holds it, so hosts can
//! generate their own types without building hotswap.

use schemars::generate::SchemaSettings;
use serde_json::{Map, Value, json};

use crate::hello::{API_VERSION, ClientHello};
use crate::reply::DaemonMessage;
use crate::request::Request;

/// One schema for both directions. Its `$defs` hold `ClientMessage`, what a client sends, and
/// `DaemonMessage`, what the daemon sends, with every type they use. Keys are sorted, so the text is the
/// same however `serde_json` is built.
pub fn api_schema() -> Value {
    let Directions {
        client_messages,
        client_definitions,
        daemon_message,
        daemon_definitions,
    } = Directions::generate();

    let mut definitions = client_definitions;
    for (name, schema) in daemon_definitions {
        // A type both directions use is written alike in each; a test holds them to that.
        definitions.entry(name).or_insert(schema);
    }
    definitions.insert(
        "ClientMessage".to_owned(),
        json!({
            "description": "A message a client sends: its hello, then one request.",
            "oneOf": client_messages,
        }),
    );

    sorted(json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": format!("hotswap API, version {API_VERSION}"),
        "description": "Every message of the hotswap API. Each travels as a 4-byte little-endian length, then that many bytes of UTF-8 JSON.",
        "oneOf": [{"$ref": "#/$defs/ClientMessage"}, daemon_message],
        "$defs": definitions,
    }))
}

/// Each direction's messages, as references into its own definitions.
struct Directions {
    client_messages: Vec<Value>,
    client_definitions: Map<String, Value>,
    daemon_message: Value,
    daemon_definitions: Map<String, Value>,
}

impl Directions {
    fn generate() -> Self {
        // What the daemon accepts: a request's optional fields may be left out.
        let mut client = SchemaSettings::draft2020_12().for_deserialize().into_generator();
        let client_messages = vec![
            client.subschema_for::<ClientHello>().to_value(),
            client.subschema_for::<Request>().to_value(),
        ];
        // What the daemon sends: every field, with `null` for no value.
        let mut daemon = SchemaSettings::draft2020_12().for_serialize().into_generator();
        let daemon_message = daemon.subschema_for::<DaemonMessage>().to_value();
        Self {
            client_messages,
            client_definitions: client.take_definitions(true),
            daemon_message,
            daemon_definitions: daemon.take_definitions(true),
        }
    }
}

fn sorted(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map.into_iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.cmp(b));
            Value::Object(entries.into_iter().map(|(key, value)| (key, sorted(value))).collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sorted).collect()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_both_directions_use_is_written_alike_in_each() {
        let directions = Directions::generate();
        for (name, daemon_schema) in &directions.daemon_definitions {
            if let Some(client_schema) = directions.client_definitions.get(name) {
                assert_eq!(client_schema, daemon_schema, "{name} differs between the directions");
            }
        }
    }

    #[test]
    fn values_kept_for_newer_daemons_are_not_in_the_schema() {
        let schema = api_schema().to_string();
        assert!(!schema.contains(r#""other""#), "a catch-all variant reached the schema");
    }
}
