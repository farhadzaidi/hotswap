//! Every message in the API reference is one the types read, and write back the same, so the reference
//! can't drift from the code. A block marked `json client` is a message a client sends; one marked
//! `json daemon` is one the daemon sends.
// A helper that fails should fail its test.
#![allow(clippy::unwrap_used)]

use hotswap_protocol::hello::{ClientHello, capabilities};
use hotswap_protocol::reply::DaemonMessage;
use hotswap_protocol::request::Request;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

const API_REFERENCE: &str = include_str!("../../../docs/api.md");

struct Example {
    /// The block's first line in the reference, counting from 1.
    line: usize,
    label: String,
    json: Value,
}

/// The fenced blocks whose info string is `json` and a label. A plain `json` block isn't a message.
fn examples() -> Vec<Example> {
    let mut examples = Vec::new();
    let mut lines = API_REFERENCE.lines().enumerate();
    while let Some((index, line)) = lines.next() {
        let Some(label) = line
            .strip_prefix("```json")
            .map(str::trim)
            .filter(|label| !label.is_empty())
        else {
            continue;
        };
        let body: Vec<&str> = lines
            .by_ref()
            .map(|(_, line)| line)
            .take_while(|line| line.trim() != "```")
            .collect();
        let json = serde_json::from_str(&body.join("\n"))
            .unwrap_or_else(|error| panic!("the example at api.md line {} isn't JSON: {error}", index + 1));
        examples.push(Example {
            line: index + 1,
            label: label.to_owned(),
            json,
        });
    }
    examples
}

/// Reads the example as `T`, and checks that writing it back gives the example: nothing in it was
/// unknown, misspelled, or read as a value kept for newer versions.
fn assert_reads_back<T: Serialize + DeserializeOwned>(example: &Example) {
    let message: T = serde_json::from_value(example.json.clone())
        .unwrap_or_else(|error| panic!("the example at api.md line {} doesn't read: {error}", example.line));
    let written = serde_json::to_value(&message).unwrap();
    assert_eq!(
        written, example.json,
        "the example at api.md line {} doesn't write back the same",
        example.line
    );
}

#[test]
fn every_example_in_the_reference_is_the_message_it_is_labelled() {
    let examples = examples();
    for label in ["client", "daemon"] {
        assert!(
            examples.iter().any(|example| example.label == label),
            "no {label} example found"
        );
    }
    for example in &examples {
        match (example.label.as_str(), example.json["type"].as_str()) {
            ("client", Some("hello")) => assert_reads_back::<ClientHello>(example),
            ("client", _) => assert_reads_back::<Request>(example),
            ("daemon", _) => assert_reads_back::<DaemonMessage>(example),
            (label, _) => panic!(
                "the example at api.md line {} has an unknown label, {label}",
                example.line
            ),
        }
    }
}

#[test]
fn the_hello_example_lists_every_capability() {
    let hello = examples()
        .into_iter()
        .find(|example| example.label == "daemon" && example.json["type"] == "hello")
        .expect("the reference shows the daemon's hello");
    let DaemonMessage::Hello(hello) = serde_json::from_value(hello.json).unwrap() else {
        panic!("the daemon's hello example isn't a hello");
    };
    assert_eq!(hello.capabilities, capabilities());
}
