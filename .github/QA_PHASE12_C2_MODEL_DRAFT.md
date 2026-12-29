# Phase 12 C2 — isolated model-only native validation

## Scope and source identity

This is the separate isolated model-only incorporation on exact C1 base `1d495e9fba497ed0e2d773e53b91249efce2f866`, not a change to the active B checkout or the negative-feature staging branch. The approved frozen 15-path patch adds typed, bounded saved placement records, exact legacy assignment resolution and lifecycle/selection/ownership protections. **Typed assignments are dormant model data in this checkpoint**, not new per-monitor runtime assignment wiring, CLI routes, UI controls, or a native wallpaper setter. Existing C1 renderer behavior remains the active runtime path. Restore/reset of primary legacy assignments does not silently erase the saved independent records; older releases can discard records unknown to their schema on save, so retain a compatible manifest and media backup before downgrade.

Exact frozen source/test SHA-256 snapshot (base revision, sorted 359 tracked/non-ignored source paths, path/mode/type/content hash): `559c9e6ca72f45d71822f64583a98e725ab98aa9dea4b84ab4166ec9337d8ba6`. The same snapshot was observed before strict checks, before ordinary test execution and afterward; this report-only write follows validation. Independent initial source review, workspace formatting and diff checks passed.

## Native Mac automated validation — PASS

Separately authorized awake battery work window on the MacBook Pro, offline, locked dependencies, pinned Rust 1.97.1, two build jobs, no competing compiler. Fresh battery and thermal guards permitted work (49%→48%, nominal thermal throughout). Native App harnesses linked. No installed app launch/quit, Stage action, actual host topology read, external key/feed, or system wallpaper change was performed for this test session.

- `cargo fmt --all --check` and `git diff --check`: PASS.
- `cargo clippy --locked --workspace --all-targets --features livewall/staging-support -- -D warnings`: PASS (16.97s).
- `cargo clippy --locked --workspace --all-targets --features livewall/test-support -- -D warnings`: PASS (15.48s).
- `cargo test --locked --workspace --features livewall/staging-support --lib --bins --test portable_core --test portable_scoped_model --test workshop_flow --test workshop_cli --no-fail-fast -- --test-threads=1`: **1,201 passed, 0 failed, 2 explicitly ignored**, 43.46s compile/link. No ignored hardware or actual-app/desktop E2E was executed. Ordinary test log SHA-256 `e5dfff4a9d49a9afd8130c0416573fc3e214531d36a667ce39e572051585b439`.

| Native host test harness | Passed |
| --- | ---: |
| App library | 750 |
| Portable core | 144 |
| Reduced actual scoped model harness | 72 |
| Wire protocol | 36 |
| Scene | 150 |
| Workshop | 21 |
| Workshop integration | 4 |
| CLI unit | 12 |
| CLI fake Unix-socket integration | 12 |
| **Total pass executions** | **1,201** |

App ordinary runtime 12.25s, portable core 3.94s, reduced scoped model 2.20s. The two main-binary test harnesses each ran zero tests and are not application launches. The repeated model test bodies in the App, core and reduced model harnesses are correctly counted as **pass executions**, not unique new tests. The preceding C1 native pass count was 1,100; this C2 run adds 15 App executions, 14 portable-core executions and the 72-execution reduced target, including repeated model tests and inherited model/hotkey coverage.

## Model-focused actual evidence

The actual integrated definitions and tests ran in all three applicable harnesses, rather than a native UI or renderer stub. The shared new model groups include one exact legacy assignment resolution test, eight scoped assignment tests, three direct scoped privacy tests, and two independent scoped privacy/alias/seeded tests. Coverage includes:

- Strict canonical non-nil display/Space keys, refusal of fallback/duplicate/alias/oversized records without truncation, bounded capacity and safe existing-row updates.
- Backward-compatible absence of the additive saved field, typed rows round-tripping, exact origin precedence, detached records and explicit empty bound playlists preserved, no cross-target history borrowing.
- Scoped shortcut proof invalidation across target/binding changes; private/reference fallback remains exact to the real origin and does not rewrite a cursor or manifest.
- Real Library playlist repair and removal-candidate integration preserving original state until durable commit, clearing only affected references/shortcut history and retaining empty bound membership. Actual storage migration test preserved dormant typed and legacy placement and safe history with synthetic owned files.
- Actual App staging and native static readiness guards reject unsupported authority rather than treating dormant records as a live desktop destination.

Previously, a **separate Windows reduced model proposal fixture** based on B `649c5a1809ffd41acac1d25b8a30d6be73632b04` ran 71/71 ordinary and strict on its final fixture-only patched variant `f867788392b7ee422f0f6cce618fc8bdecbc24eb30fdfc4ccefc9904c1af62dc` (portable model/hotkey proof only). The integrated native C2 target above actually ran **72/72**; these two results concern different snapshots/targets and must not be added as unique tests or treated as identical fixture results.

## Boundaries for release and later C2 integration

This checkpoint validates dormant typed persistence/model, synthetic transactional safety and ordinary native harness compilation/link/test execution. It does **not** make new typed per-monitor assignment controls, hotkey dispatch, timer/event routing, physical attachment, real OS setters, physical Lock/Both, actual privacy relock on native surfaces, two-display behavior, real sleep or energy measurements available or verified. The user's Mac currently has only one display. The future typed runtime/UI dispatch work needs separately reviewed exact topology/revision binding, no cross-target replay, privacy/lifecycle regression tests, and actual supervised physical verification when supported.

The prior three actual staged negative cases are separate native UI trials: C1 late-dirty refusal and pre-extraction Cancel, plus the test-only final prepared-authorization denial that intentionally retained a held disposable reservation without claiming cancellation. This C2 ordinary test run neither accesses nor resolves that held Stage state. Production updater activation, real earlier public-release migration through a disposable guest, packaging, signing and publication remain separate gates.

Source-only follow-up: `qa_live_allowed` is now compiled only for tests or test-support, matching its only callers and addressing the warning seen in the default-feature C1 package. Scoped formatting/diff verification passed; this precise cfg change has not yet been recompiled, and the preceding exact native/package evidence remains attached to its original tested source.
