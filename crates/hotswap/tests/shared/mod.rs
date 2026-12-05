//! End-to-end tests written once for every OS. Each OS's test program includes this module and runs them on
//! its own `Machine`: `daemon.rs` on a Unix socket, `windows.rs` on a named pipe. They need only what both
//! machines have (`Machine::new`, `command`, and `log`) and reach the daemon through [`Endpoint`], which
//! `hotswap api endpoint` names, so nothing here depends on the OS but how a connection opens.

mod holds;

use std::io::Write;
use std::thread;
use std::time::{Duration, Instant};

use hotswap_protocol::frame::{encode, read_frame};
use hotswap_protocol::hello::{API_VERSION, ClientHello, ClientInfo};
use hotswap_protocol::reply::DaemonMessage;
use serde_json::Value;

use crate::Machine;

/// How long a test waits for the daemon to do what it does after answering, such as logging.
const DAEMON_WAIT: Duration = Duration::from_secs(5);
/// The pause between looks while a test waits.
const RETRY: Duration = Duration::from_millis(20);

/// A client's connection to the daemon.
#[cfg(unix)]
pub type Connection = std::os::unix::net::UnixStream;
/// A client's connection to the daemon: its named pipe, opened as a file.
#[cfg(windows)]
pub type Connection = std::fs::File;

/// Where the machine's daemon listens, as `hotswap api endpoint` names it.
pub struct Endpoint(Value);

impl Endpoint {
    /// Starts the machine's daemon, and learns where it listens.
    pub fn start(machine: &Machine) -> Self {
        let output = machine.command("api endpoint --start").output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let line: Value = serde_json::from_slice(&output.stdout).unwrap();
        Self(line["endpoint"].clone())
    }

    #[cfg(unix)]
    fn connect(&self) -> Connection {
        Connection::connect(self.0["path"].as_str().unwrap()).unwrap()
    }

    #[cfg(windows)]
    fn connect(&self) -> Connection {
        hotswap_adapters::pipe::connect(self.0["name"].as_str().unwrap())
            .unwrap()
            .unwrap()
    }

    /// Opens a connection that carries the request: the client's hello and the request go in one write, as
    /// the client sends them, and the daemon's hello is read. What comes next is the request's.
    pub fn open(&self, request: &Value) -> Connection {
        let mut connection = self.connect();
        let mut opening = encode(&ClientHello {
            api_version: API_VERSION,
            client: ClientInfo {
                name: String::from("test"),
                version: String::from("1"),
            },
        })
        .unwrap();
        opening.extend(encode(request).unwrap());
        connection.write_all(&opening).unwrap();
        let hello: DaemonMessage = read_frame(&mut connection).unwrap();
        assert!(matches!(hello, DaemonMessage::Hello(_)), "{hello:?}");
        connection
    }

    /// Sends the request on a connection of its own, and returns the daemon's first message for it.
    pub fn call(&self, request: &Value) -> DaemonMessage {
        read_frame(&mut self.open(request)).unwrap()
    }
}

/// Waits a while for `done`, and says whether it came.
pub fn eventually(done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + DAEMON_WAIT;
    while !done() {
        if Instant::now() > deadline {
            return false;
        }
        thread::sleep(RETRY);
    }
    true
}

/// Waits a while for a log line that ends with `message`: the whole message after the line's time.
pub fn logs(machine: &Machine, message: &str) -> bool {
    eventually(|| machine.log().lines().any(|line| line.ends_with(message)))
}
