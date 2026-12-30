//! Install publication is supported only on macOS.
use std::process::ExitCode;

#[cfg(target_os = "macos")]
mod install_publish_macos;

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    install_publish_macos::run()
}

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    eprintln!("Fresh installation is supported only on macOS.");
    ExitCode::FAILURE
}
