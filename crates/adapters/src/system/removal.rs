//! Removing hotswap itself at `uninstall`, the way `core` judges it was installed, and the `PATH` line or
//! entry the install script added with it.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use hotswap_core::output::install::{PathRemoval, ProgramRemoval};
use hotswap_core::setup::program::PROGRAM_FILE;
use hotswap_core::setup::removal::{self, BREW_UNINSTALL, Installation};

use crate::Env;

/// The running program, and how it was installed.
#[derive(Debug, Clone)]
pub struct InstalledProgram {
    /// The running program's own path, with every link resolved.
    pub running: PathBuf,
    /// Where the install script puts it, as the script names it.
    pub script_path: PathBuf,
    pub installation: Installation,
}

/// Finds the running program and how it was installed.
///
/// # Errors
///
/// Returns an error when the OS can't say where the running program is.
pub fn installed_program(env: &Env) -> io::Result<InstalledProgram> {
    let running = std::env::current_exe()?.canonicalize()?;
    let script_path = removal::script_path(&env.home, &local_app_data(env));
    // Only the folder's links are resolved: a link at the script's path leads to a program elsewhere.
    let resolved = script_path
        .parent()
        .and_then(|folder| folder.canonicalize().ok())
        .map_or_else(|| script_path.clone(), |folder| folder.join(PROGRAM_FILE));
    Ok(InstalledProgram {
        installation: removal::installation(&running, &resolved),
        running,
        script_path,
    })
}

#[cfg(windows)]
fn local_app_data(env: &Env) -> PathBuf {
    crate::env::local_app_data(&env.home)
}

/// Only Windows keeps programs there.
#[cfg(not(windows))]
fn local_app_data(env: &Env) -> PathBuf {
    env.home.clone()
}

/// `path` as shown to the person: from `~`, and on Windows without the `\\?\` that a resolved path starts
/// with.
pub fn shown(env: &Env, path: &Path) -> String {
    let text = path.display().to_string();
    let plain = match text.strip_prefix(VERBATIM_PREFIX) {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    };
    env.tilde(&plain)
}

/// What Windows puts before a path it resolved, to mark it as taken literally.
const VERBATIM_PREFIX: &str = r"\\?\";

/// Removes the program with the `brew` of the Homebrew that installed it.
pub fn remove_with_homebrew(prefix: &Path) -> ProgramRemoval {
    let output = Command::new(removal::brew(prefix))
        .args(BREW_UNINSTALL)
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => ProgramRemoval::Homebrew,
        Ok(output) => {
            let said = String::from_utf8_lossy(&output.stderr);
            let reason = said
                .lines()
                .map(str::trim)
                .rfind(|line| !line.is_empty())
                .map_or_else(|| output.status.to_string(), str::to_owned);
            ProgramRemoval::HomebrewFailed(reason)
        }
        Err(error) => ProgramRemoval::HomebrewFailed(error.to_string()),
    }
}

/// Deletes the program at the install script's path. The running program keeps running from the open file.
#[cfg(not(windows))]
pub fn remove_script_copy(env: &Env, program: &InstalledProgram) -> ProgramRemoval {
    let path = shown(env, &program.script_path);
    match std::fs::remove_file(&program.script_path) {
        Ok(()) => ProgramRemoval::Removed(path),
        Err(error) => ProgramRemoval::Failed {
            path,
            reason: error.to_string(),
        },
    }
}

/// Removes the install script's folder. Windows can't delete a running program, but can rename it, so the
/// program moves aside, everything else in the folder goes now, and a hidden PowerShell that outlives this
/// process removes the rest once it exits. When that can't start, Windows removes them at the next restart.
#[cfg(windows)]
pub fn remove_script_copy(env: &Env, program: &InstalledProgram) -> ProgramRemoval {
    let Some(folder) = program.script_path.parent() else {
        return ProgramRemoval::Failed {
            path: shown(env, &program.script_path),
            reason: String::from("it has no folder"),
        };
    };
    let shown_folder = shown(env, folder);
    let aside = folder.join(removal::moved_aside(std::process::id()));
    if let Err(error) = std::fs::rename(&program.script_path, &aside) {
        return ProgramRemoval::Failed {
            path: shown(env, &program.script_path),
            reason: error.to_string(),
        };
    }
    // What can't go now, such as a file another hotswap process still holds, the folder keeps; the removal
    // after exit leaves a folder that isn't empty.
    if let Ok(entries) = std::fs::read_dir(folder) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path == aside || path.extension().is_some_and(|extension| extension == "old") {
                continue;
            }
            let _ = if path.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
        }
    }
    if after_exit(&removal::removal_after_exit(std::process::id(), folder)).is_ok() {
        return ProgramRemoval::AtExit(shown_folder);
    }
    match windows::delete_at_restart(&[&aside, folder]) {
        Ok(()) => ProgramRemoval::AtRestart(shown_folder),
        Err(error) => ProgramRemoval::Failed {
            path: shown_folder,
            reason: error.to_string(),
        },
    }
}

/// Runs `script` in a hidden PowerShell of its own, which outlives this process. It holds none of this
/// process's handles, so whoever reads this command's output sees the end of it when the command exits.
#[cfg(windows)]
fn after_exit(script: &str) -> io::Result<()> {
    use std::os::windows::process::CommandExt;

    /// `CREATE_NO_WINDOW` and `CREATE_NEW_PROCESS_GROUP`: no window, and a Ctrl-C meant for this command
    /// doesn't reach it.
    const FLAGS: u32 = 0x0800_0000 | 0x0000_0200;
    let powershell = std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("powershell.exe"));
    crate::detach::keep_standard_handles();
    Command::new(powershell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        // The install folder can't be deleted while it is a process's working folder.
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(FLAGS)
        .spawn()
        .map(|_| ())
}

/// Removes the install script's `PATH` line from each shell startup file that has it, rewriting each file
/// in place, so a linked startup file stays linked; fish's file, which holds only the line, goes.
#[cfg(not(windows))]
pub fn remove_path_line(env: &Env) -> Vec<PathRemoval> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    remove_path_line_from(env, var("ZDOTDIR").as_deref(), var("XDG_CONFIG_HOME").as_deref())
}

/// The same, with zsh's folder and the config folder given.
#[cfg(not(windows))]
fn remove_path_line_from(env: &Env, zdotdir: Option<&Path>, config: Option<&Path>) -> Vec<PathRemoval> {
    let mut removals = Vec::new();
    for file in removal::startup_files(&env.home, zdotdir, config) {
        let shown = env.tilde(&file.path);
        let text = match std::fs::read_to_string(&file.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                removals.push(PathRemoval::Failed {
                    place: shown,
                    reason: error.to_string(),
                });
                continue;
            }
        };
        let Some(kept) = removal::without_path_line(&text) else {
            continue;
        };
        let (done, removed) = if file.whole {
            (std::fs::remove_file(&file.path), PathRemoval::File(shown.clone()))
        } else {
            (std::fs::write(&file.path, kept), PathRemoval::Line(shown.clone()))
        };
        removals.push(match done {
            Ok(()) => removed,
            Err(error) => PathRemoval::Failed {
                place: shown,
                reason: error.to_string(),
            },
        });
    }
    removals
}

/// Takes the install script's folder off the user's `Path`.
#[cfg(windows)]
pub fn remove_path_line(env: &Env) -> Vec<PathRemoval> {
    let Some(folder) = removal::script_path(&env.home, &local_app_data(env))
        .parent()
        .map(Path::to_path_buf)
    else {
        return Vec::new();
    };
    let shown = folder.display().to_string();
    match windows::remove_from_user_path(&shown) {
        Ok(true) => vec![PathRemoval::UserPath(shown)],
        Ok(false) => Vec::new(),
        Err(error) => vec![PathRemoval::Failed {
            place: String::from("your Path"),
            reason: error.to_string(),
        }],
    }
}

/// The calls into Windows: the user's `Path` in the registry, and removal at the next restart.
#[cfg(windows)]
mod windows {
    use std::ffi::OsStr;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use hotswap_core::setup::removal;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
        RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };

    /// The user's environment variables, under `HKEY_CURRENT_USER`.
    const ENVIRONMENT_KEY: &str = "Environment";
    /// The variable that lists the folders programs are found in, as the registry names it.
    const PATH_VALUE: &str = "Path";
    /// How long, in milliseconds, each program may take to hear that the environment changed.
    const BROADCAST_TIMEOUT_MS: u32 = 5000;

    /// `text` as a null-terminated UTF-16 string.
    fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
        text.as_ref().encode_wide().chain(std::iter::once(0)).collect()
    }

    fn error(code: u32) -> io::Error {
        io::Error::from_raw_os_error(code.cast_signed())
    }

    /// Takes `folder` off the user's `Path`, read and written unexpanded so the other entries stay as
    /// written, and tells running programs, so terminals opened from now on see the change. Returns whether
    /// it was there.
    pub(super) fn remove_from_user_path(folder: &str) -> io::Result<bool> {
        let mut key: HKEY = std::ptr::null_mut();
        let name = wide(ENVIRONMENT_KEY);
        // SAFETY: the name is null-terminated, and `key` receives the opened key.
        let opened = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                name.as_ptr(),
                0,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                &raw mut key,
            )
        };
        if opened != ERROR_SUCCESS {
            return Err(error(opened));
        }
        let result = edit_path(key, folder);
        // SAFETY: the key was opened above and isn't used after this.
        unsafe { RegCloseKey(key) };
        let changed = result?;
        if changed {
            let area = wide(ENVIRONMENT_KEY);
            let mut answer = 0_usize;
            // SAFETY: the area name is null-terminated and outlives the call, which waits at most the timeout.
            unsafe {
                SendMessageTimeoutW(
                    HWND_BROADCAST,
                    WM_SETTINGCHANGE,
                    0,
                    area.as_ptr() as isize,
                    SMTO_ABORTIFHUNG,
                    BROADCAST_TIMEOUT_MS,
                    &raw mut answer,
                )
            };
        }
        Ok(changed)
    }

    fn edit_path(key: HKEY, folder: &str) -> io::Result<bool> {
        let name = wide(PATH_VALUE);
        let mut kind: REG_VALUE_TYPE = 0;
        let mut size = 0_u32;
        // SAFETY: the name is null-terminated; with no buffer, the call only reports the type and size.
        let asked = unsafe {
            RegQueryValueExW(
                key,
                name.as_ptr(),
                std::ptr::null(),
                &raw mut kind,
                std::ptr::null_mut(),
                &raw mut size,
            )
        };
        if asked == ERROR_FILE_NOT_FOUND {
            return Ok(false);
        }
        if asked != ERROR_SUCCESS {
            return Err(error(asked));
        }
        if kind != REG_SZ && kind != REG_EXPAND_SZ {
            return Ok(false);
        }
        let mut buffer = vec![0_u16; (size as usize).div_ceil(size_of::<u16>())];
        let mut length = u32::try_from(buffer.len() * size_of::<u16>()).map_err(io::Error::other)?;
        // SAFETY: the buffer holds `length` bytes, and the call writes at most that many.
        let read = unsafe {
            RegQueryValueExW(
                key,
                name.as_ptr(),
                std::ptr::null(),
                &raw mut kind,
                buffer.as_mut_ptr().cast(),
                &raw mut length,
            )
        };
        if read != ERROR_SUCCESS {
            return Err(error(read));
        }
        buffer.truncate(length as usize / size_of::<u16>());
        while buffer.last() == Some(&0) {
            buffer.pop();
        }
        let value = String::from_utf16_lossy(&buffer);
        let Some(kept) = removal::user_path_without(&value, folder, |name| std::env::var(name).ok()) else {
            return Ok(false);
        };
        let data = wide(&kept);
        let bytes = u32::try_from(data.len() * size_of::<u16>()).map_err(io::Error::other)?;
        // SAFETY: the data is null-terminated and `bytes` long, and the name is null-terminated.
        let written = unsafe { RegSetValueExW(key, name.as_ptr(), 0, kind, data.as_ptr().cast(), bytes) };
        if written != ERROR_SUCCESS {
            return Err(error(written));
        }
        Ok(true)
    }

    /// Asks Windows to delete each path, in order, the next time it starts. Windows allows this only to an
    /// administrator.
    pub(super) fn delete_at_restart(paths: &[&Path]) -> io::Result<()> {
        for path in paths {
            let name = wide(path);
            // SAFETY: the name is null-terminated; no new name means delete.
            let done = unsafe { MoveFileExW(name.as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
            if done == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn the_path_line_goes_from_each_startup_file_and_fishs_file_goes_whole() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env::under(dir.path());
        let bashrc = dir.path().join(".bashrc");
        let marked = "export PATH=\"$HOME/.local/bin:$PATH\" # added by the hotswap installer\n";
        fs::write(&bashrc, format!("alias ll='ls -l'\n\n{marked}")).unwrap();
        fs::write(dir.path().join(".profile"), "export EDITOR=vi\n").unwrap();
        let real = dir.path().join("dotfiles-zshrc");
        fs::write(&real, format!("setopt autocd\n\n{marked}")).unwrap();
        std::os::unix::fs::symlink(&real, dir.path().join(".zshrc")).unwrap();
        let fish = dir.path().join(".config/fish/conf.d/hotswap.fish");
        fs::create_dir_all(fish.parent().unwrap()).unwrap();
        fs::write(
            &fish,
            "fish_add_path --global --path \"x\" # added by the hotswap installer\n",
        )
        .unwrap();

        let removed = remove_path_line_from(&env, None, None);

        assert_eq!(
            removed,
            [
                PathRemoval::Line(String::from("~/.bashrc")),
                PathRemoval::Line(String::from("~/.zshrc")),
                PathRemoval::File(String::from("~/.config/fish/conf.d/hotswap.fish")),
            ]
        );
        assert_eq!(fs::read_to_string(&bashrc).unwrap(), "alias ll='ls -l'\n");
        assert_eq!(fs::read_to_string(&real).unwrap(), "setopt autocd\n");
        assert!(
            fs::symlink_metadata(dir.path().join(".zshrc"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(dir.path().join(".profile")).unwrap(),
            "export EDITOR=vi\n"
        );
        assert!(!fish.exists());
        assert_eq!(remove_path_line_from(&env, None, None), []);
    }

    #[test]
    fn a_homebrew_that_fails_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let brew = bin.join("brew");
        fs::write(&brew, "#!/bin/sh\necho \"Error: No such keg: $2\" >&2\nexit 1\n").unwrap();
        fs::set_permissions(&brew, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

        assert_eq!(
            remove_with_homebrew(dir.path()),
            ProgramRemoval::HomebrewFailed(String::from("Error: No such keg: hotswap"))
        );
    }
}
