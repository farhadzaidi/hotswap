//! How messages travel: each one is its length in bytes as a 4-byte little-endian integer, then that many
//! bytes of UTF-8 JSON.
//!
//! [`read_frame`] and [`write_frame`] work on blocking streams. An async side reads the 4-byte prefix
//! itself, checks it with [`body_length`], reads the body, and parses it with [`decode`]; it writes what
//! [`encode`] returns.

use std::io::{self, Read, Write};

use serde::Serialize;
use serde::de::DeserializeOwned;
use thiserror::Error;

/// The length prefix's size: a `u32`, little-endian.
pub const PREFIX_BYTES: usize = size_of::<u32>();

/// The largest message either side accepts: 8 MB.
pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;

/// Why a message couldn't be sent or read. Messages are never quoted, so an error can't leak one.
#[derive(Debug, Error)]
pub enum FrameError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("a message of {0} bytes is over the limit")]
    TooLarge(usize),
    #[error("a message is malformed at line {line}, column {column}")]
    Malformed { line: usize, column: usize },
}

/// Sends one message.
///
/// # Errors
///
/// Returns an error when the message is too large or can't be written.
pub fn write_frame<W: Write>(writer: &mut W, message: &impl Serialize) -> Result<(), FrameError> {
    writer.write_all(&encode(message)?)?;
    Ok(writer.flush()?)
}

/// Reads one message.
///
/// # Errors
///
/// Returns an error when the message can't be read, is too large, or isn't the expected JSON.
pub fn read_frame<R: Read, T: DeserializeOwned>(reader: &mut R) -> Result<T, FrameError> {
    let mut prefix = [0; PREFIX_BYTES];
    reader.read_exact(&mut prefix)?;
    let mut body = vec![0; body_length(prefix)?];
    reader.read_exact(&mut body)?;
    decode(&body)
}

/// One message as its bytes on the wire: the length prefix, then the JSON.
///
/// # Errors
///
/// Returns an error when the message is over the limit or can't be serialized.
pub fn encode(message: &impl Serialize) -> Result<Vec<u8>, FrameError> {
    let body = serde_json::to_vec(message).map_err(|error| malformed(&error))?;
    let length = u32::try_from(body.len())
        .ok()
        .filter(|&length| length as usize <= MAX_FRAME_BYTES)
        .ok_or(FrameError::TooLarge(body.len()))?;
    let mut framed = Vec::with_capacity(PREFIX_BYTES + body.len());
    framed.extend_from_slice(&length.to_le_bytes());
    framed.extend_from_slice(&body);
    Ok(framed)
}

/// The length of the body that follows a prefix, refused before anything is read when it is over the
/// limit.
///
/// # Errors
///
/// Returns [`FrameError::TooLarge`] for a body over the limit.
pub fn body_length(prefix: [u8; PREFIX_BYTES]) -> Result<usize, FrameError> {
    let length = u32::from_le_bytes(prefix) as usize;
    if length > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge(length));
    }
    Ok(length)
}

/// Parses a message's body.
///
/// # Errors
///
/// Returns [`FrameError::Malformed`] when the body isn't the expected JSON.
pub fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, FrameError> {
    serde_json::from_slice(body).map_err(|error| malformed(&error))
}

fn malformed(error: &serde_json::Error) -> FrameError {
    FrameError::Malformed {
        line: error.line(),
        column: error.column(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn a_message_is_a_little_endian_length_then_json() {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &json!({"type": "hello"})).unwrap();
        let body = br#"{"type":"hello"}"#;
        assert_eq!(bytes[..4], u32::try_from(body.len()).unwrap().to_le_bytes());
        assert_eq!(&bytes[4..], body);
    }

    #[test]
    fn a_message_reads_back_as_written() {
        let message = json!({"type": "result", "result": {"type": "shutting_down"}});
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &message).unwrap();
        let read: Value = read_frame(&mut Cursor::new(bytes)).unwrap();
        assert_eq!(read, message);
    }

    #[test]
    fn a_message_of_exactly_8_mb_is_accepted() {
        assert_eq!(body_length(8_388_608_u32.to_le_bytes()).unwrap(), 8_388_608);
    }

    #[test]
    fn a_length_over_8_mb_is_refused_before_the_body_is_read() {
        let prefix = 8_388_609_u32.to_le_bytes();
        let result: Result<Value, _> = read_frame(&mut Cursor::new(prefix));
        assert!(matches!(result, Err(FrameError::TooLarge(8_388_609))));
    }

    #[test]
    fn a_message_of_exactly_8_mb_is_sent() {
        // A JSON string's two quotes make its body two bytes longer than its text.
        let bytes = encode(&"x".repeat(8_388_606)).unwrap();
        assert_eq!(bytes.len(), 4 + 8_388_608);
    }

    #[test]
    fn a_full_size_json_object_counts_utf8_bytes_in_both_directions() {
        let message = json!({"text": "é".repeat(4_194_298) + "x"});
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &message).unwrap();

        assert_eq!(bytes.len(), 8_388_612);
        assert_eq!(&bytes[..4], &[0, 0, 128, 0]);
        assert_eq!(read_frame::<_, Value>(&mut Cursor::new(bytes)).unwrap(), message);
    }

    #[test]
    fn a_message_over_8_mb_is_not_sent() {
        let message = "x".repeat(8_388_607);
        let mut bytes = Vec::new();
        assert!(matches!(
            write_frame(&mut bytes, &message),
            Err(FrameError::TooLarge(8_388_609))
        ));
        assert_eq!(bytes, b"", "nothing is written");
    }

    #[test]
    fn a_message_cut_short_is_an_error() {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &json!({"type": "hello"})).unwrap();
        bytes.pop();
        let result: Result<Value, _> = read_frame(&mut Cursor::new(bytes));
        assert!(matches!(result, Err(FrameError::Io(error)) if error.kind() == io::ErrorKind::UnexpectedEof));
    }

    #[test]
    fn a_prefix_cut_short_is_an_error() {
        let result: Result<Value, _> = read_frame(&mut Cursor::new([1, 0]));
        assert!(matches!(result, Err(FrameError::Io(error)) if error.kind() == io::ErrorKind::UnexpectedEof));
    }

    #[test]
    fn a_body_that_is_not_json_is_malformed_and_not_quoted() {
        let mut bytes = 6_u32.to_le_bytes().to_vec();
        bytes.extend_from_slice(b"secret");
        let error = read_frame::<_, Value>(&mut Cursor::new(bytes)).unwrap_err();
        assert!(matches!(error, FrameError::Malformed { line: 1, .. }));
        assert!(!error.to_string().contains("secret"));
    }
}
