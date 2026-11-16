//! Keeping the daemon apart from the command and the console that start it, on Windows.

use std::os::windows::io::AsRawHandle;

use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};

/// Keeps this process's standard input, output, and error from the processes it starts, which on Windows
/// inherit every handle marked inheritable. A daemon started by a command whose output is captured would
/// otherwise hold the capturing pipe open, and its reader would wait until the daemon exits.
pub fn keep_standard_handles() {
    let handles = [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ];
    for handle in handles {
        // SAFETY: the handle is this process's own standard handle; a missing one only makes the call
        // fail, which leaves nothing to keep.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}

/// Lets go of a console that only this process uses, as the logon task's is, so its window closes. hotswap
/// is a console program, so the logon task opens a console window for the daemon. A console shared with
/// the shell that started the daemon stays.
pub fn release_own_console() {
    let mut processes = [0_u32; 2];
    // SAFETY: the buffer holds two process IDs, and the call is told so.
    let attached = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), 2) };
    if attached == 1 {
        // SAFETY: detaching from the console has no preconditions; this process writes to it no more.
        unsafe { FreeConsole() };
    }
}
