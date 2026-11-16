//! The daemon's named pipe on Windows. Every user of the machine shares the pipes' namespace, so the daemon
//! makes its pipe this user's alone: the user owns it, only the user may open it, and it refuses clients on
//! other machines. A client checks the owner before it sends anything, and lets the daemon identify it but
//! never act as it.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::Foundation::{ERROR_PIPE_BUSY, ERROR_SUCCESS, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// How long a client waits for a free instance while the daemon readies the next one.
const BUSY_WAIT: Duration = Duration::from_secs(2);
const BUSY_RETRY: Duration = Duration::from_millis(5);

/// The daemon's side: one instance of the pipe waits for a client at a time.
pub struct PipeListener {
    name: String,
    security: Security,
    next: NamedPipeServer,
}

impl PipeListener {
    /// Creates the pipe.
    ///
    /// # Errors
    ///
    /// Returns an error when the pipe exists already, whoever made it, or can't be made.
    pub fn bind(name: &str) -> io::Result<Self> {
        let security = Security::for_this_user()?;
        let next = security.create(name, true)?;
        Ok(Self {
            name: name.to_owned(),
            security,
            next,
        })
    }

    /// Waits for a client and returns its connection. Another instance then waits for the next client.
    ///
    /// # Errors
    ///
    /// Returns an error when the connection fails or no instance can be made for the next client.
    pub async fn accept(&mut self) -> io::Result<NamedPipeServer> {
        let connected = self.next.connect().await;
        // A failed instance is replaced too, so the next accept doesn't fail the same way.
        let next = self.security.create(&self.name, false)?;
        let current = mem::replace(&mut self.next, next);
        connected.map(|()| current)
    }
}

/// Opens the daemon's pipe for a client, or `None` when there is no such pipe.
///
/// # Errors
///
/// Returns an error when the pipe can't be opened, or another user owns it.
pub fn connect(name: &str) -> io::Result<Option<File>> {
    let deadline = Instant::now() + BUSY_WAIT;
    let pipe = loop {
        let opened = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(name);
        match opened {
            Ok(pipe) => break pipe,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) if os_error(&error) == Some(ERROR_PIPE_BUSY) && Instant::now() < deadline => {
                thread::sleep(BUSY_RETRY);
            }
            Err(error) => return Err(error),
        }
    };
    if !owned_by(&pipe, &User::current()?)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "another user owns the daemon's pipe",
        ));
    }
    Ok(Some(pipe))
}

fn os_error(error: &io::Error) -> Option<u32> {
    error.raw_os_error().map(i32::cast_unsigned)
}

/// Whether `user` owns the pipe.
fn owned_by(pipe: &File, user: &User) -> io::Result<bool> {
    let mut owner: PSID = ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: the handle is open for reading, which includes reading its owner. `owner` points into
    // `descriptor`, which is freed only after the comparison.
    let status = unsafe {
        GetSecurityInfo(
            pipe.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &raw mut owner,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status.cast_signed()));
    }
    // SAFETY: both SIDs are valid: the owner's inside `descriptor`, the user's inside `user`.
    let same = unsafe { EqualSid(owner, user.sid()) } != 0;
    // SAFETY: GetSecurityInfo allocated the descriptor for the caller to free, once.
    unsafe { LocalFree(descriptor) };
    Ok(same)
}

/// A security descriptor that makes this user the owner of what it secures, and the only one let in.
struct Security(PSECURITY_DESCRIPTOR);

impl Security {
    fn for_this_user() -> io::Result<Self> {
        let sid = User::current()?.sid_string()?;
        let sddl: Vec<u16> = format!("O:{sid}D:P(A;;GA;;;{sid})").encode_utf16().chain([0]).collect();
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: the SDDL string ends with a NUL, and the descriptor it makes is freed on drop.
        let made = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &raw mut descriptor,
                ptr::null_mut(),
            )
        };
        if made == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(descriptor))
    }

    /// One instance of the pipe, with this descriptor. The first instance fails when the name is taken.
    fn create(&self, name: &str, first: bool) -> io::Result<NamedPipeServer> {
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: ATTRIBUTES_LEN,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        };
        let mut options = ServerOptions::new();
        options.first_pipe_instance(first).reject_remote_clients(true);
        // SAFETY: the attributes are a valid SECURITY_ATTRIBUTES whose descriptor outlives the call.
        unsafe { options.create_with_security_attributes_raw(name, (&raw mut attributes).cast::<c_void>()) }
    }
}

impl Drop for Security {
    fn drop(&mut self) {
        // SAFETY: the descriptor was allocated for the caller to free, and is freed only here.
        unsafe { LocalFree(self.0) };
    }
}

#[expect(clippy::cast_possible_truncation, reason = "the structure is a few dozen bytes")]
const ATTRIBUTES_LEN: u32 = mem::size_of::<SECURITY_ATTRIBUTES>() as u32;

/// This process's user, kept as the `TOKEN_USER` the token reports, which holds the user's SID.
struct User(Vec<usize>);

impl User {
    fn current() -> io::Result<Self> {
        let mut token = ptr::null_mut();
        // SAFETY: the current process's pseudo-handle is always valid, and the token handle the call
        // opens is owned below.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the handle was just opened, and nothing else owns it.
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut size = 0;
        // SAFETY: with no buffer, the call only reports the size it needs.
        unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, ptr::null_mut(), 0, &raw mut size) };
        // Words rather than bytes, so the buffer is aligned for the structure written into it.
        let mut buffer = vec![0_usize; (size as usize).div_ceil(mem::size_of::<usize>())];
        // SAFETY: the buffer holds at least `size` bytes, aligned for TOKEN_USER.
        let read = unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                buffer.as_mut_ptr().cast(),
                size,
                &raw mut size,
            )
        };
        if read == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(buffer))
    }

    fn sid(&self) -> PSID {
        // SAFETY: the buffer holds the TOKEN_USER that GetTokenInformation wrote, whose SID points
        // inside the same buffer.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    /// The SID in its text form, such as `S-1-5-21-…`.
    fn sid_string(&self) -> io::Result<String> {
        let mut text = ptr::null_mut();
        // SAFETY: the SID is valid while `self` lives, and the string the call makes is freed below.
        if unsafe { ConvertSidToStringSidW(self.sid(), &raw mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call made a NUL-terminated string, read up to its NUL.
        let string = unsafe {
            let mut len = 0;
            while *text.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
        };
        // SAFETY: the string was allocated for the caller to free, once.
        unsafe { LocalFree(text.cast()) };
        Ok(string)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    fn unique_name(what: &str) -> String {
        format!(r"\\.\pipe\hotswap-test-{what}-{}", std::process::id())
    }

    #[test]
    fn no_pipe_is_none() {
        assert!(connect(&unique_name("absent")).unwrap().is_none());
    }

    #[test]
    fn the_users_sid_reads_as_text() {
        assert!(User::current().unwrap().sid_string().unwrap().starts_with("S-1-5-"));
    }

    #[tokio::test]
    async fn a_client_reaches_the_daemon_and_the_pipe_is_the_users() {
        use std::io::{Read, Write};

        let name = unique_name("round-trip");
        let mut listener = PipeListener::bind(&name).unwrap();
        let client = {
            let name = name.clone();
            tokio::task::spawn_blocking(move || {
                let mut pipe = connect(&name).unwrap().unwrap();
                pipe.write_all(b"ping").unwrap();
                let mut answer = [0; 4];
                pipe.read_exact(&mut answer).unwrap();
                answer
            })
        };
        let mut server = listener.accept().await.unwrap();
        let mut request = [0; 4];
        server.read_exact(&mut request).await.unwrap();
        server.write_all(b"pong").await.unwrap();
        assert_eq!(&request, b"ping");
        assert_eq!(&client.await.unwrap(), b"pong");
    }

    #[tokio::test]
    async fn a_second_daemon_cant_take_the_name() {
        let name = unique_name("taken");
        let _first = PipeListener::bind(&name).unwrap();
        assert!(PipeListener::bind(&name).is_err());
    }
}
