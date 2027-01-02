//! Compile-only official release assertion, never packaged or executed.
#[path = "../crates/app/src/updater/activation.rs"]
mod activation;

const _: () = assert!(
    activation::production_install_enabled(),
    "Official signed publication requires the production updater policy to be enabled."
);

fn main() {}
