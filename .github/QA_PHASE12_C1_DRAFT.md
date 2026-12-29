# Phase 12C1 isolated source draft (native validation pending)

This is the separate, uncompiled C1 draft based on `649c5a1809ffd41acac1d25b8a30d6be73632b04`, not a promoted active/source release. Before adding this report the exact frozen isolated source/test snapshot SHA-256 was `44208aee6619606dcf860f84464ae61aeef191bca7127d741f1092e2ad5e0e9a` (353 tracked/non-ignored source paths, path/mode/type/content hash with base revision, 53 changed/new paths including the checklist). Workspace `cargo fmt --all --check`, `git diff --check`, Russian localization `plutil -lint` and 1,348 unique localization keys passed. Mac battery measured 66% while discharging, below the heavy-validation guard. **No C1 native Rust/Objective-C compile, strict lint, link, native test execution, optimized package or actual topology/renderer/app/system activity was started.** The active B source checkout remains separate.

C1 source proposes a bounded **legacy-assignment-only** live surface renderer with shared exact display observation, generation/authority-aware attachment and retire-before-create logic, public-only legacy native still guard, static/image/GIF secondary live surface support and dynamic/interactive primary-only policy. It includes event-driven invalidation/fresh revalidation, shared decoded artwork reservations, checked stride/cost and variable-delay GIF timeline/eviction, actual primary-visible status, stale scope-ticket refusal, protected outgoing/private artwork and reference/idle gating. Separate Lock Screen/Apply Both native setters remain unsupported. Typed independent persistent per-display assignment model is later C2 work, not C1. These are source intentions pending actual compile/runtime verification, not confirmed physical display or OS behavior.

Independent source tests are present for five multi-live lifecycle cases, three aggregate resource cases, two GIF resource cases, local still/privacy and reference gating, and old/new scope-ticket cases. Native App/AppKit/renderer/ABI validation and actual physical display topology are still outstanding; the checklist in `QA_PHASE12_NATIVE_CHECKLIST.md` governs separately approved future checks.

## Prepared exact pure-helper extraction

The Windows-only pure fixture will extract the following exact source bytes from the eventual committed C1 snapshot. The final owner changes before the resource block moved its start offset but preserved selected helper bytes; all nine final lengths/hashes equal the earlier frozen helper proof. Zero-based byte offsets below are in the final draft source files. No handwritten reimplementation, native renderer/FFI stub or application action is permitted. The two independent exact resource test modules will be read as complete raw Git blobs, and a minimal pure next-boundary test may exercise the actual timeline helper absent its native scheduler.

| Selected helper | Offset | Bytes | SHA-256 |
| --- | ---: | ---: | --- |
| multi_live_helpers | 20572 | 1155 | `b586bc527b53da7f4b0472c91137488f9a955a6835b34b0be86f396fe6ed85fa` |
| gif_limits | 895 | 78 | `54115fbf0ff3db9835892cf84359d27378e36c2b530b14f4c60475e4a6b96c17` |
| gif_timeline | 9953 | 995 | `efe21cd381628645a5cd42162719d7d4604c8f670b5d3f22f0f4b8645c48a5d7` |
| gif_evict | 14377 | 754 | `86109ce4f1b380eeae6caedabf5f8a463e42c74b92683cc34ce88171f83a58b7` |
| gif_admission | 16163 | 314 | `45b80f88a60361842f0e733fbaab076bece4942247ba8ba0681db1c55a3ed01b` |
| display_cap | 749 | 35 | `9a3f0d2064842f7fb52fc9e5c1c5a59ad9ddc3a11d68f34cd5ebb210a3fc8c06` |
| gif_default | 392 | 40 | `e4aaecd0149fcad0f7cb893eb17ebacdcaf9d248cc9b596e0d3cbfdae987376e` |
| uuid_import | 190 | 16 | `bb40eb539f6ed2400edb6f0c5bc90f3de517b5b89ff164fa65c70b33a07dc718` |
| item_alias | 244 | 24 | `7c4d40ec0c6a2bf26460b1f08c78cc27df86852d8ccbd822c4375658a9ca95b8` |

Source modules: `multi_live_helpers` from `engine/multi_live.rs`; `gif_limits`, `gif_timeline`, `gif_evict`, `gif_admission` from `engine/gif.rs`; display cap from `platform/multi_display_planner.rs`, GIF default delay from `media/plan.rs`, UUID import and ItemId alias from `model.rs`. All are under `crates/app/src/`. Exact independent source test module SHA-256: `engine/multi_resource_stress.rs` `160fff728e3ceb567c028ecf3c83ab18aedc7a841459da4e5cedca53ee5a2cfc` (3 tests); `engine/gif_resource_stress.rs` `957eb7c9165b7f2f2223381d4ef3e6ad0f17e17be25396a7bd421d3a887471dc` (2 tests).

This checkpoint contains **no C1 executable test result**. If the isolated exact source transfer and pure fixture are later executed on Windows, report actual subset results separately without claiming native C/AppKit/ABI/renderer, physical geometry, process RAM/GPU or battery consumption verification. Production updater activation, any system wallpaper/Lock Screen or display mutation, signing keys/feed and release remain outside scope.

## Exact committed draft: Windows pure-helper fixture

The isolated draft was committed separately as `7681d3b02e4a281dff99ce243a047e2f6522ddb8` (parent `649c5a1809ffd41acac1d25b8a30d6be73632b04`) and transferred to a distinct non-checked-out Windows draft reference. Nine raw source/lock Git blobs were independently verified by Git blob SHA-1, length and SHA-256 against manifest `68614b025efb5eeb4cc10a17e69eaa8b10c930301bc94c778076a312f064f6e6`; active B source and the user's active Windows worktree were untouched. All nine extracted helper spans matched the final Mac table exactly (byte offsets, lengths and SHA-256). The new slice-manifest SHA-256 was `6f01ad5b6f0f479f4a48f7b7a815f4d70e0ce7f43a88d859093d578ed83fcada`. Entire independent resource/GIF test source files were used verbatim.

Pinned Rust 1.97.1, seed315427, cached/offline isolated Cargo fixture `--locked --offline --lib -- --test-threads=1`, strict Rust warnings. The temporary fixture's external dependency tuples were verified against the exact draft lock (24 of the original 227, no replacement/upgraded version; UUID1.28.0 exact); pruned fixture lock SHA-256 `9f3b9a604b361803d2b48c55823c54e41d53e96bf17e16eed4228c345401623f`. Reused only the previously verified fixture-local Windows Zig import-library adapter, with process-local flags; no installs, network or global toolchain change. Harness manifest SHA-256 `9eaba4154e7a35b1692042191c9cf42efce409d5ba0dd56c4663c87389608248`, wrapper files `src/lib.rs` `ccc3d0659f7c81b90ae3977721bdab1d6e2912a07c58c9ec600f962b50ca6ea8`, `src/engine/mod.rs` `fe30aa65b88b9da4150630a3e73dc7f9a09a22adf4f1b1893300bcb304a2ee89`, `multi_live_fixture.rs` `0ff0bc29f60e92783b46506557bf1690ec7289f79543e1329a3796de8a27fa9e`, `gif_fixture.rs` `f030856f6e9bbf39e985cc04c79a4586988d075c1bc2aba059de1b6c9383fb5d`. All raw source, slices and wrapper hashes remained unchanged afterward.

**6 passed, 0 failed, 0 ignored (0.02s actual test run, 3.39s build)**:

- Three exact aggregate resource tests: four current/four outgoing reservations, checked actual row stride/height vs widened oracle and finite per-asset demand across permutations and unrelated resize.
- Two exact GIF resource tests: count/finite-duration boundary and actual timeline, seeded current-frame admission/cache eviction plus conservative simultaneous prior-frame reservation.
- One minimal fixture-only additional test directly exercising the extracted production Timeline next-boundary method, including cycle wrap and exact default delay.

These are six isolated pure-helper executions, not a C1 native application or renderer integration test. The fixture extracts real production helper bytes and exact data alias/constants/tests; it does not compile or fake the native renderer, source decoding, AppKit, graphics, native API or real display geometry. No claim is made for actual retained GPU/ImageIO memory, process CPU/RSS, physical displays, privacy relock or stale window callback behavior from this test. All C1 native strict/type/link/test/runtime and package checks remain outstanding under the pending native checklist; no release or activation.

## Final native safe validation of the isolated C1 draft

The exact isolated C1 continuation at `8d1e1bf3903ca5cc2e0da327f4c700bfbb43ddbd` received the approved native dependency feature/lock edge, B test-only lint equivalents, recovery/update-held and durable direct assignment gate corrections, mechanical Rust lint corrections, and one stale direct test expectation correction. The actual shared decoded side cap stayed **1,448 pixels**; the inherited expectation of 1,921 contradicted the already-bounded helper. The revised test verifies rounding below the cap (720.1→721), cap enforcement (1920.1→1448), and existing invalid/extreme inputs. No production cap or native renderer behavior was changed to satisfy that failed test.

Exact frozen source/test snapshot SHA-256 `cd6e5b92f398387ebb3894815e118e8f86773fac7ce560e1aea38d75316e50cc` (354 tracked/non-ignored source paths, path/mode/type/content hash with base revision) was identical before final strict checks, before ordinary validation, and afterward. The Mac work window was separately authorised on battery; 60%→57% overall C1 checks, nominal thermal throughout, jobs2, offline and locked, no competing compiler. Actual native Objective-C shim compiled and ordinary App test harnesses linked. The production/physical native gates were not bypassed, and no application was launched, installed, quit or replaced.

- Pinned Rust 1.97.1, workspace `cargo fmt --all --check`, `git diff --check`, and Russian localization `plutil -lint`: PASS.
- Strict native workspace all-target Clippy `--features livewall/staging-support -- -D warnings` (7.54s) and independently `--features livewall/test-support -- -D warnings` (7.03s): **PASS** on the exact final corrected snapshot.
- `cargo test --locked --workspace --features livewall/staging-support --lib --bins --test portable_core --test workshop_flow --test workshop_cli --no-fail-fast -- --test-threads=1`: **1,100 passed, 0 failed, 2 explicitly ignored**. The previously failed exact cap regression now passes; all other ordinary targets pass. No ignored hardware or actual-app/desktop E2E was executed, and the zero-test binary harnesses do not represent launches of the application.

| Suite | Passed |
| --- | ---: |
| App library | 735 |
| Portable core | 130 |
| Wire protocol | 36 |
| Scene | 150 |
| Workshop | 21 |
| Workshop integration | 4 |
| CLI unit | 12 |
| CLI fake Unix-socket integration | 12 |
| **Total** | **1,100** |

Actual App regression groups include shared display inventory/cache 4, MultiLive direct 5 and independent binding lifecycle 5, aggregate resource 3, GIF resource 2, local Lock/still safety 3, reference/local intent 3, scope ticket 4 and monitor inventory 11. The exact active update reservation/storage-ready gate test and corrected finite decoded resolution bound passed. These remain ordinary test harnesses with synthetic data or bounded fixture rendering—not live physical monitor/Space observation, two-display behavior, real current desktop setter or actual native UI user interaction. Prior pure Windows six-helper test evidence was for the separate earlier exact draft and remains separately recorded; the Mac ordinary suite includes the actual integrated final helper tests.

This completes final **native compilation/strict lint and ordinary safe test execution** for the isolated C1 draft. It does not claim actual physical multi-display renderer attachment or performance, native macOS wallpaper/Lock Screen changes, separately supported Lock/Both, actual app lifecycle/system restoration, actual older-profile migration, ignored hardware/E2E or C2 persistent assignment integration. The Mac currently has no second monitor for physical verification. Production updater activation, signing/keys/feed, packaging and publication were not performed here. Actual supervised runtime tests remain governed by the separate native checklist and fresh explicit user/host authorization.
