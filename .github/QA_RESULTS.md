# QA evidence: Workshop and wallpaper tint

Branch: `feat/workshop-liquid-glass-qa`. Verified on 2026-12-27 UTC, on Windows x86-64, using Rust/Cargo 1.97.1 and the repository lockfile. No connected Mac or authenticated test Steam account was available.

## Executed: 278 Rust tests

| Binary/suite | Passed | What this exercises |
| --- | ---: | --- |
| `livewall-core-tests` | 99 | The actual app modules for settings, persistence, geometry, playback rules, hotkeys, background jobs and localization. Includes migration, reversible tint selection, failed-patch atomicity and real save/reload in a temp directory. |
| `livewall-proto` | 20 | IPC requests, framing and old/new wire formats. |
| `livewall-workshop` unit tests | 17 | Search encoding and parsing, filters, author metadata, public details, account data and helper behavior. |
| `workshop_flow` integration | 4 | Old clients/cached pages; 40 filter combinations; SSR author mapping through IPC serialization to the UI model; detail filtering and bounded Unicode descriptions. |
| `livewall-scene` library | 138 | Scene parsing, shaders and transforms, textures, animation, scripting and rendering logic. This is not a hardware performance measurement or proof of the macOS Metal path. |

No reported failures or ignored tests in the five suites above. Empty doctest sets are not counted. Reproduce the two runs with:

```sh
cargo test --locked -p livewall-core-tests -p livewall-proto -p livewall-workshop
cargo test --locked -p livewall-scene --lib
```

The Windows run used an isolated GNU Rust toolchain, temporary Cargo/target caches, and Zig 0.15.2 for native C dependencies. The final runs added `--offline` after fetching locked dependencies. The configured Rust `-C dlltool=...` used the toolchain's GNU dlltool with Zig as its assembler. Scene tests used `CC_x86_64_pc_windows_gnu`/`AR_x86_64_pc_windows_gnu` wrappers for `zig cc -target x86_64-windows-gnu`/`zig ar`, `CRATE_CC_NO_DEFAULTS=1` and `CFLAGS_x86_64_pc_windows_gnu=-fno-sanitize=undefined` (no separate Zig sanitizer runtime linked). None of these overrides is required by the production build.

## Passed: compile-time checks

```sh
cargo fmt --all --check
cargo check --locked --target aarch64-apple-darwin --workspace --all-targets --features livewall/test-support
cargo clippy --locked --workspace --all-targets --target aarch64-apple-darwin --features livewall/test-support --no-deps -- -D warnings
git diff --check
```

The Apple Silicon checks used the actual Rust target, including the CLI and all macOS integration-test targets. On Windows the check-only environment used `CC_aarch64_apple_darwin`/`AR_aarch64_apple_darwin` wrappers for `zig cc -target aarch64-macos`/`zig ar`, `CRATE_CC_NO_DEFAULTS=1`, and `DOCS_RS=1`. The last flag is the `tracing-oslog` crate's supported way to skip the C wrapper that needs Xcode logging headers. These were **type and lint checks**, not a linked app, a macOS test run, or a signed app bundle.

## Public service and UI checks

- A read-only live Workshop smoke test fetched page 2 with Scene, Nature, Everyone and Updated selected: 30 results; a selected item's creator, dates and direct detail lookup were checked. No Steam account or subscription was changed.
- The supplied HTML design reference was exercised in an isolated Chrome session: 90 screen/theme combinations, 28 settings navigation actions, 186 toggles, 548 selection assertions, 66 slider movements and 12 keyboard transitions. These are **prototype checks**, not clicks on the native AppKit application.

## Still requires macOS

Build and launch the app on a logged-in Apple Silicon Mac, ideally macOS 26+ to exercise Liquid Glass. Follow [the native user QA matrix](QA_USER.md). Verify real clicks, multi-display behavior, visual tint changes, two-way subscription changes using a consenting test account on Steam, and measure CPU, memory and frame times there. LiveWall hands subscription management to the official Steam item page; a LiveWall download is not a Steam subscription.

The new `workshop_cli` tests execute the actual CLI against a disposable Unix socket in Unix CI; the native CLI tests were type-checked but not executed on this Windows host. The new tint restart test and existing GUI/IPC/media/hotkey E2E tests were also type-checked but **not run here**. GitHub CI was configured, not dispatched. On a disposable native session run, for example:

```sh
cargo test --locked -p lwctl --test workshop_cli
cargo test --locked -p livewall --test e2e_wallpaper_tint -- --ignored --test-threads=1
```
