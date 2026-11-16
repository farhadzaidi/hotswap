//! The live sandbox: the real hotswap in a throwaway home, with fake services and stand-in apps.

#[cfg(unix)]
fn main() -> std::process::ExitCode {
    hotswap_sandbox::live::main()
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    eprintln!("sandbox: the live sandbox runs on macOS and Linux only");
    std::process::ExitCode::FAILURE
}
