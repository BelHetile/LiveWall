# Native Sparkle updater QA (Apple Silicon)

## Reproduction

The test-support example `crates/app/examples/updater_qa_host.rs` invokes the same native updater controller bridge as the product, without creating any LiveWall engine, wallpaper, socket, library, login item or global hotkey. It has a unique QA bundle identifier and refuses launch outside its disposable test bundle and state directory. `scripts/qa-sparkle.sh --help` describes the cases and cleanup.

```sh
cargo build --locked --release -p livewall --features test-support --example updater_qa_host
scripts/qa-sparkle.sh --dry-run target/release/examples/updater_qa_host /path/to/Sparkle-2.11.2.tar.xz
scripts/qa-sparkle.sh --serve valid target/release/examples/updater_qa_host /path/to/Sparkle-2.11.2.tar.xz
```

Use the official pinned Sparkle distribution, not a third-party binary. The harness verifies its SHA-256, license, version, architecture and signature, creates a fresh owner-only temporary root, embeds the signed framework, creates ephemeral Ed25519 keys without the login keychain, signs the synthetic ZIP and appcast using official `sign_update`, and serves only these two files by numeric loopback. Private fixture keys are erased before launch. The regular production configuration cannot point to this feed. No system trust, accessibility, power or network settings are changed. Tests require an available unlocked console; do not wake or unlock it. The actual installed app may remain running unchanged. Do not start the full LiveWall test-support app for an updater install/relaunch demonstration: a relaunched full app can lose process-local profile overrides.

On the native host, click Check for Updates, follow the case-specific native UI, Quit QA normally and press Enter in the terminal. The harness has a 240-second interaction limit, verifies final bundle identity/state/signature, stops the local responder and removes only its private root and exact per-run app data. If a host/helper is still running or uncertain, retain the fixture rather than remove files mid-install. Dialog content is a manual observation, not inferred from a process exit.

## Actual completed runs

Apple Silicon MacBook Pro, macOS native AppKit, official Sparkle 2.11.1, owner-only test root, unique host identity for each run. App build numbers 9001 and 9002 are synthetic, not LiveWall release versions. Real LiveWall v2.3.0 process remained running with its installed binary SHA-256 unchanged throughout; no production profile was read or modified. `cargo build --offline --locked --release -p livewall --features test-support --example updater_qa_host`, harness `bash -n` and `--dry-run` passed.

| Native scenario | Actual observation | Result |
|---|---|---|
| Correct signed appcast and archive | Software Update offered 9.0.2 from 9.0.1. Install Update downloaded ZIP. Ready to Install → Install and Relaunch replaced only the disposable host; new PID 28308 (old 28098), window build 9002, deep strict signature valid. | PASS |
| Check current after install | Native alert: “You’re up to date!” (9.0.2). No additional archive fetched. | PASS |
| Automatic-check opt-in | QA toggle reported true, then false. No automatic install. Restart persistence of the enabled preference not measured in this run. | PASS, toggle only |
| Altered archive (correctly signed feed) | Native error: “The update is improperly signed and could not be validated.” Cancel returned build 9001; Info.plist hash and marker unchanged, no relaunch. | PASS |
| Skip offered version | Sparkle “Skip This Version” returned build 9001; no `/update.zip` request. Info.plist and marker unchanged, no relaunch. | PASS |
| Correctly signed feed with wrong bundle ID | “An error occurred while parsing the update feed.” No archive requested; unchanged build 9001, Info.plist and marker. | PASS |

Every completed trial had HTTP appcast 200; only accepted and tampered-install attempts downloaded a ZIP (HTTP 200). Final strict bundle verification passed. Synthetic persistent marker SHA-256 `40d9b386e0e1f9ce9094cb228ded3b86346f3883d9ec0bac1c46aacb9506f2ca` was identical before/after all four trials. All QA processes quit and generated temporary fixtures and exact unique QA preference/HTTP/WebKit caches were removed. The harness's final assertion and cache-cleanup hardening was syntax/dry-run checked after the actual trials; it did not alter the already-observed native UI evidence.

Other harness cases are prepared, not counted as actual GUI runs: wrong-key archive, unsigned archive, tampered signed appcast, downgrade, current-version standalone, and local HTTP 503. The signing/appcast deterministic suite separately tests integrity/configuration assumptions. Runtime automation toggle restart persistence, UI check-busy/retry, and CPU/RSS/watts measurements were not performed; user approval latency made additional native trials impractical. No claims are made about production signing key, external delivery, full LiveWall self-upgrade, overnight battery use, or Gatekeeper/notarization. Test host update is intentionally separate from production bundle wiring and full app tests.
