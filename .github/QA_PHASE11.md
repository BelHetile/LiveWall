# Phase 11: typed default-Screen authority (opt-in)

Starting revision `38972e0f395f148d43c2b6ae0fcbed81e8867e66`, branch `feat/in-app-updater`. Phase 10 separately proved a supervised actual single-display/default-Space A→B→chosen exact restoration through the standalone test-only receipt-qualified helper and verified the exact local default-feature disabled-updater package inventory, ZIP and read-only DMG. That narrow standalone success is not a shipping runtime permission. The production integration must use its own freshly verified typed authority and leases, not any QA receipt or test helper.

## Independent verification plan

- Exhaustive and seeded typed single-Screen identity and strict wire/serialized schema: positive numeric default Space, sole physical screen and current user/boot/WindowServer authority, exact stable generation, canonical path and known public options, no opaque/synthetic/wildcard substitution. Unsupported/missing/changed fields, legacy untyped authority, stale or cross-epoch state refuse; no guessed recovery across a different graphical session, display, Space or user.
- Actual pure planner/lease/state helpers: pending durable ownership before any setter, dual exact readback and matching full source/target authority before confirmation, unknown/timeout/failed/stale terminal or incorrect options never release a possible lease, exact original full readback before restoration/retirement, and bounded cancellation/generation churn. Synthetic test values only; no native desktop query or setter in central tests.
- Explicit opt-in with default disabled and truthful status. Public one-screen route only; do not extend to Lock Screen, private media or multiple screens/spaces. Preserve ordinary per-Space behavior when exact native identity already exists, refuse unsupported cases, retain uncertain evidence. Staging and update recovery-held modes must remain inert; old settings and history must migrate safely. Test actual pure settings/policy and deterministic projection, not unverified production behavior.
- After source freeze, exact snapshot, formatting/strict lint in both production-compatible and staging configurations, bounded offline normal native/portable tests and link-only tests, separate synthetic fixtures if useful. No real app launch, host GUI/system mutation, production key/feed or release action. Any later actual production-default-Screen test requires a separate authorized isolated/native guard; the Phase 10 A/B evidence alone is not that test.

The plan above preceded the automated validation recorded below.

## Final automated validation

Validated an exact frozen Phase 11 source/test snapshot before appending this report: SHA-256 `ff0b1049f56865d56c25a5b6b1444b42ecf332025dc7098c89d347ed3235c468` (330 tracked/non-ignored source paths, path/mode/type/content hash with base revision). The snapshot was identical before strict checks, before native tests, and after native tests. Battery 74%→73% on Battery Power, nominal thermal throughout, no competing compiler at command start. No application was launched, quit, installed, or replaced; no wallpaper/Lock Screen or other system setter was invoked.

- Pinned Rust 1.97.1, cached dependencies, offline and locked. `cargo fmt --all --check`, `git diff --check`, Russian localization `plutil -lint`: PASS.
- Strict workspace all-target Clippy with `livewall/staging-support` and independently `livewall/test-support`, `-D warnings`: PASS (6.82s and 13.99s final checks). The new native Objective-C shim compiled as part of these Apple Silicon checks. Compilation is not actual native setter execution.
- Ordinary native tests: `cargo test --locked --workspace --features livewall/staging-support --lib --bins --test portable_core --test workshop_flow --test workshop_cli --no-fail-fast -- --test-threads=1`: **1,009 passed, 0 failed, 2 explicitly ignored**. No ignored hardware or actual-app/desktop E2E was executed. Binary test harnesses with zero tests do not represent launches of the application.

| Suite | Passed |
| --- | ---: |
| App library | 644 |
| Portable core | 130 |
| Wire protocol | 36 |
| Scene | 150 |
| Workshop | 21 |
| Workshop integration | 4 |
| CLI unit | 12 |
| CLI fake Unix-socket integration | 12 |
| **Total** | **1,009** |

New independent and focused coverage confirmed in the native run:

- 300 modeled combinations of image/video/GIF/scene/web, availability, managed/external storage, media playability and folder visibility; missing IDs refused. All 1,024 persisted quiet-placement combinations and 64 readiness fact masks, including stale raw assignment IDs and safe-history-only state. Exact opt-in default/legacy/staging rejection and all 73 wire request variants under staging and update-reservation policies; privacy recovery refuses the new native routes.
- 512 generated typed authority/source/public-options cases with ten separate epoch mutations, eleven source identity/hash/kind mutations and five option mutations per case. Strict shape and missing/duplicate/unknown fields, malformed types and numeric bounds; semantic option comparison alone is not proof of full native restoration.
- 256 mixed exact typed/ordinary legacy lease generations: opaque/raw empty identities disjoint; no unknown typed pending supersession; generic URL confirmation, stale epoch/token/path and stale abort refuse; generation-specific no-call abort retains the confirmed predecessor, and exact new-epoch restoration cannot release another epoch's lease. Stage ledger schema refuses native lease records, and owner/duplicate/invalid shape tests retain fail-closed behavior.
- Actual pure plan expiry/consent, durable requested/active/restoring record validation, three consecutive equal readbacks, miss/reset/watch cancellation and authority loss retaining the lease. Owner-only bounded static journal exact publication/read/clear and bootstrap missing-ledger refusal tested in temporary fixtures. This is not a physical readback, setter, or power/session transition test.
- All 56 opt-in/phase/busy/revision presentation combinations; no reported verified state from request alone. Held native static lease blocks Lock/Both but preserves the independent live Desktop scope. Sealed Desktop diagnostics omit raw paths without guessing public ownership, and Windows diagnostics hide sealed, stale and malformed item identity. All tested without a system wallpaper change.
- Explicit wire consent and bounded proof tests; CLI positive/default refusal through the synthetic Unix sockets only. Existing seeded cases remain in the scheduled safe regression suite.

## Release boundary

The dedicated default-Screen route is **opt-in and off by default**, only for explicitly confirmed single-current-screen public managed static media with exact, freshly proven original and physical/session authority. It is not a per-Space UUID workaround, automatic/playlist/Lock Screen assignment, multi-display support, or permission to overwrite an unknown background. Test/staging-support and production override paths cannot invoke the new native setter. The prior physical trial was a separate standalone test-only experiment. Actual operation and restore on the final production-style Phase 11 binary have **not** been run in this validation; a separate supervised, explicit isolated native test remains necessary. The product updater's production installation gate remains false. No optimized Phase 11 package, hardware transcode, ignored runtime E2E, new signing-key operation, feed or release publication is claimed here.
