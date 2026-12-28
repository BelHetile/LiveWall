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

## Initial Windows-only limitations

Build and launch the app on a logged-in Apple Silicon Mac, ideally macOS 26+ to exercise Liquid Glass. Follow [the native user QA matrix](QA_USER.md). Verify real clicks, multi-display behavior, visual tint changes, two-way subscription changes using a consenting test account on Steam, and measure CPU, memory and frame times there. LiveWall hands subscription management to the official Steam item page; a LiveWall download is not a Steam subscription.

The new `workshop_cli` tests execute the actual CLI against a disposable Unix socket in Unix CI; the native CLI tests were type-checked but not executed on this Windows host. The new tint restart test and existing GUI/IPC/media/hotkey E2E tests were also type-checked but **not run here**. GitHub CI was configured, not dispatched. On a disposable native session run, for example:

```sh
cargo test --locked -p lwctl --test workshop_cli
cargo test --locked -p livewall --test e2e_wallpaper_tint -- --ignored --test-threads=1
```

## Native Mac follow-up (2026-12-27 UTC)

Tested exact source commit `0125a1e9e1c2cb98777ffe3c1d5852f1efe72aaa` in a separate checkout on Apple Silicon macOS 27.2.1, with SDK 27.2, Apple Clang 21 and Rust/Cargo 1.97.1. The installed LiveWall application and its user data were not replaced; the native tests used disposable files and the isolated checkout. The prior Windows-only limitations above no longer apply to native build, linked unit tests, hardware media smoke or native CLI integration.

### Build and compile checks: passed

- `cargo fmt --all --check`: passed.
- `scripts/build.sh` (without `--install`): passed in 53.74 s of release compilation. Produced an arm64 Mach-O executable in the local test `build/LiveWall.app` (`LiveWall` ~11 MiB, `lwctl` ~1 MiB); ad-hoc signing and `codesign --verify --strict build/LiveWall.app` passed. No app installation.
- `cargo clippy --workspace --all-targets --locked --features livewall/test-support --no-deps -- -D warnings`: passed natively (not a cross-check).
- `cargo test --locked -p livewall --features test-support --tests --no-run`: linked all five native E2E test executables (desktop, hotkeys, IPC, media, wallpaper tint). Linking alone does not count as an E2E pass.

The Mac's initial sparse Cargo index request stalled. Cached **public crates.io dependencies only** were copied into a fresh isolated Cargo home; the archive digest and all 204 crate SHA-256 checksums were independently checked against this commit's Cargo.lock. The successful compilation/tests used locked offline dependencies, native Rust/Clang, and no cross-compile overrides.

### First native test executions: 580 passed, 0 failed

```sh
cargo test --locked --workspace --features livewall/test-support --lib --bins \
  --test portable_core --test workshop_flow --test workshop_cli \
  --no-fail-fast -- --test-threads=1
```

| Native test suite | Passed |
| --- | ---: |
| App library | 296 |
| Portable core runner | 99 |
| IPC protocol library | 20 |
| Scene library | 138 |
| Workshop library | 17 |
| Workshop flow integration | 4 |
| CLI unit tests | 3 |
| Actual CLI/Unix socket integration | 2 |
| **First-run subtotal** | **579** |

One automatically ignored hardware media test was subsequently explicitly exercised. Ten synthetic media fixtures were generated successfully by `scripts/fixtures.sh` using FFmpeg 9.0.2 (including 4K HEVC, AV1, H.264, VP9, GIF and deliberate corrupt inputs). The previously ignored test passed on the Mac (1.97 s; it includes VideoToolbox/FFmpeg hardware transcoding):

```sh
cargo test --locked -p livewall --features test-support --lib \
  media::apple::tests::smoke_apple_transcodes -- --ignored --test-threads=1 --nocapture
```

The 580 count is **test executions**, not unique cases: the portable runner intentionally reuses app-library modules. No failures or unexecuted ignored tests remain in the suites counted here. The native CLI tests really launched lwctl against a disposable Unix socket. Unit tests included the Workshop UI filter/query/metadata helpers, tint alpha and palette tests, settings migration, and background job regressions. Real UI clicks, native wallpaper application and performance are tracked separately and are not implied by these automated results.

### Intermediate native regression pass after initial GUI fixes

After the first run, native QA uncovered a selection retained by the Library inspector even when filters hid the selected item. The follow-up fix clears hidden selections and blocks actions on them (while preserving visible selections during sort/view changes), with a new deterministic regression test. Workshop search now explains Steam's approximate matching and how to use quotes for exact matches. The old unbounded constructor was also factored into smaller search/filter helpers to keep strict Clippy clean.

The entire native safe suite was rerun on this final working tree (base `0125a1e` plus the QA fixes): 297 app-library tests, 99 portable core, 20 protocol, 138 scene, 17 Workshop, 4 Workshop flow, 3 CLI unit and 2 actual Unix-socket CLI tests = **580 passed**, no failed tests. The one default-ignored VideoToolbox/FFmpeg hardware smoke was explicitly rerun successfully (1.99 s). The final `cargo fmt --all --check`, `git diff --check`, strict native Clippy and linked E2E build checks all passed.

Two opt-in native E2E tests were then run sequentially after the manual QA process released the desktop. They used separate empty-library profiles and intentionally did not assign any wallpapers, alter login items, inject global hotkeys or access a Steam account:

```sh
cargo test --locked -p livewall --features test-support --test e2e_wallpaper_tint \
  new_user_can_change_restore_and_persist_the_wallpaper_tint -- --ignored --test-threads=1 --nocapture
cargo test --locked -p livewall --features test-support --test e2e_ipc \
  ipc_empty_library_server_lifecycle -- --ignored --test-threads=1 --nocapture
```

- Tint E2E: passed (1.93 s). It launched and quit the actual app twice, checked all three tint modes via IPC, rejected an invalid mode without changing the prior selection, restored the changed mode after restart and reset to the original mode.
- Safe IPC E2E: passed (2.06 s). It verified refusal of a second instance on the same socket, 20 simultaneous read-only lwctl status requests, and that an oversized frame does not kill the server. A new named ignored test permits these existing functions to run without the broader desktop-changing test. Disposable Unix socket directories now use short, randomized /tmp paths to fit macOS socket pathname limits.
- Before and after each run we independently compared active-display wallpaper URL fingerprints and the hashes of the existing LiveWall user library/settings files. All matched exactly; no LiveWall process remained after the tests.

**Intermediate native count: 583 passed test executions, 0 failed** (580 normal, 1 explicitly enabled hardware smoke, 2 explicitly enabled E2E). The initial 580 native executions and Windows results above are historical runs, not added to this count.

The broad desktop E2E (including crash recovery after a forced kill), global hotkey E2E, full IPC E2E (including a login-item mutation and real desktop assignments), and full media E2E (including assignments to the live desktop) were linked but not invoked on the user's actual account. The named no-wallpaper IPC and tint tests above, plus the separate manual QA results, are the executed native end-to-end coverage. No real Steam subscription mutation was attempted.

### Latest final-review regression pass: 598 native test executions

The last macOS review also identified two data/preview correctness risks, fixed before this run:

- Workshop jobs retain their selected public destination, reject private or deleted destinations, stage imported items before publication, revalidate the destination at completion, roll back failures and cancellation without publishing staged files or overwriting another item, and reject active duplicate jobs instead of silently changing their destination. Old protocol requests without a folder remain compatible.
- Ordinary folder imports preserve their initial public/private storage choice and revalidate it before publication, rejecting changed destinations and cleaning only their newly generated files. A direct private import no longer temporarily writes to public media/thumbnail directories.
- Stage previews reload changed source media and newly available/replaced thumbnails, while stable video previews are not restarted by unrelated progress changes. The hidden-selection and Workshop exact-search improvements remain covered.

The same locked offline native suite, strict Clippy/fmt/diff and all E2E links were rerun on the latest feature working tree. The first lint/translation-coverage run found an unused former UI projection field and missing Russian status/error keys. Both were fixed; the subsequent strict lint and translation checks passed (including the existing `15 Minutes` label).

| Latest native test suite | Passed |
| --- | ---: |
| App library | 309 |
| Shared portable core runner | 99 |
| IPC protocol library | 21 |
| Scene library | 138 |
| Workshop library | 17 |
| Workshop flow integration | 4 |
| CLI unit tests | 3 |
| Actual CLI/Unix socket integration | 2 |
| **Normal subtotal** | **593** |
| Explicitly enabled VideoToolbox/FFmpeg hardware smoke | 1 |
| Selected native app E2E tests | 4 |
| **Final total** | **598** |

The earlier normal-suite command was unchanged. All 593 normal tests passed, including the new staging, cancellation/duplicate, privacy cleanup, old IPC request and Stage media/thumbnail regressions. The only default-ignored hardware smoke was explicitly rerun successfully (2.01 s). These are counts of test executions (shared core tests intentionally repeat app modules). Prior Windows and macOS rows are historical, not added to this latest total.

The final selected E2E commands for the app's actual binary, using fresh empty profiles and no wallpaper assignment:

```sh
cargo test --locked -p livewall --features test-support --test e2e_wallpaper_tint \
  new_user_can_change_restore_and_persist_the_wallpaper_tint -- --ignored --test-threads=1 --nocapture
cargo test --locked -p livewall --features test-support --test e2e_ipc \
  ipc_empty_library_server_lifecycle -- --ignored --test-threads=1 --nocapture
cargo test --locked -p livewall --features test-support --test e2e_ipc \
  ipc_workshop_rejects_nonpublic_destinations_before_downloading -- --ignored --test-threads=1 --nocapture
cargo test --locked -p livewall --features test-support --test e2e_ipc \
  ipc_library_import_to_private_folder_never_uses_public_storage -- --ignored --test-threads=1 --nocapture
```

All four passed: tint restart (1.89 s), IPC lifecycle/20 concurrent read-only clients/oversized frame handling (2.04 s), Workshop destination preflight (1.11 s), and direct private folder import (2.13 s). The Workshop test checked missing, deleted and private folders and verified zero jobs/items afterwards; it shadows the installed Steam helper with a disposable no-op executable in the isolated profile, preventing a real download if preflight were to regress. The private import test checked rejection while locked, correct private media and thumbnail with empty public directories after test-only unlock, the unchanged original synthetic PNG and visibility after a locked relaunch. No real Steam login, download or subscription occurred.

**Final release:** `scripts/build.sh`, no install, succeeded in 35.62 s of release compilation; final local arm64 app was verified with `codesign --verify --strict build/LiveWall.app`. No LiveWall process remained after the four E2Es, and independently captured active-display wallpaper URL fingerprints and actual existing user-library/settings hashes remained unchanged before/after each run/build. The user's installed app was not replaced.

See [the native GUI and performance report](QA_NATIVE_GUI.md) for the actual AppKit click-through and separate observational measurements. A separate focused retest of the latest bundle was in progress. Do not equate unit/E2E execution counts with GUI permutations, compare the sample CPU/RSS figures as speedup benchmarks, or imply real Steam subscription/account testing. The broad desktop/hotkey/login-changing/media E2E cases remain compile-only on the user's actual account.

### Final Stage layout verification

The last narrowly scoped correction anchors Stage's foreground controls and thumbnail strip to the parent Pages safe-area guide, avoiding sidebar overlap while the wallpaper can still bleed behind the sidebar. Following this layout-only correction, the **complete 598-test native set was repeated on the actual latest source**: 593 ordinary tests, the hardware media test (2.03 s), and the four isolated app E2Es (tint restart 1.87 s, IPC lifecycle 2.17 s, Workshop destination preflight 1.10 s, private import 2.02 s). All passed, with zero failed tests. The same strict native Clippy, workspace fmt, git diff and linked all-E2E checks passed once again.

The final non-installed release bundle was rebuilt in 35.63 s and its arm64 build and strict ad-hoc signature verification passed. Desktop and real user library/settings fingerprints matched before and after the test processes and the build; no test app process remained on handoff. No new test is counted merely for rebuilding or repeating prior tests; the final total remains 598 executed cases. The separate [native GUI report](QA_NATIVE_GUI.md) is the record for the focused visual Stage regression, which is not implied by the compile or IPC results.

### Optimization and robustness pass (base `1d1a0cf`, native Apple Silicon)

All performance, lifecycle, resource-bound and final security fixes were compiled and tested together on the same isolated Apple Silicon Mac checkout (macOS 27.2.1 / pinned Rust 1.97.1 / locked offline dependency cache). The working tree includes the optimization pass after the preceding 598-test baseline; these results supersede, rather than add to, the earlier totals.

- Closed Library windows release retained artwork and AV preview controls. Hidden updates retain current metadata but skip thumbnail loading/generation, and the progress ticker runs only while an observable window or sign-in context needs it. Artwork and state refresh when the window opens. Repeated Stage visibility changes are idempotent.
- Workshop preview storage is bounded by bytes and entries; requests and image decodes depend on visibility, expected size and active generation. HTTP response bodies, content/redirect policies, the helper's event queue and single output lines are bounded. IPC rejects stale/replaced socket paths, caps active connections and times out stalled frame reads/writes; long valid request processing is not subject to that frame deadline.
- Adaptive frame-rate targets and GIF cadence, page FPS changes, paused still geometry, stale AV-load generation, stale UI callbacks and post-lock/replacement asynchronous results have focused regressions. Real-time running FPS, sustained energy usage and memory savings are separate measurements, not inferred from these tests.
- Final review regressions cover containment of external symlinks, cancellation/reaping of child process groups, and private-path races in thumbnail publication, optimized media, Workshop import and persistent still publication.

The following commands passed:

```sh
cargo fmt --all --check
git diff --check
cargo clippy --workspace --all-targets --locked --features livewall/test-support -- -D warnings
cargo test --locked --workspace --features livewall/test-support --lib --bins \
  --test portable_core --test workshop_flow --test workshop_cli \
  --no-fail-fast -- --test-threads=1
cargo test --locked -p livewall --features test-support --tests --no-run
```

The initial strict lint found 11 mechanical warnings (boolean-count/style, duration, pointer, clone and documentation formatting); scoped lint-only corrections were applied, and the exact CI Clippy invocation, including all test targets, then passed (9.18 s). The native E2E link check produced all six test executables; linked-but-unexecuted global system tests do not count as passes.

| Optimization-pass native test suite | Passed |
| --- | ---: |
| App library | 348 |
| Shared portable core runner | 100 |
| IPC protocol library | 21 |
| Scene library | 143 |
| Workshop library | 20 |
| Workshop flow integration | 4 |
| CLI unit tests | 3 |
| Actual CLI/Unix socket integration | 2 |
| **Normal subtotal** | **641** |
| Explicitly enabled VideoToolbox/FFmpeg hardware smoke | 1 |
| Explicitly enabled live public Workshop metadata smoke | 1 |
| Selected native app E2Es | 5 |
| **Final native total** | **648** |

Zero failed tests. The two ignored app-library cases were both explicitly executed successfully. The normal suite includes `ui::tests::progress_poll_only_when_a_user_can_observe_it`, `ui::view::tests::closing_library_drops_artwork_but_keeps_thumbnail_job_bookkeeping`, bounded preview cache tests, `ipc::tests::an_incomplete_frame_cannot_hold_an_ipc_slot_forever`, output-limit and stale-worker regressions. The shared core runner reuses app-library modules, so the count is test executions rather than unique cases.

The hardware transcode smoke passed in 2.38 s. The actual native streaming transport fetched public Steam HTML/JSON metadata successfully in 1.79 s (no preview media, authentication or account changes):

```sh
cargo test --locked -p livewall --features test-support --lib \
  media::apple::tests::smoke_apple_transcodes -- --ignored --test-threads=1 --nocapture
cargo test --locked -p livewall --features test-support --lib \
  http::limited::tests::live_workshop_metadata_uses_streaming_transport -- --ignored --test-threads=1 --nocapture
```

All five named safe native E2Es ran sequentially under isolated data/socket paths with the actual application executable and no wallpaper assignment:

| Test target | Named ignored test | Time |
| --- | --- | ---: |
| `e2e_wallpaper_tint` | `new_user_can_change_restore_and_persist_the_wallpaper_tint` | 2.57 s |
| `e2e_ipc` | `ipc_empty_library_server_lifecycle` (second instance, 20 concurrent read-only clients, oversized frame) | 2.72 s |
| `e2e_ipc` | `ipc_workshop_rejects_nonpublic_destinations_before_downloading` | 1.58 s |
| `e2e_ipc` | `ipc_library_import_to_private_folder_never_uses_public_storage` | 2.91 s |
| `e2e_adaptive_fps` | `adaptive_frame_rate_targets_and_disable_survive_restart` | 2.33 s |

Each used `cargo test --locked -p livewall --features test-support --test <target> <test> -- --ignored --test-threads=1 --nocapture`. The new adaptive test verifies requested 30 FPS on limited power or 60 FPS on unlimited power, the GIF cap, persisted settings and restoring the manual 120 FPS setting on disable. It does not measure rendered frame rates or battery drain. Before and after each app test/build, independent active-display wallpaper URL fingerprints and the hashes of the existing personal LiveWall library/settings files were unchanged, and no LiveWall process remained.

#### Release installation and CI review

Build and release workflows now share full native safe-test, lint, formatting and E2E-link checks; replacement of already published release assets fails closed if the local tag commit cannot be verified against the build SHA. Both workflow YAML files parsed successfully using system Ruby/Psych. GitHub Actions was not dispatched and no release was published.

Both source and downloaded installers now use the same staged validation, arm64/identity/deep signature checks, graceful quit (no force kill), installer lock, temporary same-volume previous bundle and rollback path. `bash -n` on all three scripts and `bash scripts/test-install.sh` passed. The **11 separate mock fixture cases** used only temporary directories and stubbed OS/codesign actions: copy failure, incorrect bundle identity, incorrect architecture, invalid signature, graceful-quit timeout, failed replacement with rollback, successful upgrade, first install, non-bundle/symlink refusal, concurrent installer refusal, and rollback failure retaining the previous bundle. No actual installation, privilege elevation or real process quit was performed. An abrupt power loss/SIGKILL between renames can still require manual recovery from the preserved staging/Previous.app; see [Contributing](CONTRIBUTING.md#building). The normal native build does not use this installer path.

**Final release bundle:** `scripts/build.sh` without `--install` compiled the optimized production binaries in 1m 10s; `codesign --verify --deep --strict build/LiveWall.app`, `plutil -lint build/LiveWall.app/Contents/Info.plist` and architecture checks for both `LiveWall` and `lwctl` passed (`arm64`). The installed app was not replaced. All five isolated app E2Es, the final build and fingerprint comparisons completed before the signed local bundle was available for separate GUI/performance retesting.

Runtime battery/GPU/CPU/RSS measurement and the latest visible-window/closed-window behavior are explicitly separate from these results; see [native GUI QA](QA_NATIVE_GUI.md) and [performance QA](QA_PERFORMANCE.md). macOS 15 compatibility, long-duration battery endurance, real Steam account download/subscription mutations, multi-display/Spaces stress, and the broad desktop/hotkey/login-changing/media E2Es remain outside these safe executed automated results.

### Second deep review

The subsequent feature-tree review and full native regression pass (base `b6ebe61`) completed with **699 native test executions, zero failures**, plus 11 separate mocked installer cases. Strict workspace Clippy, formatting, all native E2E links, the installed-scene integration link, hardware media smoke, six selected isolated app E2Es, and the non-installed signed arm64 release passed. See [QA_DEEP_REVIEW.md](QA_DEEP_REVIEW.md) for exact evidence, newly fixed risks, test inventory and prioritized residuals. The earlier totals above are historical; neither live public Steam metadata nor unsafe system/global E2Es were rerun in this offline deep-review pass.

**Latest WebKit fix follow-up:** 700 native test executions, zero failures, and another 11 mocked installer cases passed. The added canonical read-grant regression and renewed signed arm64 release are detailed in [QA_DEEP_REVIEW.md](QA_DEEP_REVIEW.md#final-follow-up-native-webkit-file-read-sandbox); that latest total supersedes the earlier 699-test baseline. Actual local Web render and timing remain tracked separately in [QA_PERFORMANCE.md](QA_PERFORMANCE.md).

**Latest playing-count follow-up:** the actual canonical Web playback retest passed, then exposed stale cached playing count after an instant Web→4K replacement. After the settlement/status repair, 701 native test executions (zero failures) and 11 mocked installer cases passed, with a renewed signed arm64 bundle and unchanged state fingerprints. See [QA_DEEP_REVIEW.md](QA_DEEP_REVIEW.md#final-follow-up-actual-web-playback-and-the-cached-playing-count) for the latest count and [QA_PERFORMANCE.md](QA_PERFORMANCE.md) for actual playback observations. Earlier counts are historical.
