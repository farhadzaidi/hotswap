//! Keychain items kept through macOS's `security` command.
//!
//! The Keychain lets a program read an item without asking only when the program is on the item's
//! partition list. Claude Code keeps its login with `/usr/bin/security`, whose partition is `apple-tool:`.
//! hotswap is signed without an Apple team, so its partition is `cdhash:<its hash>`, which no item made by
//! another program lists and which changes with every build. Read directly, Claude Code's login would ask
//! on every read, and hotswap's own vault key after every rebuild. Through `security` neither asks, and an
//! item made this way is one Claude Code can read without asking too.

use std::io::Write;
use std::process::{Command, Stdio};

use hotswap_core::secret::Secret;
use hotswap_engine::ports::PortError;

use crate::io_error;

/// macOS's own `security` command, by its full path so no other program on `PATH` stands in for it.
const PROGRAM: &str = "/usr/bin/security";

/// The exit status `security` gives when there is no such item.
const NO_SUCH_ITEM: i32 = 44;

/// The longest command line `security -i` reads whole, counting its newline: it reads each line into a
/// 4096-byte buffer, and runs what doesn't fit as a command of its own.
const LINE_LIMIT: usize = 4095;

/// The item's secret, or `None` when there is no such item.
pub(super) fn read(service: &str, account: &str) -> Result<Option<Secret<Vec<u8>>>, PortError> {
    let output = Command::new(PROGRAM)
        .args(["find-generic-password", "-s", service, "-a", account, "-w"])
        .stdin(Stdio::null())
        .output()
        .map_err(io_error("run security"))?;
    let stdout = Secret::new(output.stdout);
    match output.status.code() {
        Some(0) => Ok(Some(Secret::new(password(stdout.expose())))),
        Some(NO_SUCH_ITEM) => Ok(None),
        _ => Err(failure(output.status, &output.stderr)),
    }
}

/// Creates the item or replaces its secret. The command goes in on standard input, so the secret is never
/// in a process's arguments. `Ok(false)` means it is too long for a line `security` reads, and nothing
/// was written.
pub(super) fn write(service: &str, account: &str, secret: &[u8]) -> Result<bool, PortError> {
    let Some(line) = add_command(service, account, secret)? else {
        return Ok(false);
    };
    let mut child = Command::new(PROGRAM)
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(io_error("run security"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(line.expose().as_bytes())
            .map_err(io_error("send security its command"))?;
    }
    let output = child.wait_with_output().map_err(io_error("run security"))?;
    // `security -i` exits 0 even when a command fails, and says so on its error output.
    if output.status.success() && output.stderr.is_empty() {
        Ok(true)
    } else {
        Err(failure(output.status, &output.stderr))
    }
}

/// Removes the item, if there is one.
pub(super) fn delete(service: &str, account: &str) -> Result<(), PortError> {
    let output = Command::new(PROGRAM)
        .args(["delete-generic-password", "-s", service, "-a", account])
        .stdin(Stdio::null())
        .output()
        .map_err(io_error("run security"))?;
    match output.status.code() {
        Some(0 | NO_SUCH_ITEM) => Ok(()),
        _ => Err(failure(output.status, &output.stderr)),
    }
}

/// The `security -i` line that sets the item, the secret as hexadecimal, as Claude Code writes it; `None`
/// when the line is too long for `security` to read whole.
fn add_command(service: &str, account: &str, secret: &[u8]) -> Result<Option<Secret<String>>, PortError> {
    // `security -i` splits a line at spaces outside double quotes, with no escapes.
    let plain = |name: &str| !name.is_empty() && !name.contains(['"', '\\', '\n', '\r']);
    if !plain(service) || !plain(account) {
        return Err(PortError::new(
            "a Keychain item's name has a character security can't take",
        ));
    }
    let line = Secret::new(format!(
        "add-generic-password -U -s \"{service}\" -a \"{account}\" -X {}\n",
        Secret::new(crate::hex(secret)).expose()
    ));
    Ok((line.expose().len() <= LINE_LIMIT).then_some(line))
}

/// The secret `find-generic-password -w` printed: as itself when every byte is printable, else as
/// hexadecimal, and then a newline.
fn password(stdout: &[u8]) -> Vec<u8> {
    let printed = stdout.strip_suffix(b"\n").unwrap_or(stdout);
    unhex(printed).unwrap_or_else(|| printed.to_vec())
}

/// The bytes that `text` spells in hexadecimal, if it is nothing else. JSON never is, since it starts with
/// a brace.
fn unhex(text: &[u8]) -> Option<Vec<u8>> {
    if text.is_empty() || !text.len().is_multiple_of(2) {
        return None;
    }
    text.chunks(2)
        .map(|pair| {
            let digit = |byte: u8| char::from(byte).to_digit(16);
            u8::try_from(digit(pair[0])? * 16 + digit(pair[1])?).ok()
        })
        .collect()
}

fn failure(status: std::process::ExitStatus, stderr: &[u8]) -> PortError {
    let stderr = String::from_utf8_lossy(stderr);
    PortError::new(format!(
        "the Keychain failed ({status}): {}",
        stderr.lines().last().unwrap_or_default().trim()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_secret_goes_in_the_command_as_hex_with_the_names_quoted() {
        let line = add_command("Claude Code-credentials", "sam", b"{\"a\":1}")
            .unwrap()
            .unwrap();
        assert_eq!(
            line.expose(),
            "add-generic-password -U -s \"Claude Code-credentials\" -a \"sam\" -X 7b2261223a317d\n"
        );
    }

    #[test]
    fn a_command_longer_than_security_reads_whole_is_not_made() {
        let fixed = "add-generic-password -U -s \"s\" -a \"a\" -X \n".len();
        let fits = vec![b'x'; (4095 - fixed) / 2];
        assert_eq!(add_command("s", "a", &fits).unwrap().unwrap().expose().len(), 4095 - 1);
        let too_long = vec![b'x'; (4095 - fixed) / 2 + 1];
        assert!(add_command("s", "a", &too_long).unwrap().is_none());
    }

    #[test]
    fn a_name_security_would_split_or_misread_is_refused() {
        for (service, account) in [("a\"b", "c"), ("s", "a\\b"), ("s", "a\nb"), ("", "a")] {
            assert!(add_command(service, account, b"x").is_err(), "{service:?} {account:?}");
        }
    }

    #[test]
    fn a_printed_password_is_read_as_text_or_as_hex() {
        assert_eq!(password(b"{\"claudeAiOauth\":{}}\n"), b"{\"claudeAiOauth\":{}}");
        assert_eq!(password(b"7b7d\n"), b"{}");
        assert_eq!(password(b"7B7D"), b"{}");
        assert_eq!(password(b"abc\n"), b"abc");
        assert_eq!(password(b"\n"), b"");
    }
}
