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
