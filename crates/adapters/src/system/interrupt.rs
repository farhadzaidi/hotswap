//! Outlasting Ctrl-C. A command that runs a program in its terminal gets the interrupt along with the
//! program; outlasting it lets the program end as it would on its own, and the command clean up after it.

/// Runs `work` while Ctrl-C ends the programs this process starts, but not this process. Outside `work`,
/// and when the OS refuses the handler, Ctrl-C works as it did.
pub fn outlast<T>(work: impl FnOnce() -> T) -> T {
    let _caught = os::catch().map(Caught);
    work()
}

/// Puts the earlier handling of Ctrl-C back when dropped, even when `work` panics.
struct Caught(os::Previous);

impl Drop for Caught {
    fn drop(&mut self) {
        os::restore(&self.0);
    }
}

#[cfg(unix)]
mod os {
    use std::ffi::c_int;

    const SIGINT: c_int = 2;
    /// What `signal` returns when it fails: -1 as a handler.
    const SIG_ERR: usize = usize::MAX;

    unsafe extern "C" {
        /// The C library's `signal`, which every Unix this builds for keeps with BSD semantics: the
        /// handler stays, and an interrupted wait for a child resumes.
        fn signal(signum: c_int, handler: usize) -> usize;
    }

    /// The handler that was there before.
    pub(super) struct Previous(usize);

    /// Catching the signal, rather than ignoring it, matters: a program this process starts gets a caught
    /// signal back at its default, but would inherit an ignored one.
    extern "C" fn caught(_signum: c_int) {}

    pub(super) fn catch() -> Option<Previous> {
        let handler = caught as extern "C" fn(c_int) as usize;
        // SAFETY: the handler does nothing, so it is safe to run whenever the signal arrives.
        let previous = unsafe { signal(SIGINT, handler) };
        (previous != SIG_ERR).then_some(Previous(previous))
    }

    pub(super) fn restore(previous: &Previous) {
        // SAFETY: the handler is the one `signal` returned, which was valid where it came from.
        unsafe { signal(SIGINT, previous.0) };
    }
}

#[cfg(windows)]
mod os {
    use windows_sys::Win32::Foundation::{FALSE, TRUE};
    use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
    use windows_sys::core::BOOL;

    /// Nothing to put back: removing the handler restores what was there.
    pub(super) struct Previous;

    /// Handles Ctrl-C and Ctrl-Break by doing nothing, so the default handler, which ends the process,
    /// doesn't run. A handler isn't inherited, unlike ignoring Ctrl-C, so programs started meanwhile end
    /// on it as usual.
    unsafe extern "system" fn caught(event: u32) -> BOOL {
        if event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT {
            TRUE
        } else {
            FALSE
        }
    }

    pub(super) fn catch() -> Option<Previous> {
        // SAFETY: the handler only compares its argument, so it is safe on the thread the console starts.
        (unsafe { SetConsoleCtrlHandler(Some(caught), TRUE) } != 0).then_some(Previous)
    }

    pub(super) fn restore(_previous: &Previous) {
        // SAFETY: removes the handler `catch` added.
        unsafe { SetConsoleCtrlHandler(Some(caught), FALSE) };
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    use super::*;

    // That this process lives on is checked end to end, with the single-threaded command: here, Ctrl-C could
    // reach another of the test runner's threads after the handler is gone.
    #[test]
    fn ctrl_c_still_ends_a_program_started_meanwhile() {
        let status = outlast(|| {
            Command::new("/bin/sh")
                .args(["-c", "kill -INT $$; sleep 5"])
                .status()
                .unwrap()
        });
        assert_eq!(status.signal(), Some(2));
    }
}
