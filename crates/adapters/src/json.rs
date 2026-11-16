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
    files::write_atomic(path, &to_pretty_bytes(object), Owner::App).map_err(io_error("write the app's settings"))
}

/// The value as compact JSON.
pub(crate) fn to_bytes(value: &impl serde::Serialize) -> Vec<u8> {
    // Maps with string keys and JSON values always serialize.
    serde_json::to_vec(value).unwrap_or_default()
}

/// The value as JSON indented by two spaces, as the apps write their settings files.
pub(crate) fn to_pretty_bytes(value: &impl serde::Serialize) -> Vec<u8> {
    serde_json::to_vec_pretty(value).unwrap_or_default()
}
