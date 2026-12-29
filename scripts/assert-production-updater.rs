//! Compile-only official release assertion, never packaged or executed.
#[path = "../crates/app/src/updater/activation.rs"]
mod activation;

const _: () = assert!(
    activation::production_install_enabled(),
    "Official signed publication requires independently verified production updater activation. No release may be published."
);

fn main() {}
