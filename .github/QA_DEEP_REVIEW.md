# LiveWall second deep review and native regression pass

## Scope and evidence

This pass reviews the optimization candidate after the license-only baseline `b6ebe61674ac82a725432cb160cc9cf55f2f3f24` (feature branch `feat/workshop-liquid-glass-qa`). Source, tests and safe packaging checks ran in the separate Apple Silicon macOS 27.2.1 / Rust 1.97.1 checkout, using the locked offline Cargo cache. The existing installed application and personal library were not replaced. This is broad practical coverage, not a proof of absence of bugs or an exhaustive state-space enumeration.

The earlier optimization pass executed 648 native cases and 11 installer mock cases; its results are historical, not added to this pass. A targeted core/protocol/CLI pass executed 136 cases (105 portable, 24 protocol, 3 CLI unit, 4 real CLI Unix-socket integrations). Strict scoped Clippy passed. An initial large-response fixture inherited Darwin's nonblocking listener flag; making the accepted **fixture** socket blocking with timeouts resolved ordinary backpressure, and the 1 MiB+ real CLI reply passed. The targeted runs overlap the final suite.

## Findings fixed and regression coverage

| Area / practical risk | Change and regression evidence |
| --- | --- |
| Persistence / loss of recovery data (P1) | Corrupt file backup previously reused a second-resolution filename and could overwrite an earlier recovery. Reserve unique same-volume recovery directories, retain each damaged original, including non-readable directory inputs. Force the same timestamp twice; verify separate original bytes. Partial serialization cannot replace last valid snapshot; 16 concurrent writes with two readers checking 128 snapshots each (no partial JSON). |
| Framing and CLI IPC compatibility (P1/P2) | The request cap counts actual wire bytes including newline/whitespace; exact MAX_LINE−1/MAX_LINE/MAX_LINE+1, CRLF, fragmented/empty/partial EOF, 256 malformed+wrong-version responses over one local socket, and actual timeout permit recovery. CLI checks semantic arguments before connecting, rejects empty/malformed/unterminated/incompatible replies, distinguishes usage (64), offline (2), and response error (1), and accepts a valid >1 MiB library response. |
| Portable state and parser corpus (P2) | 512 fixed-seed mutations of valid protocol requests and 512 bounded arbitrary-byte cases, canonical round-trip for accepted input and explicit deep nesting/invalid UTF-8/invalid type/concatenated JSON. The portable reference model executes 84 mixed library edits across 12 persisted reloads, asserting independent item/folder index, duplicate IDs counted correctly, Unicode names, missing targets and unchanged placement. Mixed nested invalid settings patches retain all prior state and exact saved bytes; valid low/high numeric normalization and null field resets persist. |
| Renderer / worker lifecycle (P1) | Generation-tagged stale unload, native video load, transition completion and wake timers cannot consume or initialize replacements. Scene still worker coalesces updates per desktop/lock slot, 1 active task +64 pending cap, 1.5 s debounce; regression bursts 10,000 same-slot changes and 192 distinct slots. Restore privacy-safe native desktop stills before waiting for replacement; neutral hold uses a synthetic non-sensitive image. Reject missing/corrupt video and truncated/missing GIF before constructing live player; valid synthetic native AV fixture remains supported. Clamp extreme/nonfinite transition or geometry values, keep finite degenerate layer geometry, reject arbitrarily long scene simulation snapshots (116 s request +4 s warm-up maximum). |
| Network, helper and decoder (P1/P2) | Pinned tool archives use their independent 64 MiB/180 s HTTPS/MIME/redirect limits, retained SHA checks and decoded-byte cap; strict public Workshop endpoint tests separate. Helper capture fails explicitly >8 MiB each pipe, drains oversized 64 KiB lines, times out tool version/HEVC probes (8 s), and kills TERM-ignoring descendants even when leader exits. Package/file checks reject FIFO/nonregular paths before hanging or allocating; 512 MiB package/loose aggregate, 16 MiB headers/JSON/text, 32 MiB previews, 4 KiB names, 65,536 entries, 20,000 tree-entry /12-depth cap; decoded TEX aggregate 512 MiB across images/mips/video, preflight dimensions; repack duplicate effective names once. Credential parser requires complete bounded zlib/protobuf (2 MiB compressed/1 MiB decoded), rejects malformed/ambiguous records, scans owned regular contained fixtures and atomically rechecks before writing. Synthetic fixture tests only, no Steam account action. |
| Native UI identities and deferred callbacks (P1/P2) | New Folder captures original wallpaper UUID/title, checks missing/locked/busy selection, moves before persisting and rolls back only new empty folder. Sidebar/Inspector/Tile folder actions bind original UUIDs, missing IDs cannot fall back to Unfiled, folder deletion confirmation rechecks name/flags/member set. Workshop attempt serial rejects A1→B→A2/relocalization stale replies; language rebuild restores actual query/filter/page/destination/scroll and only refetches once visible. Drag/drop and chooser capture UUID+visibility upfront and revalidate; public Workshop link destination honored, private/generic URLs in a selected folder require explicit Unfiled rather than silently publishing elsewhere. |
| Performance reproducibility | Prior controlled-fixture evidence and separate harness/protocol are linked below. Timing, CPU/RSS and battery claims remain observations, not inferences from test counts. |

## Native baseline before the WebKit runtime retest

The following commands passed on the pre-Web-fix candidate:

```sh
cargo fmt --all --check
git diff --check
cargo clippy --workspace --all-targets --locked --features livewall/test-support -- -D warnings
cargo test --locked --workspace --features livewall/test-support --lib --bins \
  --test portable_core --test workshop_flow --test workshop_cli \
  --no-fail-fast -- --test-threads=1
cargo test --locked -p livewall --features test-support --lib \
  media::apple::tests::smoke_apple_transcodes -- --ignored --test-threads=1 --nocapture
cargo test --locked -p livewall --features test-support --tests --no-run
cargo test --locked -p livewall-scene --test workshop --no-run
bash scripts/test-install.sh
```

The first strict lint iterations exposed mechanical diagnostics and a real async allocation shape issue: two 8 KiB arrays held across parallel capture awaits made ~17 KiB futures propagate through callers; bounded capture chunks were moved to heap storage without loosening the byte caps. Other scoped lint corrections were applied. The final strict native Clippy passed (3.58 s). In the first complete normal run, only the shared translation coverage regression failed (two new snapshot error strings, once per app/portable execution); all 690 other normal cases passed. The two missing Russian keys were added and `plutil -lint resources/ru.lproj/Localizable.strings` passed. The entire suite was then rerun, not merely the failed test.

| Native normal suite | Passed |
| --- | ---: |
| App library | 379 |
| Portable core runner | 106 |
| IPC protocol library | 25 |
| Scene library | 150 |
| Workshop library | 21 |
| Workshop flow integration | 4 |
| CLI unit | 3 |
| Actual CLI Unix-socket integration | 4 |
| **Normal subtotal** | **692** |
| Explicitly enabled VideoToolbox/FFmpeg hardware smoke | 1 |
| Selected actual app E2Es | 6 |
| **Pre-Web native test executions** | **699** |

**Zero failures in the final run.** Executions are counted, not claimed as unique tests (portable core reuses production modules). The normal count grew by 51 over the previous 641; the earlier 648-total pass included live public metadata, deliberately not rerun here under the offline/no-real-account test scope. The native valid AV fixture check used the existing generated `clip-h264-720p60.mp4` (593,660 B, present on disk); its optional fixture path was not skipped here. The hardware transcode smoke completed in 2.10 s. All six native app E2E executables and the installed-scene integration executable linked; linking alone is not a GUI test or an installed-scene runtime pass. The 11 mock installer fixture cases passed separately (no installation/privilege escalation/real app replacement).

All six named ignored no-wallpaper E2Es ran sequentially with disposable data and socket paths. Each invocation used `cargo test --locked -p livewall --features test-support --test <target> <test> -- --ignored --test-threads=1 --nocapture`.

| Target | Named case / real-app behavior | Time |
| --- | --- | ---: |
| `e2e_wallpaper_tint` | `new_user_can_change_restore_and_persist_the_wallpaper_tint` | 1.92 s |
| `e2e_ipc` | `ipc_empty_library_server_lifecycle` (same-socket second instance, 20 concurrent read-only lwctl clients, oversized frame rejection) | 2.08 s |
| `e2e_ipc` | `ipc_workshop_rejects_nonpublic_destinations_before_downloading` (fake local helper; nonexistent/deleted/private folders) | 1.13 s |
| `e2e_ipc` | `ipc_library_import_to_private_folder_never_uses_public_storage` (synthetic PNG, test-only internal unlock; no actual Touch ID) | 2.06 s |
| `e2e_adaptive_fps` | `adaptive_frame_rate_targets_and_disable_survive_restart` (requested targets and persistence, not measured FPS) | 1.61 s |
| `e2e_ipc` | **`ipc_public_folder_identity_and_members_survive_restart`** (duplicate folder display names yield distinct UUIDs; rename one, import synthetic PNG, move with duplicate/missing item IDs, reject nonexistent destination, restart, delete specific folder and preserve item, restart again, verify media/source bytes and isolated placement unchanged/no active wallpaper) | 2.24 s |

Independent wallpaper URL and actual personal-library/settings fingerprints matched before and after each of the six E2Es; no LiveWall process remained after each. No wake or unlock was requested or performed. The active-display read-only guard was available, so the safe no-wallpaper test subset ran; actual visible controls, new privacy hold pixel verification and physical screen locking were not inferred from IPC.

**Signed production candidate:** `scripts/build.sh` without `--install` compiled and packaged the production binaries in 41.64 s. `codesign --verify --deep --strict build/LiveWall.app`, `plutil -lint build/LiveWall.app/Contents/Info.plist`, `lipo -archs` for both `LiveWall` and `lwctl` (both `arm64`) passed. Candidate executable SHA-256: `c60b51c08cc0ba657363eb68d8b7f1a16967b6ebe8ecfc6913c2a4beefd564ee`. Existing desktop/profile fingerprints matched again after build; no installation or app launch occurred during release packaging.

## Prioritized remaining issues and reproducible follow-up

No P0 issue was confirmed in the reviewed paths. The fixes and bounded tests mitigate the verified failures above; they do not prove all rendering/resource/security states are covered.

| Priority | Remaining issue / limitation | Suggested next verification or fix |
| --- | --- | --- |
| **P1** | Application mutation persistence is not transactional: `App::persist_library/settings` warn on `store::save` failure but many UI/IPC callers still present in-memory success. On disk-full/permissions/I/O failure, a change can appear accepted yet be lost on restart. If a corrupt original's recovery rename itself fails, `Warning.backup=None` is exposed, but a later write can still replace the original if the path becomes writable. | Inject a test-only failing persistence backend or a deliberately unwritable **temporary** profile; run folder rename and settings patch through actual IPC, prove original snapshot stays intact, and verify either explicit error + rollback or explicit unsaved/dirty state + retry/recovery. Also simulate corrupt-original backup rename failure and later writable path. Do not silently rush a broad rollback through every mutation; clarify which in-memory effects are reversible and surface failures. |
| **P1** (conditional/custom environment) | The socket and data-dir ownership are independent; two instances configured with different `LIVEWALL_SOCKET` values could still target the same data directory. The default socket and same-socket second-instance checks work. | Independent atomic ownership lock for the chosen data directory, with disposable two-instance test using distinct sockets, preserving normal stale recovery. Never reproduce on the actual library. |
| **P2** | Generic URL download cancellation during the Importing/main-thread completion boundary may still publish an item; Workshop-specific staged publication is guarded. | Fake helper and delayed synthetic import completion, cancel before callback, assert no library item/files published; adopt staged generation-aware publication for generic downloads. |
| **P2** | Per-package/texture/process/network quotas now exist, but arbitrary media disk use and aggregate multi-texture GPU/media memory remain unbounded; GIF cache cap is 512 MiB **per node**, not whole-process. | Bounded synthetic asset mixtures and low-disk fixture; measure process + helper + graphics memory; introduce practical global budget with graceful refusal/eviction and verify normal large valid content first. Long valid IPC library replies are intentionally not capped; future streaming/pagination should preserve wire compatibility. |
| **P2** | PerSpace/macOS privacy replacement setter is best-effort (no readback result); native lock/Touch ID/lock-screen transition not exercised on this account. Corrupt live media can still leave a black surface while the problem is reported; web snapshot replacement failure/retry remains incomplete. | Disposable macOS account with non-sensitive synthetic private fixtures, read back actual still/screen URLs/pixels after locking, check stale replacement cannot reveal a previous frame. Test corrupt media fallback and bounded retry under failure. |
| **P2** | Non-folder tile context actions can still depend on current selection after menu opening; concurrent import auto-reveal may pick unrelated item (UX only, destination validated). Ordinal Space targeting and actual multi-display/Spaces topology remain unverified. | Freeze item UUID for remaining context menu actions; model import completion IDs instead of awaiting flag; actual multi-display/Space display relocation/resize stress under controlled profile. |
| **P2** | Same-UID concurrent filesystem path swaps are not a complete sandbox; backend path/regular-file caps harden ordinary hostile inputs but are not general isolation. Native startup/shutdown late callback races remain theoretical rather than reproduced. | Dedicated file-descriptor-relative traversal/visibly isolated process sandbox where justified; deterministic shutdown job tests, no destructive tests on live profile. |
| **P2/P3** | Accessibility/localization manual coverage remains incomplete: icon-only buttons may need accessibility labels, narrow RU layouts and VoiceOver/AX focus order need real GUI audit. macOS 15 compatibility not exercised on this macOS 27.2.1 system. | Real narrow-window RU/EN GUI keyboard/VoiceOver pass, QA matrix across supported OS versions and disposable sessions, CI execution recorded separately. |

No real Steam sign-in, purchase, download, subscription mutation, injected global hotkeys or changes to login-item/lock-screen settings, or personal wallpaper was used in this pass. Broad unsafe native E2E cases remain compile-only on the user's actual account; the installed Workshop scene integration target is linked but not run against user-owned assets.

## Native performance evidence and repeatable methodology

See [existing performance measurements](QA_PERFORMANCE.md), [native GUI QA](QA_NATIVE_GUI.md) and [performance protocol](QA_PERFORMANCE_PROTOCOL.md). The previous separately controlled synthetic 4K run reproduced the freeze/unload issue and then verified two successful paused-video→frozen-image→resume cycles. Baseline released RSS was 259.89 MiB; optimized released RSS 133.16 and 133.60 MiB, with 0.0% CPU throughout both released sample windows. The old 125.30 MiB increase after pause did not recur; absolute device energy and exact frozen timestamp/pixels were not determined. Those are historical observations from their identified candidate, not claimed as a fresh benchmark of this deep-review build. CPU/RSS samples exclude helper/graphics/GPU memory and cannot establish battery duration or causal energy savings. Reproducible conditions, explicit fixture/desktop safeguards, warmed repeated cycles, actual FPS and long-duration energy measurements are separate from automated unit-test execution.

## Final follow-up: native WebKit file-read sandbox

The reusable isolated performance harness on the earlier signed `c60b51c…` candidate found an actual local HTML page readiness failure, with WebKit reporting a file outside its sandbox. This was an additional runtime finding, not a passing Web playback result. The same run exercised synthetic 1080p/still/GIF/minimal scene and two 4K freeze/release cycles; the previous observed 4K pause→release RSS values were 135.06→133.61 and 134.34→133.84 MiB, with matching `Stills` inventory before/after. See [the performance measurements](QA_PERFORMANCE.md) and [harness validation and protocol](QA_PERFORMANCE_PROTOCOL.md). The harness now explicitly fails an unexpected media-readiness check rather than letting Bash 3 compound-test/errexit behavior mask a timeout; a genuine OS policy block is separately recorded.

**Fixed**: the page location now resolves the selected project root and contained HTML file together into the same canonical filesystem namespace, passes a directory-marked canonical `NSURL` as the WebKit read grant alongside the canonical page URL, and uses that root for chosen-media URLs and subsequent property messages. It retains the user's stored lexical path and still rejects traversal/escaped symlink targets. The new native test `engine::page::view::tests::aliased_page_root_and_file_share_the_canonical_read_grant` checks the actual file and directory grant URL paths/bit with an aliased root and rejects a sibling escape and a traversal attempt. It passed. It is not by itself proof of restored actual WebKit playback; the signed bundle was released to the GUI/performance QA agent for the separate targeted local Web runtime retest.

**Latest final automated rerun, after the Web fix:** the same locked offline normal command, strict native Clippy (5.06 s), workspace formatting, diff check, synthetic hardware smoke (2.09 s), both E2E/scene integration link checks and 11 installer mock cases passed again.

| Latest native suite | Passed |
| --- | ---: |
| App library | 380 |
| Portable core runner | 106 |
| IPC protocol library | 25 |
| Scene library | 150 |
| Workshop library + flow integration | 25 |
| CLI unit + Unix-socket integrations | 7 |
| **Normal subtotal** | **693** |
| Hardware media smoke | 1 |
| Selected actual app E2Es | 6 |
| **Latest final native executions** | **700** |

Zero failed tests. These replace (not add to) the previous 699-execution pre-Web baseline. The same six isolated actual-app E2Es passed: tint restart 1.63 s, IPC lifecycle 1.75 s, Workshop destination preflight 1.05 s, private import 1.86 s, adaptive FPS persistence 1.46 s and public-folder UUID/move/delete/restart 2.01 s. Real desktop wallpaper URL and user settings/library fingerprints matched after every test and build; no LiveWall process remained after the guarded suite.

**Latest signed non-installed Release**: `scripts/build.sh` compiled the production bundle in 38.27 s; deep strict ad-hoc signature, plist and both arm64 binaries verified. Executable SHA-256 `a73abe434873c67df44e484bd8a8429a20fc531f2eebad56062f64c886730d35`. No app installation or real library/account change. Further native Web playback/other state observations belong in the separate performance report and must not be inferred from this URL regression or the test execution count.

## Final follow-up: actual Web playback and the cached playing count

The separate targeted native retest of signed `a73abe43…` verified the canonical file-read fix through actual local Web playback: readiness in 829 ms, one active ready Web surface/node/layer, `rate=1`, `status.playing=1`, requested adaptive scene/GIF cap 30 on battery, and no prior sandbox/page failure during the observed log window. Median process RSS was 196.00 MiB initially and 194.22 MiB settled (2.70% and 4.10% CPU respectively, five samples each). These are process-only observations, excluding WebKit child/GPU memory and actual rendered FPS. All cleanup fingerprint guards passed. Details and limits are in [QA_PERFORMANCE.md](QA_PERFORMANCE.md).

That actual run uncovered one remaining diagnostic regression: instant Web→4K HEVC replacement (transition none) reached ready in 214 ms and had a single actual active ready video node/layer, without the old Web node, but the cached `status.playing=2` persisted throughout 25 observed battery samples. This was stale bookkeeping, not evidence that two wallpapers were playing or that the old node was retained. Later natural low-power policy pausing was separate.

**Fixed**: cover polling now distinguishes inactive/stale, pending, and actually settled/drawn-or-timed-out covers. Only real settlement refreshes playback, power policy and published status; instant scene/Web first-frame or failure handling and synchronous native video loading also refresh the status after retiring an old node. New native regression `engine::unload::tests::only_a_current_cover_settlement_needs_playback_refresh` passed, asserting stale/inactive, pending, drawn and timeout behavior. The final signed candidate was handed to QA for the actual targeted Web→4K count retest, independently of this deterministic test.

**Latest final rerun after playing-count repair:** the exact same locked offline normal command, workspace fmt/diff, strict native Clippy (4.81 s), VideoToolbox/FFmpeg hardware smoke (2.15 s), native E2E and installed-scene integration link checks, and 11 installer mock cases passed.

| Latest native suite | Passed |
| --- | ---: |
| App library | 381 |
| Portable core runner | 106 |
| IPC protocol library | 25 |
| Scene library | 150 |
| Workshop library + flow integration | 25 |
| CLI unit + Unix-socket integrations | 7 |
| **Normal subtotal** | **694** |
| Hardware media smoke | 1 |
| Selected actual app E2Es | 6 |
| **Latest final native executions** | **701** |

Zero failures. This replaces (not adds to) the previous 700-execution Web-fix baseline. The same six isolated actual-app E2Es passed: tint restart 1.88 s, IPC lifecycle 1.74 s, Workshop destination preflight 1.21 s, private import 2.01 s, adaptive FPS persistence 1.66 s and public-folder UUID/move/delete/restart 2.30 s. The actual user wallpaper URL and settings/library fingerprints matched after every isolated E2E and final build. No LiveWall process remained after the guarded suite.

**Latest signed non-installed Release**: `scripts/build.sh` compiled the production bundle in 38.93 s; `codesign --verify --deep --strict`, Info.plist lint, and architecture checks for both binaries (`arm64`) passed. Executable SHA-256 `7b1fbdb8c020159e4de36dbdca937b5ab568a5ef7e1e2dc43f25c836037c770c`. No app installation or real library/account change. See [QA_PERFORMANCE.md](QA_PERFORMANCE.md) for the actual targeted transition retest on this candidate; count correctness in the real renderer is not inferred solely from the policy test.
