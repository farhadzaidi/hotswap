//! Reading and writing the apps' JSON files. Errors give only where the JSON broke, never its text,
//! because these files hold tokens.

use std::path::Path;

use hotswap_engine::ports::PortError;
use serde_json::{Map, Value};

use crate::files::{self, Owner};
use crate::io_error;

pub type Object = Map<String, Value>;

/// Parses `bytes` as a JSON object. `what` names it in the error.
pub(crate) fn parse_object(bytes: &[u8], what: &str) -> Result<Object, PortError> {
    serde_json::from_slice(bytes).map_err(|error| {
        PortError::new(format!(
            "{what} isn't a JSON object (line {}, column {})",
            error.line(),
            error.column()
        ))
    })
}

/// The file as a JSON object, or `None` when it doesn't exist.
pub(crate) fn read_object(path: &Path, what: &str) -> Result<Option<Object>, PortError> {
    let Some(bytes) = files::read_optional(path).map_err(io_error(what))? else {
        return Ok(None);
    };
    parse_object(&bytes, what).map(Some)
}

/// An app's JSON settings file, such as Claude Code's `settings.json`, as an object, or `None` when it
/// doesn't exist.
///
/// # Errors
///
/// Returns an error when the file can't be read or isn't a JSON object.
pub fn read_app_json(path: &Path) -> Result<Option<Object>, PortError> {
    read_object(path, &path.display().to_string())
}

/// Replaces an app's JSON settings file atomically, keeping its permissions, indented as the apps write
/// it. A missing folder is created.
///
/// # Errors
///
/// Returns an error when the file can't be written.
pub fn write_app_json(path: &Path, object: &Object) -> Result<(), PortError> {
    if let Some(folder) = path.parent() {
        files::create_private_dir(folder).map_err(io_error("create the app's folder"))?;
    }
    let bytes = to_pretty_bytes(object).map_err(unwritable("the app's settings"))?;
    files::write_atomic(path, &bytes, Owner::App).map_err(io_error("write the app's settings"))
}

/// The value as compact JSON, or why it can't be JSON, such as a map whose keys aren't strings.
pub(crate) fn to_bytes(value: &impl serde::Serialize) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(value)
}

/// The value as JSON indented by two spaces, as the apps write their settings files, or why it can't be
/// JSON.
pub(crate) fn to_pretty_bytes(value: &impl serde::Serialize) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec_pretty(value)
}

/// Turns a failure to write `what` as JSON into a port error. A serialization error names what JSON can't
/// hold, never a value.
pub(crate) fn unwritable(what: &str) -> impl FnOnce(serde_json::Error) -> PortError + '_ {
    move |error| PortError::new(format!("couldn't write {what} as JSON: {error}"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// JSON object keys are strings, so a map keyed by pairs can't be written as JSON.
    fn pair_keyed_map() -> BTreeMap<(u8, u8), u8> {
        BTreeMap::from([((1, 2), 3)])
    }

    #[test]
    fn a_value_json_cant_hold_is_an_error_rather_than_empty_bytes() {
        assert!(to_bytes(&pair_keyed_map()).is_err());
        assert!(to_pretty_bytes(&pair_keyed_map()).is_err());
    }
}
