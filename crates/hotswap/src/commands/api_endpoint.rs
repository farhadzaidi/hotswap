//! `hotswap api endpoint`: where the daemon listens, for hosts, so none computes the address itself.

use serde::Serialize;

use crate::client::{Client, ClientError};
use crate::endpoint::{Endpoint, OWNER_KNOWN};

/// The line `api endpoint` prints.
#[derive(Debug, PartialEq, Eq, Serialize)]
struct Report {
    endpoint: Endpoint,
    /// A daemon answered there.
    running: bool,
    /// The endpoint is known to be the user's: always for a socket in its private folder, and for a pipe
    /// once a connection passed the owner check.
    owner_checked: bool,
    /// Whether a background service runs this home's daemon; one installed for another home doesn't. A host
    /// that bundles its own copy of hotswap mustn't stop a daemon the service owns, which the service would
    /// start again from the installed copy.
    service: Service,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Service {
    Installed,
    NotInstalled,
}

/// The report as one line of JSON. With `start`, a daemon is started first when none answers.
///
/// # Errors
///
/// With `start`, returns an error when no daemon answers or starts.
pub fn run(client: &Client, start: bool) -> Result<String, ClientError> {
    let running = match client.answers(start) {
        Ok(running) => running,
        Err(error) if start => return Err(error),
        // A daemon that can't be reached, or a pipe someone else owns, isn't one to use.
        Err(_) => false,
    };
    let report = Report {
        endpoint: client.address().endpoint(),
        running,
        owner_checked: OWNER_KNOWN || running,
        service: if client.service_installed() {
            Service::Installed
        } else {
            Service::NotInstalled
        },
    };
    Ok(line(&report))
}

fn line(report: &Report) -> String {
    // A report of strings and booleans always serializes.
    let mut line = serde_json::to_string(report).unwrap_or_default();
    line.push('\n');
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn the_report_is_one_line_of_json() {
        let report = Report {
            endpoint: Endpoint::Unix {
                path: String::from("/tmp/hs/hotswap.sock"),
            },
            running: true,
            owner_checked: true,
            service: Service::Installed,
        };
        assert_eq!(
            line(&report),
            "{\"endpoint\":{\"type\":\"unix\",\"path\":\"/tmp/hs/hotswap.sock\"},\"running\":true,\"owner_checked\":true,\"service\":\"installed\"}\n"
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_report_is_one_line_of_json() {
        let report = Report {
            endpoint: Endpoint::Pipe {
                name: String::from(r"\\.\pipe\hotswap-jo"),
            },
            running: false,
            owner_checked: false,
            service: Service::NotInstalled,
        };
        assert_eq!(
            line(&report),
            "{\"endpoint\":{\"type\":\"pipe\",\"name\":\"\\\\\\\\.\\\\pipe\\\\hotswap-jo\"},\"running\":false,\"owner_checked\":false,\"service\":\"not_installed\"}\n"
        );
    }
}
