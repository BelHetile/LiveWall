# Phase 12A: truthful local Lock intent and scope boundaries

Base revision `6f0cdc400a26f7be8171b7bf28c8a86966e3a509`, branch `feat/in-app-updater`. The previous Phase 11 ordinary native suite passed 1,009 cases and its separate exact local default-feature package was verified; neither result was a final integrated physical single-display, separate system Lock Screen, or multi-monitor runtime test. The standalone Phase 10 supervised receipt-qualified A→B→original success was a separate explicitly bounded experiment.

## Checkpoint: validation plan

Scope A only: distinguish retained local Lock intent/preview metadata from verified operating-system Lock Screen assignment; retain legacy data without falsely reporting successful system changes. Preserve independent live Desktop behavior where supported. Test strict scope/authorization, stale identity and privacy boundaries rather than guessing native authority. Later multi-display renderer/topology, production activation and actual system-assignment work are **not included** in this checkpoint.

Planned checks after the exact integrated source freeze:

- Native/local Lock choice, explicit/local follow intent, source availability, privacy/sealing, persisted data and backward-compatible wire admission/refusal. Unsupported native Lock or combined assignment cannot partially change Desktop, create/protect/release an inferred native lease, or report verified success. Reference-only local preview or Lock intent must not cause unintended always-running validation/renders.
- Stable scope tickets must revalidate exact selected identity/revision at delayed action boundaries; stale reorder, malformed targets and missing selections fail closed. Dedicated static single-display authority remains isolated, disabled by default, and cannot be inferred from local-only Lock metadata. Preserve stage and update/ownership recovery-mode guards.
- Existing direct and independent stress/seeded tests, including earlier matrix/property, privacy transaction, updater and storage tests. Validate only synthetic data and fake socket or pure helpers; no actual native user session/Lock Screen setter, app lifecycle, or production update.
- Separately scoped official release preflight: the exact same pure production-activation constant is imported by runtime and by a compile-only assertion in both release gates. Check the actual frozen false value refuses publication without executing any app or reading signing material, and only a disposable synthetic copy with its fixture constant true compiles. Run the exact offline Ruby release-policy mocks; no checkout runtime flag flip, production activation, secret or remote action.
- When every owner confirms a freeze and the Mac is idle with fresh battery at least 70% and nominal thermal: compute exact source snapshot, check formatting/whitespace/localization, strict all-target lint in both `livewall/staging-support` and `livewall/test-support`, then one bounded ordinary offline native workspace test run (excluding ignored hardware/GUI/app E2Es). Capture separate per-target pass/fail/ignored counts, and compare the source snapshot afterward. Stop before another command if the power guard fails.
- If the Mac falls below the threshold, preserve exact source and record the deferred native checks without claiming success. A separately available Windows checkout may support the portable-only subset once the same source is verified there; do not infer native success from portable execution or cross-target typecheck.

The plan above preceded the automated validation recorded below.

## Final exact automated validation

Frozen Phase 12A source/test snapshot SHA-256 `0ab5b5b5bb825c00e2a5856935eabac47b1fdb12f596069d1466de48f274561a` (341 tracked/non-ignored source paths, path/mode/type/content hash with base revision) was identical before strict checks, before native tests, before release-policy fixtures and after all tests. The report below is the only subsequent reporting update. Battery 71%→70% on Battery Power, nominal thermal; ordinary native test and the small pure policy fixtures began and finished at 70%. No competing compiler at command start or native application/physical setter participation.

- Pinned Rust 1.97.1, offline, locked, cached dependencies. `cargo fmt --all --check`, `git diff --check`, and Russian localization `plutil -lint`: PASS.
- Strict workspace all-target Clippy `--features livewall/staging-support -- -D warnings` (9.70s) and independently `--features livewall/test-support -- -D warnings` (11.87s): PASS.
- `cargo test --locked --workspace --features livewall/staging-support --lib --bins --test portable_core --test workshop_flow --test workshop_cli --no-fail-fast -- --test-threads=1`: **1,025 passed, 0 failed, 2 explicitly ignored**. No ignored hardware or actual-app/desktop E2E executed; binary test harnesses with zero tests do not represent launches of the application.

| Suite | Passed |
| --- | ---: |
| App library | 660 |
| Portable core | 130 |
| Wire protocol | 36 |
| Scene | 150 |
| Workshop | 21 |
| Workshop integration | 4 |
| CLI unit | 12 |
| CLI fake Unix-socket integration | 12 |
| **Total** | **1,025** |

The ten new independent tests across seven actual modules passed. Together with the focused direct regressions they demonstrate, using synthetic model/source/command values only:

- Unsupported legacy native Lock and Apply Both routes return generic unavailability rather than a successful native response or partial Desktop operation; missing/private item IDs cannot be inferred. Legacy Lock scope and history round-trip, while setting/clearing local preview intent changes only the local metadata field.
- Missing/replaced/local-only preview intent and legacy history never choose, blank, protect or revert a native Desktop still; selecting a local frame of the same or another item does not affect the actual Desktop still time. Local-only references and legacy history do not trigger always-running runtime reconciliation; only an explicitly projected visible Desks reference can request verification. Legacy local preview/history cannot permanently block the dedicated quiet static-Screen plan.
- Scope tickets compare exact represented identity, not visual row index; seeded delayed/reordered selections, malformed/unknown raw targets, empty/opaque/duplicate/disconnected native keys and invalid scope choices cannot become the default implicitly. Primary assignment requires one exact, nonempty current known Space key and everywhere applies only to Default. Unverifiable old per-scope playlist bindings remain persisted but dormant: no rotation, erasure or misleading active control.
- Existing privacy-journal, storage/ownership, stale generation, typed Screen lease, stage and updater-hold, library/playlist, localized UI and fake-socket regressions continue to pass. No actual separate macOS Lock Screen effect, native selection/preview rendering, external reference mutation, app lifecycle or physical assignment was exercised by these tests.

## Official release activation preflight

Exact active-source `ruby scripts/test-release-policy.rb`: **10 runs, 180 assertions, zero failures/errors/skips**, 3.78s (offline mock/static policy tests). The compile-only `scripts/assert-production-updater.sh` refused the actual disabled activation constant with the exact Rust E0080 assertion and expected official publication requirement text; **PASS refusal**. A separate disposable copy of only the assertion and pure activation source with its synthetic test constant true compiled metadata successfully; **PASS positive fixture**, and the owned temporary copy was cleaned. The actual checkout constant remained false, and the same source snapshot was confirmed after both cases. Neither case executed an updater or any application or handled signing material. These small fixtures are reported separately from the 1,025 Rust tests.

## Boundary

Phase 12A truthfully treats Lock-related UI as local intent/preview data; it does not claim a supported separate operating-system Lock Screen or Apply Both setter. Multi-display native topology and renderer/assignment work in later phases, actual supervised integrated typed single-display operation, negative full-product staging/runtime and real older-profile migration remain separate validation requirements. The production updater activation gate stays false, including independent protected official-release preflight. There is no new optimized Phase 12A package, hardware transcode, ignored runtime E2E, app launch/install/Quit, system mutation, key/feed action or release publication in this checkpoint.
