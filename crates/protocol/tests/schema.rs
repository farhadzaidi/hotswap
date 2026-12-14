//! `api/schema.json` is the schema the types generate, and the capabilities match it.

mod common;

use std::collections::BTreeSet;
use std::{env, fs};

use hotswap_protocol::event::Event;
use hotswap_protocol::hello::capabilities;
use hotswap_protocol::request::Request;
use hotswap_protocol::schema::api_schema;

const SCHEMA_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../api/schema.json");

/// Built in, so the test also runs where the source tree isn't, such as a Windows test machine.
const CHECKED_IN: &str = include_str!("../../../api/schema.json");

#[test]
fn the_checked_in_schema_is_current() {
    let generated = format!("{:#}\n", api_schema());
    if env::var_os("HOTSWAP_WRITE_SCHEMA").is_some_and(|value| value == "1") {
        fs::write(SCHEMA_PATH, &generated).unwrap();
        return;
    }
    let checked_in = CHECKED_IN;
    assert!(
        checked_in == generated,
        "api/schema.json is out of date; rewrite it with HOTSWAP_WRITE_SCHEMA=1 cargo test -p hotswap-protocol --test schema"
    );
}

#[test]
fn the_capabilities_are_every_request_and_event_kind_in_the_schema_and_the_added_fields() {
    let unions = common::tagged_unions(&api_schema());
    let set = |kinds: &[&str]| kinds.iter().map(|&kind| kind.to_owned()).collect::<BTreeSet<_>>();
    assert_eq!(unions["Request"], set(&Request::KINDS));
    assert_eq!(unions["Event"], set(&Event::KINDS));

    let expected: BTreeSet<String> = unions["Request"]
        .iter()
        .cloned()
        .chain(unions["Event"].iter().map(|kind| format!("event.{kind}")))
        .chain(Request::FIELDS.iter().map(|&field| field.to_owned()))
        .collect();
    assert_eq!(capabilities().into_iter().collect::<BTreeSet<_>>(), expected);
    let schema = serde_json::to_string(&api_schema()).unwrap();
    for field in Request::FIELDS {
        let (_, name) = field.rsplit_once('.').unwrap();
        assert!(schema.contains(&format!("\"{name}\"")), "{field} is in the schema");
    }
}
