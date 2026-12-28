# HTML functionality parity: test plan and evidence

Baseline: `55d1c3656ff2152e161bc38fdb6e1edc74b4032f`, branch `feat/in-app-updater`. The previous ordinary playlist/Sparkle results remain in [QA_UPDATER_PLAYLISTS.md](QA_UPDATER_PLAYLISTS.md) and [QA_SPARKLE.md](QA_SPARKLE.md). This document records the broader time-of-day, weekly, behavior/settings, and UI functionality work separately. A planned test is not a pass.

## Deterministic coverage matrix

| Area | High-value assertions | Layer |
| --- | --- | --- |
| Timer/manual playlist | Per-assignment interval and independent deadlines; auto/manual/off semantics; ordered wrap, shuffle without immediate repeats, deleted/inaccessible candidates, precedence over legacy rotate, no busy loop or catch-up after sleep | Model and runtime unit, selected native playback |
| Daily schedule | Stable slot UUID and member UUID, midnight boundary, minute 0 first; 05:59 / 06:00, 17:59 / 18:00 and 23:59 / next-day 00:00; equal division of 1, 7, 11 (non-divisors of 1440) and max validated slots with complete nonoverlapping coverage; reorder/edit/removal of first/last; rejected duplicates, zero-width intervals, invalid minute, foreign item, invalid identifiers; empty schedule explicitly no fallback | Model, pure timeline editor, injected-clock runtime, IPC |
| Weekly schedule | Monday-index 0, seven entries, Sunday→Monday rollover and year boundary; empty day holds/clears as specified without unrelated fallback; missing/removed members handled deterministically | Model, runtime, IPC |
| Civil clock | Europe/Warsaw spring transition 2026-03-29 nonexistent local hour, fall 2026-10-25 repeated local hour; local date/timezone changes and sleep/wake evaluate current segment without replaying missed transitions; stale callback generations cannot advance a replacement plan | Injected civil/monotonic runtime clocks; no OS timezone or clock edits |
| Playback wait and pause | Timer mode only: waiting for the actual active video's next loop boundary; ignore old video/callback and obsolete wait after plan/target changes; image/GIF/web/scene or paused/failed/unloaded video cannot starve transitions. Calendar modes follow current civil state instead of postponing boundaries. Change-while-paused toggle plus remaining pause reason aggregation; no global hotkey rebind on invalid/conflicting edits | Engine/runtime pure tests; constrained synthetic runtime where possible |
| Per-Space and privacy | Default vs exact Space override, explicit empty binding, independent cursor and schedule; whole mixed locked playlist redacted, preserve raw cursor, private slot/member names and IDs absent from public reports; hidden scheduled references cannot leak through transitions, UI sheets or delayed callbacks; never rotate unrelated fallback | Model/runtime/UI pure tests, isolated IPC, guarded single-current-Space playback |
| Settings | Legacy defaults (pause on Low Power Mode preserved, mature content off, window tint on), narrow nested appearance patch independent of wallpaper tint, rule scopes, invalid merge is atomic, app_rules replacement, locale and restart, no login/global system mutation | Pure model/rules and native no-playback IPC |
| Library/editor | Stable item/playlist/folder UUID and revision across sorting and delayed menu actions; same titles allowed without editing wrong item; reject stale/deleted targets and private mutations; member removal keeps source files; clipboard/drop captures correct destination; timeline controls and accessibility names survive locale/resize | Pure model/UI, native IPC, bounded GUI/keyboard checks |
| Protocol/CLI | Existing v1 command shapes retain defaults; strict tagged schedule and optional fields; malformed array/UUID/interval/boolean, duplicate/colliding/clear semantics; actual fake-socket CLI payload, ordered UUIDs | Portable protocol/CLI and actual fake IPC |
| Capacity and fault recovery | Existing playlist count/member/aggregate caps and bounded randomized revision mutation, new schedule slot bounds, invalid state normalization/idempotence, concurrent same-revision attempts, persistence/restart | Deterministic portable/native tests; no unbounded fuzz or real data |

Tests must not change global time, timezone, screen lock, Touch ID, login items, production Steam account, or installed app contents. Real desktop application is limited to the approved exclusive synthetic fixture session with restoration and original app restart. An app E2E is opt-in; before and after each, verify no competing LiveWall process, physical wallpaper URL fingerprint and original personal settings/library fingerprints. A read or process-list failure is a refusal, not evidence that the desktop is idle. No production update credential is created or used.

## Later phase: library location migration and no-copy policy (design only)

Current code stores absolute `Item.path` values and a single `Paths` base for settings, metadata, managed media, thumbnails, persistent stills, private content, tools and incoming jobs. The process-only `LIVEWALL_DATA_DIR` override is not a location preference. `Paths::ensure` creates/chmods paths; `privacy::relocate` renames the current item path into managed visibility directories; optimization/rotation may replace media; remove uses managed-parent checks. Ordinary persistence currently logs some failures rather than guaranteeing a failed request. A simple path rewrite or turning Copy into Reference is therefore unsafe.

### Transactional managed-media migration

1. Keep a fixed private, application-owned bootstrap/control root for account/tools configuration, settings, durable library manifest, owner lock and migration journal, Incoming, Icons, Thumbs and persistent Stills. Migrate only managed public/private Wallpaper media, not this identity/control root; choose a fresh app-owned child directory with an ownership UUID marker under the destination selected by the user. Never chmod, delete or recursively manage the selected parent. Require explicit selection and confirmation with estimated bytes/available space, paths, caveats, and whether to retain the original. Reject ambiguous/incomplete/symlink/overlapping roots and other-owned/nonempty targets without a verified existing migration marker; don't silently replace or merge them.
2. Hold an exclusive data-root owner lock independent of the selected IPC socket. Freeze new imports, Workshop/download, optimization, rotate, thumbnail/still workers and relevant mutations; settle/cancel them safely. Stop/reopen only necessary surfaces and close path-bound handles. Inventory managed public/private wallpaper media including package directories; verify separately that fixed-root safe stills and icons/cache associations stay valid, and distinguish regenerable caches from irreplaceable bytes. Preserve private access permissions/hidden/no-index metadata; block unsupported destination filesystem permissions and external references. Do not copy Steam credentials/helper executables merely to relocate wallpaper media.
3. Preserve the old root and manifest throughout staging. Same-volume rename alone is not a cross-volume transaction. Copy to a dedicated owner-marked incomplete destination; no symlinks, path traversal, special files, collision or source changes. Check bounded file counts/sizes, free capacity including reserve, copy verification by size/hash, durable data and metadata fsync, expected permissions and manifest consistency; abort safely on failure. Prefer managed-relative paths internally with UUID ownership; only rewrite existing absolute paths after canonical, owned, regular-file/directory and UUID validation.
4. Commit new root/generation and manifest/pointer as one durable atomic switch in the fixed bootstrap filesystem, fsync parent/journal as required. Crash before this point retains old authoritative data; incomplete staging is recoverable only with exact ownership marker. Crash after this point loads verified new root and resumes finalization idempotently. Never use a fallback empty library if the new disk is missing; enter explicit recovery/relink/rollback using the known old snapshot. On restart inspect journal before generic incoming/unfinished cleanup. A failed store write must report an error rather than acknowledge migration success.
5. Reopen/rebind native surfaces from the new root and ensure references to persistent desktop/lock-screen stills cannot become dangling before any old-root deletion. Updating real OS wallpaper/lock-screen is a separate authorized operation; defer cleanup if still referenced. Keep old data as verified rollback backup until the user expressly approves deletion after success. Remove only files/dirs owned by exact transaction and generation; retain both intact on uncertainty.

**Fault-injection matrix (future isolated tests):** destination same root/parent/child, existing unrelated data, symlink/escape, hardlink/special file, same UID stale ownership token, multiple sockets racing same storage, read-only/no space/permission loss/disconnect, file modified during copy, cancellation before/after each state, restart at every journal step including committed pointer, corrupt or missing journal, corrupt manifest/hash mismatch, preservation of old snapshots and unrelated sentinels, private POSIX/hidden/no-index flags on supported destination, unsupported filesystem refusal, source media becomes unavailable during migration, no split-brain writers, rollback after failed native rebind, user-confirmed cleanup recheck that system still references and jobs no longer use old root. Tests use tiny temporary roots, injected I/O failures and isolated subprocess interruption, not the user's storage volumes or permissions.

### Import without making a managed copy

Introduce explicit owned/reference metadata, not just an absolute external path. Copy/no-copy preference applies to future selected imports only, never silently converts existing ownership or moves existing media. Legacy managed files retain the current Copy behavior only after canonical ownership/UUID validation; absent new ownership metadata cannot grant destructive managed authority to an arbitrary or forged legacy absolute path. For explicitly chosen supported local regular image/video/GIF files, store stable authorized source identity/path (security-scoped bookmark where required); no mutating/deleting/moving/optimizing the original. Removal forgets metadata and only LiveWall-owned caches. Optimizing/rotating references must use a distinct managed derivative or an explicit confirmed copy; no writeback. Scene/web bundles, Workshop/download imports, and dangerous/ambiguous folder assets keep verified managed ownership and existing package containment. A reference does not make the original private: moving a reference into a locked folder is refused or offers explicit managed-copy conversion with clear warning that the original remains external. Existing user file is never silently removed after copy. Missing external files become unavailable, are skipped by scheduler/manual selection, and can be re-linked explicitly; do not delete item ID/playlist membership automatically or follow a replaced path to another file without validation. Track runtime source availability separately from durable codec/playability and ownership. Valid changed contents of the same authorized source invalidate metadata/thumbnail/still caches using source identity, byte length and nanosecond mtime; a replaced inode or missing path requires explicit relink. Use bounded availability checks/relink, not continuous full-library polling.

**Future reference regression matrix:** Copy default roundtrip, Reference source hash unchanged on import/play/remove/optimize/rotate and folder attempts; no duplicated managed bytes unless derivative requested; duplicate references and UUID independence; private/reference denial and copy conversion failure; path replacement/disconnect/rename and restart; unsupported file/scene/web/Workshop reference rejection; symlink/special/nonregular refusal and containment; no-copy deletion never removes external file even if path resembles the managed root; cache only cleanup; stale thumbnails/stills cannot publish after visibility changes. Source and unrelated sentinel integrity must be checked before/after every test.

No location migration or no-copy source change is implemented in this phase.

## Continuous bounded regression

`.github/workflows/regression.yml` is separate from build/release publication. Once the workflow is on the default branch, GitHub Actions schedules Ubuntu portable formatting/lint/tests Monday–Saturday at 04:17 UTC, and the same portable coverage inside the full safe native macOS lint/test job on Sunday at 04:17 UTC. Manual dispatch runs portable tests, with optional native coverage. Read-only repository permissions, pinned checkout without persisted credentials, bounded 20/30 minute jobs, same-ref concurrency cancellation and disabled incremental/debug output prevent an unbounded local or hosted runner. It does not publish releases, upload signing secrets, operate a GUI, run ignored/live-network tests, install LiveWall or exercise the user's system. The existing per-push Build workflow remains the package gate.

The new portable cross-domain property test executes 320 mixed calendar and membership edits per seed, independent minute-by-minute schedule expansion against production lookup, stale and invalid edit atomicity, revision invariants, and 40 durable save/reload cycles. A default fixed seed is reproducible; scheduled GitHub runs vary it from the run ID (nonzero decimal u32) and print the precise reproduction command:

```sh
LIVEWALL_QA_SEED=2734252471 cargo test --locked -p livewall-core-tests --test portable_core \
  seeded_calendar_edits_and_restarts_match_the_minute_oracle -- --nocapture
```

Local first run seed 2734252471 passed, 0.57 s; separate seeds 1 (0.60 s), 3735928559 (0.48 s) and 4294967295 (0.49 s) also passed. Four distinct seeds cover 1,280 mixed edit steps and 160 durable save/reload cycles. The exact scheduled portable test selection (seed 1) passed locally on macOS: 187 executions (121 core, 30 protocol, 21+4 Workshop, 5+6 CLI), zero failures; strict portable Clippy passed. These executions overlap the full native suite and are not unique-test counts. Workflow YAML, read-only permissions, exact cron strings, timeouts and shell block syntax were validated locally; no remote dispatch or hosted Linux/macOS schedule execution was performed. Scheduled runs depend on the default branch, GitHub Actions availability, billing/usage and inactivity policies. This is continuous regression testing, not autonomous source modification or repeated exhaustive manual code review.

## Final run

### Final normal native suite

Apple Silicon MacBook Pro, pinned Rust 1.97.1, locked dependency graph and cached registry (offline Cargo), serial tests. Workspace format, strict Clippy including all opt-in targets, Git diff whitespace, all 3 CI workflow YAML files and 35 embedded shell blocks, packaging script syntax and application/Russian locale plist lint passed.

```sh
cargo clippy --workspace --all-targets --locked --features livewall/test-support -- -D warnings
cargo test --locked --workspace --features livewall/test-support --lib --bins \
  --test portable_core --test workshop_flow --test workshop_cli \
  --no-fail-fast -- --test-threads=1
```

| Target | Passed |
| --- | ---: |
| App native unit | 443 |
| Portable core/model | 121 |
| Protocol | 30 |
| Scene | 150 |
| Workshop unit | 21 |
| Workshop integration | 4 |
| CLI unit | 5 |
| CLI fake-socket integration | 6 |
| **Normal final total** | **780** |

Zero failures in final normal run; two app tests intentionally ignored (live public Steam metadata and opt-in synthetic hardware smoke, latter run separately). The first complete run found an incorrect deterministic time-zone test expectation: 07:00 UTC on 2026-03-08 is the previous day 23:00 Pacific, not midnight. The test fixture was corrected to assert that actual previous-day segment and a separate true Pacific 00:30 versus UTC 08:30 segment; production scheduling was not changed to satisfy the incorrect test. Final DST gap/fold/time-zone/countdown case and all remaining tests passed.

This run includes guarded source/staged import cases (direct managed file, symlink/hardlink aliases, independent external hardlink copy, identity/collision/stale completion, private scratch and leaf symlink fail-before-chmod/cleanup), scheduler calendar and timer safety, video watchdog/rate-change/callback generation, private shortcut collision, private projection and tile departure, stable UUID/context menu, actual draft timeline boundary checks, localized settings/rules and compact status popover privacy/transport projection. The previous baseline counts and focused/repeated portable subsets are not added as unique tests.

The separate native VideoToolbox/FFmpeg hardware smoke passed (2.23 s, generated media fixtures present; not a missing-fixture skip). All nine opt-in app E2E executables and the installed Workshop-scene integration linked. Linking is not an actual app/desktop or installed external scene execution. All 11 synthetic installer/rollback mock cases passed, without installation or touching real Applications. Final package and actual app session results are recorded below separately.


### Final local signed package

Non-installed native Release build completed in 56.14 s; local QA v2.3.0/108, ARM64 application executables, checksum-pinned official Sparkle 2.11.1 framework, plist and strict nested code signatures verified. Deliberately absent production `SUFeedURL`/`SUPublicEDKey`; no production secret, publishing, update installation or notarization. Executable SHA-256 `5f4819b1e1df1d596e9e372f5a4a0af2db4794e9069302a8ec7c64b68d738827`.

Complete `scripts/test-sparkle.sh` passed again, 58 signing/validation fixture actions and 13 package checks (74 PASS lines including prepare/cleanup/summary). ZIP structure preflight, real extraction, strict nested code signatures and ARM64, DMG verification, read-only/no-browse mounting, strict mounted app verification, detach and SHA256SUMS verification passed. Local QA archives are not published assets:

| Artifact | Bytes | SHA-256 |
| --- | ---: | --- |
| LiveWall-macOS.zip | 7,935,775 | `6f19ea4a9ba3d7f0e7ce07ff5f9657fe2bdec05e4a5fc9ed82bcf34d9333bd47` |
| LiveWall.dmg | 8,492,110 | `c71dc3055a70d2d4b7e6cb4af16f281f15f7d858d930ed8a93df81ecc13451df` |

This candidate was made in the isolated checkout only. The prior production application is not replaced.


### Actual isolated full-app IPC run

The console was verified awake/unlocked/current; after previously authorized ordinary Quit of the installed app, an exclusive native session was handed off. Fourteen selected E2E cases were each actually launched against temporary profiles and generated synthetic files. All passed, and before/after every case the read-only wallpaper URL and original user library/settings fingerprint guard confirmed no change and no remaining LiveWall process. No test assigned a playable wallpaper, triggered a global hotkey or touched a production update/Steam account.

| Actual E2E selection | Time |
| --- | ---: |
| `e2e_wallpaper_tint::new_user_can_change_restore_and_persist_the_wallpaper_tint` | 2.04 s |
| `e2e_ipc::ipc_empty_library_server_lifecycle` | 2.15 s |
| `e2e_ipc::ipc_workshop_rejects_nonpublic_destinations_before_downloading` | 1.21 s |
| `e2e_ipc::ipc_library_import_to_private_folder_never_uses_public_storage` (extended direct/symlink/hardlink + independent external hardlink copy) | 2.30 s |
| `e2e_adaptive_fps::adaptive_frame_rate_targets_and_disable_survive_restart` | 1.70 s |
| `e2e_ipc::ipc_public_folder_identity_and_members_survive_restart` | 2.17 s |
| `e2e_updater::isolated_user_without_update_configuration_has_disabled_localized_controls` | 2.16 s |
| `e2e_playlists::playlist_order_revision_and_member_deletion_survive_restart` (original additive v1 wire shape) | 1.94 s |
| `e2e_playlists::mixed_private_playlist_is_redacted_and_cannot_be_edited_while_locked` | 2.93 s |
| `e2e_phase2::daily_schedule_rejects_invalid_edits_and_repairs_removed_members_across_restart` | 2.33 s |
| `e2e_phase2::weekly_manual_timer_options_and_explicit_clear_survive_restart` | 1.62 s |
| `e2e_phase2::private_calendar_projection_and_stale_mutations_do_not_disclose_slot_or_member_metadata` | 2.89 s |
| `e2e_phase2::settings_rule_tint_and_workshop_preferences_are_atomic_and_persist_across_locale_restart` | 2.27 s |
| `e2e_phase2::library_rename_uses_stable_uuid_and_never_renames_or_deletes_user_source_files` | 2.41 s |

The private import case verified direct managed private asset, symlink alias and same-inode hardlink alias are rejected with generic Locked while unlocked and locked; no title/UUID/path leaked in the response, public media/thumbnail dirs stayed empty and original private bytes/thumbnail unchanged. The independently owned external hardlink remained importable as a new managed UUID; removing the copy preserved both external links. The new calendar tests verified exact stable slot identities, atomic revision and malformed schedule refusal, repair of first segment to midnight and explicit empty daily/weekly behavior without assignment, Timer/Weekly/Manual options and explicit clears, global shortcut conflict without a new binding, full redaction of mixed private schedules, settings defaults and invalid mixed patches, preserved independent tint paths and EN/RU across restart, and same-title/Unicode stable UUID rename with stale/locked refusal and source integrity.

**Final native automatic execution total: 795 (780 normal + 1 hardware + 14 actual isolated app E2Es), zero failures.** Separate: 11 installer mocks, 58 official Sparkle signing/validation fixture actions, 13 package checks, and extra repeated seeded portable runs documented above. Prior edition results are not added as new or unique counts. The desktop/profile guard remained valid at exclusive handoff to the separate manual QA operator; actual calendar playback/GUI and restoration of the original app are recorded in the separate session evidence.

### Scope limits and remaining work

- Actual civil schedules, video-end callback state and timezone/DST behavior were tested deterministically; the native manual session uses only the actual local clock and synthetic wallpapers and does not change the OS clock, timezone, login items, real lock screen, Touch ID, authenticated Steam or production update settings.
- Full external installed scene corpus, actual multi-display/other-Space behavior, accessibility compliance and long overnight energy use are not established by these tests. Runtime and UI behavior for the final candidate must be distinguished from previous release measurements.
- The managed-source guard protects app-managed paths, aliases and direct managed regular-file hardlinks using canonical/identity checks and private scratch; it is not a comprehensive sandbox against an adversarial same-UID filesystem actor or every recursive external web asset alias. No filesystem security boundary claim is made.
- Library location migration and external-reference imports remain the distinct future implementation described above; do not treat the design/fault matrix as an implemented preference.
- A production embedded update public key and protected release signing configuration are still required for real Sparkle rollout. Scheduled CI is locally syntax/command validated and will run only after the workflow is on the default branch; no remote schedule/dispatch or external publication occurred.
