#![cfg(all(unix, not(target_os = "macos")))]

use std::fs;
use std::process::{Command, Output};

fn run_without_profile(binary: &str, args: &[&str]) -> Output {
    let root = tempfile::tempdir().unwrap();
    let sentinel = root.path().join("sentinel");
    fs::write(&sentinel, b"preserve").unwrap();
    let result =
        Command::new(binary).args(args).env_clear().env("HOME", root.path()).current_dir(root.path()).output().unwrap();
    assert_eq!(fs::read(&sentinel).unwrap(), b"preserve");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    result
}

#[test]
fn unsupported_publication_refuses_without_installing() {
    for args in [&[][..], &["--force"][..]] {
        let result = run_without_profile(env!("CARGO_BIN_EXE_lwinstall-publish"), args);
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert_eq!(result.stderr, b"Fresh installation is supported only on macOS.\n");
    }
}

#[test]
fn unsupported_manual_install_state_refuses_without_ipc() {
    let result = run_without_profile(env!("CARGO_BIN_EXE_lwctl"), &["manual-install-state"]);
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(result.stdout, b"UNKNOWN_REQUIRES_REVIEW\n");
    assert!(result.stderr.is_empty());
}
