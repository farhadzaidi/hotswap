//! Windows: a file's identity and its number of hard links, which tell a hard link of the remote config's
//! mirror from a file of its own.

use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};

/// The volume, the file's index on it, and its number of links, or `None` when it can't be read.
fn information(path: &Path) -> Option<(u32, u64, u32)> {
    let file = File::open(path).ok()?;
    // SAFETY: the structure holds only integers and times, for which all zeroes is a valid value.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: the handle is the open file's, which lives until the call returns, and `info` is a writable
    // structure of the size the call fills.
    let read = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) };
    (read != 0).then(|| {
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        (info.dwVolumeSerialNumber, index, info.nNumberOfLinks)
    })
}

/// Whether two paths are links to the same file.
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    match (information(a), information(b)) {
        (Some((volume_a, index_a, _)), Some((volume_b, index_b, _))) => volume_a == volume_b && index_a == index_b,
        _ => false,
    }
}

/// How many hard links the file has.
pub(crate) fn link_count(path: &Path) -> Option<u32> {
    information(path).map(|(_, _, links)| links)
}
