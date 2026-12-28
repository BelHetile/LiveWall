//! Non-production, fail-closed staging preflight. It cannot start the product.

use std::process::ExitCode;

fn main() -> ExitCode {
    // Keep an explicit binary marker, independent of the bundle's metadata.
    eprintln!("{}", livewall::staging::BINARY_MARKER);
    match livewall::staging::validate_current_bundle() {
        Ok(_) => eprintln!("Staging isolation preflight passed. Product startup remains disabled."),
        Err(error) => eprintln!("Staging isolation preflight refused: {error}"),
    }
    // Never call product startup, create a socket, initialize the AppKit
    // application, open Sparkle, run sound detection or register an observer.
    ExitCode::FAILURE
}
