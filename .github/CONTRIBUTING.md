# Contributing to LiveWall

Bug reports and ideas are welcome. PolyForm Strict does not grant permission to modify or distribute the project; obtain separate permission from the copyright holders before preparing or submitting modifications if not already authorized under an existing license.

## Reporting a bug

Open an [issue](https://github.com/BelHetile/LiveWall/issues/new/choose) and include:

- your macOS version and Mac model,
- the LiveWall version (LiveWall → About LiveWall),
- what you did, what you expected and what happened,
- for a specific wallpaper: its format (mp4/mov/webm/gif/…) and, if possible, a link to it,
- optionally the log: `log show --last 10m --predicate 'subsystem == "io.github.belhetile.livewall"'`.

## Building

You need an Apple Silicon Mac with macOS 15 or newer, the Command Line Tools (`xcode-select --install`) and
[rustup](https://rustup.rs). `rust-toolchain.toml` pins the Rust version; rustup installs it on the first build.

```bash
./scripts/build.sh             # build/LiveWall.app
./scripts/build.sh --install   # also copy to /Applications and launch
```

Both ways of installing check the app before they replace the old version. If an installation was interrupted, run it
again. If it names a folder it cannot sort out, keep that folder: the previous copy may be in it.

The workspace has six crates:

- `crates/app` — the app (`LiveWall`): wallpaper engine, library window, menu bar item, IPC server.
- `crates/scene` — Wallpaper Engine scenes: packages, textures, the shader translator (GLSL to WGSL), particles,
  puppets, scripts and the `wgpu` renderer; and `page/shim.js`, which gives web wallpapers what they expect from
  Wallpaper Engine. It runs on any system `wgpu` supports.
- `crates/workshop` — Workshop search and what LiveWall reads from DepotDownloader. No network code of its own.
- `crates/ctl` — `lwctl`, the command-line client.
- `crates/proto` — the IPC types shared by the app and `lwctl`.
- `crates/qa` — portable core regression tests for app modules that do not need AppKit.

## Tests

Portable checks do not launch the app. Use `--locked` everywhere; CI records `LIVEWALL_QA_SEED` so generated cases can
be replayed. A compiled or skipped native test is not a runtime pass.

```bash
cargo fmt --all --check
cargo test --locked -p livewall-core-tests -p livewall-proto -p livewall-workshop -p lwctl -- --test-threads=1
python3 -B scripts/e2e-contract-test.py -v
```

The full portable command requires Unix sockets (including the CLI integration test); a Windows cross-target Clippy
pass only typechecks the macOS code. On an Apple Silicon Mac, also run:

```bash
cargo clippy --workspace --all-targets --locked --features livewall/test-support -- -D warnings
cargo test --workspace --locked --features livewall/test-support --lib --bins --test portable_core --test workshop_flow --test workshop_cli
cargo test --locked -p livewall-scene --test format_variants
bash scripts/test-install.sh
bash scripts/test-sparkle.sh
```

**Desktop gate.** Build runs the actual installed release in a fresh logged-in macOS 15 and 26 runner. The app has its
ordinary bundle, data directory and socket. For each fixture the test requires the expected current ID, a ready active
window and the expected pixels in the OS capture, including after relaunch. A second Space has to be created and
observed; a gray-ramp video distinguishes continuing from restarting. Refused capture, a missing session or a missing
fixture fails the gate. This is not a test of a physical second monitor, independent Lock Screen or battery life.

Reproduce on a fresh disposable logged-in Mac **only** (the script refuses existing LiveWall installs, preferences or
profiles). It uses the real desktop, creates a Space, installs into Applications, captures the screen and leaves the
disposable evidence in place. Never use your personal login. It needs FFmpeg and macOS Screen Recording and
Accessibility permissions for the runner. Do not weaken the assertions to accommodate an unprovisioned runner.

```bash
python3 scripts/e2e-desktop.py --disposable-mac desktop
```

The four native Rust suites run separately and sequentially on fresh runners. They exercise IPC, real window state,
media and hotkeys. A temporary app profile does not isolate global shortcuts, playback, login items or desktop
pictures. In a separate disposable logged-in session with no other LiveWall:

```bash
bash scripts/fixtures.sh
for suite in e2e_desktop e2e_hotkeys e2e_ipc e2e_media; do
  LW_E2E=1 cargo test --locked -p livewall --features test-support --test "$suite" -- --include-ignored --test-threads=1
done
```

**Scheduled upgrade matrix.** Each case gets a separate fresh Mac. The published v2.3.0/107 archive is checked
against its tagged checksum and installed executable identity. Exercise normal quit, killed process, active video,
empty, damaged and linked profiles. Valid item IDs and the active wallpaper survive; corrupt manifests are retained
for recovery, not silently counted as recovered records. The test only interrupts its identified disposable process.
For local reproduction, supply an already verified unpacked release and one case:

```bash
python3 scripts/e2e-desktop.py --disposable-mac upgrade --old-app /absolute/path/LiveWall.app --case video
```

**In-app updates.** The scheduled matrix builds full-product staging with disposable signatures and an exact loopback
feed, and operates the normal Sparkle controls (success, Command-Q, process interruption, damaged body, dropped
download). It verifies the installed executable, retained library/media, real restart where required, and a subsequent
mutation. No production key, system trust changes or update-gate override. The staging renderer is inert: visual
playback **across a production update** is a separate release check; passing the ordinary desktop suite cannot prove it.
The private staging directories are not uploaded. Ordinary and scheduled workflows have bounded time; release jobs
do not restore build caches or include test fixtures in the app.

**Bounds and comparisons.** The portable artwork suite checks per-refresh work and retention against the production
batch/demand caps, independent of CPU speed. It measures projected row lookups, not file-system probes or CPU time.
The seeded format tests exercise bounded inputs; they do not prove all parsers or allocations are safe for arbitrary
input. For comparisons use the existing native benchmark guards, the same Mac, OS, power source, display settings,
synthetic media and cold/warm conditions. Run once from each revision with its own signed build, then compare:

```bash
python3 scripts/e2e-performance.py --measure /absolute/new-before.tsv
# In the second checkout with its own build and the same benchmark protocol:
python3 scripts/e2e-performance.py --measure /absolute/new-after.tsv
python3 scripts/e2e-performance.py --compare /absolute/new-before.tsv /absolute/new-after.tsv
```

The comparison reports median process CPU and RSS plus whole-machine battery discharge watts if exposed, never watts
attributed solely to LiveWall. No change of power settings or privilege elevation. Charging/AC, incomplete and mixed
states are not used to invent energy deltas. For manual, privacy and system-state coverage see [native QA](QA_USER.md).

## Authorized pull requests

- Keep changes focused: one feature or fix per pull request.
- The safe native CI checks above must pass; GitHub Actions runs them on every pull request and release.
- Rust 2024 edition, `objc2` bindings for Apple frameworks. Objective-C only where there are no bindings
  (`platform/display_snapshot.m`); no Swift in the app.
- No files from Wallpaper Engine or from Workshop wallpapers: shaders, textures, fonts and scripts are read from the
  user's own copy while the app runs.
- Interface text shown by the menu bar item and in messages goes through `resources/*.lproj`; add the Russian
  translation to `resources/ru.lproj/Localizable.strings`, and plural forms to `Localizable.stringsdict`.
- Mention user-visible changes in `CHANGELOG.md` under an *Unreleased* heading.

## Releasing (maintainers)

1. Bump `version` in `Cargo.toml` and `Cargo.lock`, and move the *Unreleased* notes in `CHANGELOG.md` under a new
   heading, e.g. `## [2.1.0] - 2026-11-01`.
2. Push that to `main` and wait for the **Build** checks. A release tag can never be moved or deleted, so nothing may be
   left to fix. **Actions → Release → Run workflow** without a version makes a test build of any branch.
3. Tag that commit and push the tag: `git tag v2.1.0 && git push origin v2.1.0`.
4. Approve the job that signs the update (environment `sparkle-release`). GitHub Actions then publishes
   `LiveWall-macOS.zip`, `LiveWall.dmg`, `SHA256SUMS.txt` and `appcast.xml`, where the app looks for updates. If GitHub
   had no Mac for one of the jobs, use **Re-run all jobs**: files of an earlier attempt are not accepted.

The one-line installer always picks up the newest release. Keys, protections and checks are described in
[Signed in-app updates](SPARKLE_RELEASE.md).
