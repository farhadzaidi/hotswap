//! Times on the wire.

use std::borrow::Cow;
use std::fmt;

use jiff::Timestamp;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};

/// An instant, written as RFC 3339 in UTC, such as `2026-11-12T15:04:05Z`, with a fraction of a second
/// only when it has one. Reading accepts any offset and converts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Time(Timestamp);

impl From<Timestamp> for Time {
    fn from(timestamp: Timestamp) -> Self {
        Self(timestamp)
    }
}

impl From<Time> for Timestamp {
    fn from(time: Time) -> Self {
        time.0
    }
}

impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl JsonSchema for Time {
    // A plain string in every message, so hosts' generated types say `string` rather than naming a type.
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Time")
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "format": "date-time",
            "description": "An RFC 3339 time in UTC, such as 2026-11-12T15:04:05Z.",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(text: &str) -> Time {
        serde_json::from_value(serde_json::Value::from(text)).unwrap()
    }

    #[test]
    fn a_time_is_written_as_rfc_3339_in_utc() {
        let at = time("2026-11-12T15:04:05Z");
        assert_eq!(serde_json::to_string(&at).unwrap(), r#""2026-11-12T15:04:05Z""#);
    }

    #[test]
    fn a_time_keeps_its_fraction_of_a_second() {
        let at = time("2026-11-12T15:04:05.25Z");
        assert_eq!(serde_json::to_string(&at).unwrap(), r#""2026-11-12T15:04:05.25Z""#);
    }

    #[test]
    fn a_time_read_with_an_offset_is_written_in_utc() {
        let at = time("2026-11-12T10:04:05-05:00");
        assert_eq!(serde_json::to_string(&at).unwrap(), r#""2026-11-12T15:04:05Z""#);
    }

    #[test]
    fn text_that_is_not_a_time_is_refused() {
        assert!(serde_json::from_str::<Time>(r#""tomorrow""#).is_err());
        assert!(serde_json::from_str::<Time>("1763000000").is_err());
    }
}
