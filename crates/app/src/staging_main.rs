//! Separate compile-time staging entry; no production profile or fallback.
mod startup;

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("{}", livewall::staging::BINARY_MARKER);
    let profile = match livewall::staging::validate_current_bundle().and_then(livewall::staging::activate) {
        Ok(profile) => profile,
        Err(error) => {
            eprintln!("Staging isolation preflight refused: {error}");
            return ExitCode::FAILURE;
        }
    };
    // This startup variant requires the real guarded staging App/control and
    // inert platform adapters. There is no call to production detection,
    // sound helper, external open-URL AppleEvent or ordinary updater startup.
    startup::run(&startup::Mode::Staging(profile))
}
