use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

/// Each union in the schema, by name, with the `type` of each of its variants.
pub fn tagged_unions(schema: &Value) -> BTreeMap<String, BTreeSet<String>> {
    schema["$defs"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, definition)| {
            let kinds: Option<BTreeSet<String>> = definition["oneOf"]
                .as_array()?
                .iter()
                .map(|variant| variant["properties"]["type"]["const"].as_str().map(str::to_owned))
                .collect();
            Some((name.clone(), kinds?))
        })
        .collect()
}
