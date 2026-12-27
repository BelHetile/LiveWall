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

Both install paths stage and validate the app before replacing the old version. If LiveWall cannot quit cleanly,
installation stops. In a failed replacement, the old copy is restored; interruption by a power loss or SIGKILL
during the move may leave a recovery copy in a hidden `.LiveWall.install.*` directory under Applications.
If that occurs, inspect and recover `Previous.app` before removing the stale installer lock or retrying.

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

Safe, native CI checks on macOS (do not launch LiveWall or change the desktop):

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked --features livewall/test-support -- -D warnings
cargo test --locked --workspace --features livewall/test-support --lib --bins --test portable_core --test workshop_flow --test workshop_cli
cargo test --locked -p livewall --features test-support --tests --no-run
bash scripts/test-install.sh                       # fake bundles and mocks; no Applications writes
```

On Linux, use the portable protocol, parser, CLI and core suite:

```bash
cargo test --locked -p livewall-core-tests -p livewall-proto -p livewall-workshop -p lwctl
```

The opt-in end-to-end suites launch the real app and may change your desktop, hotkeys or other system state.
Run one test process at a time in a **disposable, logged-in macOS user account**, not regular CI or your
personal session. Quit any other LiveWall first. Generate local fixtures with `bash scripts/fixtures.sh` (FFmpeg);
the media suite also expects `yt-dlp` and `deno`. See [the native user QA matrix](QA_USER.md) for safety limits.

```bash
LW_E2E=1 cargo test --locked -p livewall --features test-support --test e2e_desktop -- --test-threads=1
LW_E2E=1 cargo test --locked -p livewall --features test-support --test e2e_hotkeys -- --test-threads=1
LW_E2E=1 cargo test --locked -p livewall --features test-support --test e2e_media -- --test-threads=1
LW_E2E=1 cargo test --locked -p livewall --features test-support --test e2e_ipc -- --test-threads=1
cargo test --locked -p livewall --features test-support --test e2e_ipc -- --ignored --test-threads=1
cargo test --locked -p livewall --features test-support --test e2e_wallpaper_tint -- --ignored --test-threads=1
cargo test --locked -p livewall --features test-support --test e2e_adaptive_fps -- --ignored --test-threads=1
```

Separate test data and socket paths do not isolate macOS desktop, login items, privacy settings, system audio
or global shortcuts. Do not use personal media or a real Steam account in automated runs. A compiled or skipped
E2E test is not a native runtime pass.

The scene crate can check itself against the wallpapers you have subscribed to. The test unpacks and draws every one
of them; it does nothing without these paths:

```bash
LW_WE_WORKSHOP=…/steamapps/workshop/content/431960 \
LW_WE_ASSETS=…/steamapps/common/wallpaper_engine/assets \
cargo test --release -p livewall-scene --test workshop
```

To run a development build without touching your own library:

```bash
LIVEWALL_DATA_DIR=/tmp/lw LIVEWALL_SOCKET=/tmp/lw.sock cargo run -p livewall --bin LiveWall
```

## Authorized pull requests

- Keep changes focused: one feature or fix per pull request.
- The safe native CI checks above must pass; GitHub Actions runs them on every pull request and release.
- Rust 2024 edition, `objc2` bindings for Apple frameworks; no Swift or Objective-C sources.
- No files from Wallpaper Engine or from Workshop wallpapers: shaders, textures, fonts and scripts are read from the
  user's own copy while the app runs.
- Interface text shown by the menu bar item and in messages goes through `resources/*.lproj`; add the Russian
  translation to `resources/ru.lproj/Localizable.strings`, and plural forms to `Localizable.stringsdict`.
- Mention user-visible changes in `CHANGELOG.md` under an *Unreleased* heading.

## Releasing (maintainers)

1. Bump `version` in `Cargo.toml` and move the *Unreleased* notes in `CHANGELOG.md` under a new heading, e.g.
   `## [2.1.0] - 2026-11-01`.
2. Tag and push (`git tag v2.1.0 && git push origin v2.1.0`), or run **Actions → Release → Run workflow** with
   the version.
3. GitHub Actions builds the app and publishes `LiveWall-macOS.zip`, `LiveWall.dmg` and `SHA256SUMS.txt`. The
   one-line installer always picks up the newest release.
