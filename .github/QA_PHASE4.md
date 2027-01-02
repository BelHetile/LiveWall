# Phase 4: visible references, durability and UI regression

Starting revision `0b19818b7e64792dd8532f203146241f5636530a`, feature branch `feat/in-app-updater`. [Phase 3 automatic results](QA_STORAGE_STAGE.md) established 850 successful native cases, including 20 guarded actual-app IPC cases. The native manual Phase 3 session was separate: its [GUI report](QA_PHASE3_GUI.md) records the actual observations and unexpected termination rather than treating linked code as a GUI pass.

## Verified source risks and scope

- Existing external references are deliberately Unknown after initialization. With no applied wallpaper, assigned playlist or automatic rotation, the active-reference timer alone does not validate library rows. Native UI must initiate bounded verification of actual visible and selected references; querying `LibraryList` triggers validation and would mask the missing native hook.
- Reference check bookkeeping must track only live reference UUIDs, not an unbounded history of deleted items. Late A→B→A, deleted or changed fingerprint completions must not authorize old media, retain stale records, or consume a newer job. Maximum concurrent verification remains bounded; no periodic hidden-window filesystem scan.
- Ordinary saves must not present disk failures as committed changes. Explicit unsaved state, retry and recovery distinguish failure before durable replacement from an ambiguous acknowledgment after the rename. Removal must retain all owned media and external original bytes when commit fails; after an ambiguous committed manifest, retain both media and the authoritative on-disk snapshot and require reopen/recovery.
- A running control-root owner must write only its locked canonical directory even if the lexical parent alias is retargeted to a different directory with unrelated data.
- Real lock-screen/desktop operations are not ordinary unattended IPC test cases. Apply Both, Desktop-only, Lock follow/explicit fallback, playlist scheduling and stale action validity need pure/model test coverage; actual GUI and desktop behavior needs a separately approved synthetic session.

## Supplemental actual IPC regressions (opt-in)

Every fixture creates its own new temporary control root, socket and generated files. No regular test starts a full app or operates on actual user wallpapers, settings, credentials, updater keys, system authentication or lock screen. Run these only after the installed process has been ordinarily quit with explicit authorization and the guard confirms current awake/unlocked console, exact stable settings/library/install/desktop fingerprints, absent real transient swap-state and no LiveWall process. Verify these between cases and stop on ambiguity. Normal installed-app swap state may be recreated only on normal restoration; never delete or rewrite actual user data to satisfy the guard.

### Save and remove fault injection

The test-support build must receive the explicit fixture-only save-fault enable environment variable; tests write a one-shot marker inside the exact canonical disposable control root. Marker values distinguish settings/library and before/after durable rename, not simulated low disk on the user's actual filesystem. Verify that a test-support launch without the enable flag ignores the marker. Successful ordinary retry and restart must persist exactly the pending snapshot; if the next attempt also fails, dirty state must remain.

- `e2e_persistence::ordinary_settings_and_library_save_faults_report_dirty_and_retry_exact_snapshot`: prior saved settings bytes remain exact on before failure; in-memory edit reported dirty/error, explicit retry fails without clearing dirty then succeeds. After-rename error already has the changed durable snapshot; retry writes the same state. Repeat for metadata-only library rename, preserve original and managed file identity/bytes/mtime/mode; restart checks final settings and renamed title. No-enable marker remains untouched.
- `e2e_persistence::unsaved_playlist_revision_is_visible_and_retry_does_not_duplicate_or_revert_edits`: before failure preserves saved manifest, in-memory list reflects actual new ordered membership/name/revision; old revision cannot override it; retry+restart stores exactly one list with one revision increment.
- `e2e_persistence::retry_commits_one_dirty_document_and_retains_the_other_on_a_second_failure`: deliberately dirty library and settings independently; matching settings fault does not consume on library save; one partial retry commits library but leaves settings dirty and old settings bytes, final retry commits only settings without reverting the successful library snapshot. Both survive restart.
- `e2e_persistence::transactional_remove_retains_all_bytes_on_failure_and_freezes_after_rename_until_restart`: mixed managed and external removal before failure leaves both metadata rows and exact original/owned/thumbnail bytes+identity intact. Simulated after-rename error leaves new authoritative manifest and all bytes retained; mutation/retry fail in recovery, quit/reopen does not overwrite that manifest with stale memory. Old orphan media intentionally retained; subsequent successful newly managed removal still works. No manual delete of data in recovery.

The after-rename marker simulates ambiguous acknowledgment after a real durable commit, not a physical disk failure or power-loss guarantee. Unit-level persistence stages and ownership checks are separate from these end-to-end App response tests. Ordinary metadata failure and destructive transaction behavior must not be conflated.

### Ownership and reference identity

- `e2e_storage::control_parent_alias_retarget_cannot_redirect_running_writer_to_another_manifest`: A and B are fresh contained fixture directories with unrelated sentinel data in B. Acquire control through parent alias A; retarget only the alias to B while running; metadata and settings mutations still save canonical A, B unchanged/no owner lock created. Second writer using canonical A and another socket still refused; normal reopen of A proves the durable original.
- `e2e_references::same_inode_reference_reappears_and_reprobes_content_without_changing_uuid_or_membership`: temporary exact file rename out/back (same inode), unavailable then available without relink, durable accepted identity unchanged; insert a valid PNG metadata chunk in place to force changed fingerprint without new inode. Correct re-probe updates fingerprint but preserves title/UUID/playlist order and original source bytes as explicitly written by the test. No copy into managed media. This intentionally invokes explicit LibraryList verification and is *not* proof of native viewport behavior.

## Native viewport/projection and bounded performance protocol

Use pure selection/geometry/model tests for deterministic limits first. A large synthetic projection test should cover sizes 128, 512 and 1,024 rows, with stable UUID ordering, identical sort keys/unknown metadata, private folder/playlist projections, and nonoverflowing totals; assert exact reference-check high-water cap, eventual progress beyond 16, selected priority and no stale removed/hidden work. A deterministic 1,000 add/remove/late-completion loop should leave no historical UUID entries. Do not mark native artwork, actual battery use or GPU rendering verified on these pure tests.

A separate actual native UI case needs only 32–64 distinct generated local PNG references (copy disabled for future additions, automatic rotation disabled, no active wallpaper assignment or selected schedule). After closing/reopening the disposable app, **do not call LibraryList or other explicit source verification while observing first visible rows**. Observe current viewport art and availability, scroll to >16 total rows, select Inspector/Stage, close/occlude and reopen the window; only afterward optionally use IPC for diagnostics. Measure count of visible approved requests and maximum concurrent workers if observable, not generated test-only media size as RAM. Sealed/private or removed IDs must never be displayed/read merely because a stale viewport completed.

If the console is available and the owner has authorized the exact isolated session, measure larger fixture batches separately (128/512/1,024 only if prior smaller sample succeeds, stop on policy or guard failure). On identical synthetic source PNGs and same settings, take bounded initial/warm window-open, narrow search, scroll, Stage↔Inspector switch and hidden/reopen series. Each series 5–10 samples over seconds with median CPU/RSS and min/max; measure initial visible-response latency and settled CPU, not entire-machine power as app energy. Distinguish retained `NSImage` and row/view counts from actual decoded backing/Metal/WebKit memory and avoid forcing long runs or battery depletion. Collect same profile size/viewport and image dimensions, no issue of real user wallpaper changes. Pure no-time-threshold tests detect logical bounding and correctness; elapsed measurements are diagnostic to motivate a viewport-first thumbnail/cache policy rather than an arbitrary unstable wall-clock CI limit. Full row virtualization and global GPU budget changes require their own measured baseline and regression for drag/drop, accessibility order and filtering.

Existing [performance protocol](QA_PERFORMANCE_PROTOCOL.md), [native Sparkle host QA](QA_SPARKLE.md) and [prior deep-review residuals](QA_DEEP_REVIEW.md) remain applicable. Actual native timer wait-video-end, loopback updater wrong-key/unsigned/tampered appcast/downgrade/503/retry and opt-in restart persistence, Stage GIF/video/scene stale frame cycles, multi-display, real OS lock and genuine GPU/watts are separate future verification levels. No unattended self-update, authenticated Steam or real user data migration in this test phase.

## Recurring portable regression

Existing scheduled portable and weekly Mac offline-safe CI keep the same read-only permissions, frequency and timeout. The protocol mutation corpus (512 mutated valid requests + 512 arbitrary bounded byte inputs) now also consumes `LIVEWALL_QA_SEED`, with original nonzero fixed default unchanged. Log actual seed and failing corpus/index plus a one-command reproduction; the calendar/reference seeds and tests remain intact. CI already tests packaging per build/release; do not turn scheduled regression into recurring app installation, GUI, external network or production signing activity.

```sh
LIVEWALL_QA_SEED=1 cargo test --locked -p livewall-proto \
  seeded_wire_mutations_preserve_round_trip_for_accepted_requests -- --nocapture
```

Targeted portable protocol property runs using seeds 1, 3735928559 and 4294967295 each passed (1,024 bounded inputs per run, 0.01 s / 0.00 s / 0.00 s); the normal protocol suite additionally covers the original default seed. The seed reruns overlap the normal test count.

This document is a test design until actual execution results are appended. Linked ignored tests, syntax checks, fixture-only fault injection, real native UI and packaged release verification are separate evidence.

## Final automated normal validation

Apple Silicon MacBook Pro, pinned Rust 1.97.1, offline locked dependency cache. Full workspace format/diff, native all-target type check and strict Clippy including test-support targets passed after scoped mechanical compile/lint fixes (AppKit macro selector/BOOL/retained-color and pointer types, unused imports, pure helper formatting). No runtime assertion failures in the final regular suite. Application and Russian localization plist parsing, relevant shell/Python syntax, all three workflow YAML files and all 35 embedded shell blocks passed.

```sh
cargo clippy --workspace --all-targets --locked --features livewall/test-support -- -D warnings
cargo test --locked --workspace --features livewall/test-support --lib --bins \
  --test portable_core --test workshop_flow --test workshop_cli \
  --no-fail-fast -- --test-threads=1
```

| Target | Passed |
| --- | ---: |
| App native unit | 516 |
| Portable core/model | 125 |
| Protocol | 32 |
| Scene | 150 |
| Workshop unit | 21 |
| Workshop integration | 4 |
| CLI unit | 7 |
| CLI fake-socket integration | 8 |
| **Normal final total** | **863** |

Zero failures; two expected ignored App tests (live public Steam metadata and opt-in hardware smoke). Actual generated-fixture VideoToolbox/FFmpeg hardware smoke selected separately passed (2.28 s, actual 60-frame transcode output; not a missing-fixture skip). All **12 opt-in App E2E executables** now link, including persistence; external Workshop-scene integration links but is not executed. All 11 synthetic installer/rollback mock cases passed, no actual Applications install.

New verified native deterministic coverage includes:

- `removed_reference_churn_prunes_state_and_late_workers_release_only_actual_permits`: 1,024 historical UUIDs and exact pending ownership/cooldown purge, stale deliveries cannot recreate entries, one coalesced reconciliation at a time; `selected_then_unknown_viewport_sources_never_starve_behind_known_rows`: 48 candidates, first16 and subsequent Unknown tail, selected priority and deduplication; UI viewport Unknown-first and known-candidate rotation independently verified.
- `large_visible_projection_has_deterministic_order_and_accurate_known_sizes`: 128, 512 and 1,000-row actual pure UI projection/sort/known-size cases, not a native renderer or RSS benchmark. Large viewport geometry, stable playlist order, aggregate saturation, revision-bearing daily/week/anchored-drop controls, stale displayed Lock follow and status popover target/revision/shuffle cases also passed.
- `dirt_and_recovery_latch_independently`, `canonical_control_root_is_not_retargeted_by_a_parent_alias`, settings corruption/failed backup/nonregular alias refusal, verified owner replacement and durable candidate commit tests; `removal_manifest_candidate_preserves_original_until_commit_and_repairs_all_references`, `apply_both_candidate_is_atomic_and_ordinary_target_change_keeps_explicit_lock`: pure state and temp-only filesystem checks, not actual installed app or system Lock Screen application.
- `unavailable_timer_reference_temporarily_shows_remaining_member_without_mutating_cursor`, `unavailable_explicit_lock_without_desktop_requests_safe_revert`: pure effective source resolution and raw cursor retention. Managed renderer ownership at open, same-path replacement/stale still rejection, swapped Stills/Thumbs cache directories never read/write/sweep external originals, preflight fixed cache/tool/icon/media/scratch aliases and nonregular leaves all passed.
- New protocol/CLI Apply Both, Lock Follow Desktop, persistence status/retry fake-socket tests preserve old lock/privacy and Apply semantics, without invoking actual system wallpaper or Lock Screen.

Repeated portable and seeded tests, release packaging and actual isolated IPC results are recorded separately and must not be added as distinct native unit tests.

The exact scheduled portable command with seed 1 passed locally on macOS (**197** executions: 125 core, 32 protocol, 21+4 Workshop, 7+8 CLI, zero failures), and strict portable all-target Clippy passed. This overlaps the normal suite and does not claim that the hosted Linux/macOS schedule actually ran. New protocol seeds separately verified as above.

### Native non-installed release and artifact verification

A local arm64 Release bundle built in 58.17 s, version 2.3.0 build 110, main executable SHA-256 `46bbae8dd7d79cd585e918fe1d0f7cb42aee4c1a17aabe05adc63d87652602b9`. Pinned official Sparkle 2.11.1 distribution, both `SUFeedURL` and `SUPublicEDKey` absent (updates intentionally disabled in this local build), application/CLI arm64 and strict deep nested framework/XPC/helper signatures verified. No production key or feed, release publication, actual update or installation. `scripts/test-sparkle.sh` produced 82 PASS lines (fixture actions and bundle checks, not 82 separate native tests), including new ZIP path/depth/normalized UTF-8 component and aggregate prefix-budget cases.

| Local artifact | Size in bytes | SHA-256 |
| --- | ---: | --- |
| LiveWall-macOS.zip | 8,391,446 | `99ea07716139f09afa86874678a8e76f083cdaac42f9f339f1260befd9e410dc` |
| LiveWall.dmg | 8,981,577 | `a0a330e3c2b83fa9921a3dd6ffa37ae55800afdb6de24eac03f4747bf8bc5e20` |

Both SHA256SUMS verified; ZIP archive preflight passed, extracted executable exact same hash, framework relative link and strict signatures verified after extraction. DMG filesystem checksum and read-only no-browse round-trip (arm64 app, nested relative Sparkle link, strict signatures) passed, disposable mount detached. This is local packaging validation, not Gatekeeper/notarization or production update delivery.

### Actual no-playback native IPC validation

The exact installed v2.3.0 app was normally quit under prior explicit owner authorization after a read-only awake/unlocked/current one-display console check. Independent pre/post Quit fingerprints of real settings, library, installed executable, alternate absence and physical desktop URLs matched; transient real swap-state absent as expected, login status observed enabled and not changed. No force-kill or authentication. All 26 selected tests actually launched the pinned native debug app against fresh synthetic profiles with the following outcomes in one full run:

| Opt-in selected regression | Result | Seconds |
| --- | --- | ---: |
| Wallpaper tint and restart | PASS | 2.23 |
| Empty library server lifecycle | PASS | 2.36 |
| Workshop preflight destinations | PASS | 1.38 |
| Private import including managed source alias refusal | PASS | 2.60 |
| Adaptive FPS setting and restart | PASS | 1.91 |
| Public folder identity and persistence | PASS | 2.60 |
| Unconfigured localized updater controls | PASS | 2.41 |
| Ordered playlist CRUD, revision, deletion and restart | PASS | 2.02 |
| Sealed playlist redaction/denial | PASS | 3.12 |
| Daily schedule invalid edits/member repair/restart | PASS | 2.74 |
| Weekly/manual/timer options and clear/restart | PASS | 2.09 |
| Private calendar and stale mutation redaction | PASS | 3.08 |
| Settings/rules/tint/mature/locale persistence | PASS | 2.34 |
| Stable UUID library rename and originals | PASS | 2.45 |
| Independent control-root lock across sockets/alias | PASS | 1.91 |
| Dry run/consent/stale/occupied plan/actual managed-only migration/restart | PASS | 4.57 |
| Forged legacy managed paths: refusal and metadata-only removal | PASS | 2.51 |
| External originals/duplicate reference/privacy/mutation refusal | PASS | 2.73 |
| Unavailable/replaced identity, explicit relink, managed copy and stable UUID | PASS | 4.37 |
| Author property protected source/refusal and external asset cleanup | PASS | 3.79 |
| **New** control parent alias retarget, original canonical writer and unrelated sentinel | PASS | 1.93 |
| **New** same-inode reference disappears/returns/reprobes valid in-place image edit | PASS | 1.83 |
| **New** ordinary library/settings before/after durable rename faults, retry failure/success, opt-in marker and restart | PASS | 2.78 |
| **New** dirty playlist revision, stale edit refusal, durable retry and restart | PASS | 1.97 |
| **New** transactional remove before/after rename fault, bytes retained and recovery freeze/reopen | PASS | 2.08 |
| **New** independently dirty documents, partial successful retry, final retry and restart | PASS | 2.00 |

All 27 between-case/initial independent guards passed: awake current console, real settings/library/install/desktop fingerprints unchanged, real swap-state absent, and no remaining LiveWall process. Every fault marker was explicitly enabled only in the disposable test-support child with its private temporary root, consumed at the matching save boundary, and ignored by a normal launch without the flag. After-rename marker exercises an ambiguous acknowledgment after a real durable test-fixture commit; no real user disk failure, permissions modification or OS power cut. Actual migration and copy/delete tests operated only on tiny generated media. No test assigned a playable wallpaper, a system Lock Screen image, a global hotkey or an authenticated account.

**Verified successful native cases: 890 (863 normal + 1 separately selected hardware smoke + 26 actual no-playback IPC)**, zero failures in final executed suite. Independent installer 11 mock cases and 82 Sparkle package/fixture PASS output lines, overlapping seeded/portable repetitions and linked-but-unexecuted opt-in global tests are not added to this native case count.

The original process remained stopped only for the authorized exclusive session; after the successful last guard, the clean process/window handoff was returned to the separate manual candidate QA operator for bounded native visible-reference/Stage checks and ordinary installed-app restoration. This automatic report does not count those GUI interactions or claim real user migration, actual Lock Screen/Touch ID/Steam changes, multi-display, compositor FPS or app-specific battery energy.
