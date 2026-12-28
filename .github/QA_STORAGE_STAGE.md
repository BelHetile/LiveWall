# Storage ownership, migration and Stage validation (Phase 3)

Baseline `1cf1e0ec83ae760c8edfeb1472f54d100d3674f4`, branch `feat/in-app-updater`. [QA_HTML_PARITY.md](QA_HTML_PARITY.md) records the verified prior 795 native executions, periodic CI and the storage design. This file records the new implementation tests independently. Planned cases below are not evidence of passing execution.

## Safety and verification boundary

All media/source/target/manifest/journal/fault tests use owned temporary fixture directories and generated image, scene, video or web fixtures. Only a disposable profile with explicit synthetic `LIVEWALL_DATA_DIR` and socket may run actual IPC. The app-owned control root remains distinct from the user-selected media location. No operation uses real user data, real media migration, mounted user volumes, credentials, production update keys, authenticated Steam, global clock/timezone, login items, Touch ID or real lock-screen changes.

An actual full-app test requires an exclusive process window approved by the owner; never stop or start a competing installed app from a fixture test. Check process-list success (not merely empty output), hash user settings/library and read-only physical wallpaper URL fingerprints before/after each case; stop if any check is ambiguous or changes. Test-only subprocess interruption/kill targets only the exact synthetic child, never a process-name wildcard. No GUI/hardware builds overlap another desktop QA session. A later manual Stage/preview session is separate and must restore any approved reversible synthetic desktop changes and the installed app.

## Transactional managed media

| Area | Expected result and checks | Test layers |
| --- | --- | --- |
| Single writer/control identity | OS-level control-root lock acquired before any scratch cleanup or permission mutation, independent of custom socket path; same-root same-socket harmless already-running result, same-root distinct socket refused with no second listener, same canonical root alias refused or safely identified; unrelated separate synthetic roots may run independently | Native lock unit and bounded isolated subprocess IPC |
| Bootstrap and authority | Legacy absent location settings preserve existing managed default root; configured root path/owner/generation and manifest validated before cleanup or mutation; missing/unmounted/foreign marker/corrupt manifest fail closed, no new empty library, no silent default-root fallback, no damaged-file overwrite while migration pending | Path/marker/manifest unit, synthetic startup refusal/recovery |
| Dry run and confirmation | No copy or pointer switch while planning; exact selected existing parent and fresh app-owned child, capacity estimate and bytes/files; retain user-owned unrelated files and parent permissions; explicit confirmation, stale/mismatched/expired/replayed plan or changed library/source/target refused; stopped or Busy while active jobs/transactions; no external reference bytes counted as managed | Transaction/plan unit, actual IPC |
| Destination/source containment | Reject overlap/control or unsafe aliases, symlink leaves, unsafe special files, forged owner marker, unowned occupied target, source/target identity or inode change, hardlink ambiguity and duplicate UUID/path; no following arbitrary external tree; never chmod or remove chosen parent or unrelated sentinel; enforce known-file/count/byte limits and free space/reserve | Native filesystem unit with injected failures; actual preflight |
| Copy and verification | Stage into fresh transaction-owned child, bounded streaming copy/clone with SHA-256/size verification, preserve package tree and public/private placement, private 0700/hidden/no-index, fixed-root thumbnails/stills/tools/settings/cache/account unaffected; source unchanged throughout; no clobber and no publishing partially copied files; changed source, cancel, insufficient space, quota, short read, failed fsync or failed verification refuse | Injected I/O/fault tests and tiny actual synthetic success |
| Journal checkpoints | Crash/interruption/fault before planning, after reservation, during copy, after verify before authoritative commit, during manifest/pointer write, after atomic durable commit before restart, and stale journal on startup; old manifest/root remain authoritative before commit, verified new root authoritative after. Recovery idempotent and only cleans exact owned staging; ambiguity retains both intact. No commit success reported when persistence failed | Deterministic fault injection at named states (no actual power cut) |
| Restart and old backup | Only media root/persisted managed paths switch; library item/playlist/folder UUIDs, properties, assignments and fixed control-root metadata survive; original managed public/private bytes remain at old location. Successful migration requires restart/rebind; missing new root at restart must refuse/recover explicitly not fallback. Restore only synthetic renamed directory and exact prior manifest for test; do not delete real data. Old-root deletion is intentionally not automated | Actual isolated migration/restart/refusal; pure recovery |
| Concurrent publisher | Existing jobs/mutations cannot finish into stale root or publish stale private source, generation check after worker completion, capacity and identity rechecked; no split-brain writers from different sockets; unrelated external sources preserved | Native deterministic staged worker/orchestration tests |

## External references without copying

| Scenario | Expected result and checks |
| --- | --- |
| Legacy and defaults | Existing schema loads with Copy enabled, legacy managed files require positive canonical UUID/path ownership validation before any destructive operation; forged legacy absolute or symlinked path must never grant authority over an external original or unrelated managed UUID |
| Import reference | Copy off only affects subsequent eligible regular local supported media; explicit source canonical path/fingerprint persisted and item UUID stable, no managed duplicate initially, fixed-root caches may be generated; project/scene/web bundles, Workshop/download keep managed behavior or explicit refusal according to product contract |
| External mutation denial | Rename updates metadata only; remove forgets item/caches only; optimize/rotate and private move/locking a containing folder reject while external, no hidden/public leakage or source write/move/delete. Assert exact original bytes, file identity, other hardlinks and parent sentinel unchanged. Explicit independent duplicates allowed |
| Identity and relink | Missing or replaced path/inode no longer available and skipped by playback/rotation without deleting item, membership or durable intrinsic codec verdict. Same source content modification invalidates cache via size/nanosecond mtime; canonical alias/path replacement must not silently follow; explicit authorized Relink validates supported same kind, updates fingerprint while preserving item ID/title/properties/folder/playlist references |
| Make Managed Copy | Explicit confirmation and validation, copies to a new uniquely owned media path, same UUID and metadata, original external bytes/links retained, invalid/missing/changed source refuses atomically, no destination overwrite. Managed copy can subsequently be moved private/optimized/rotated as supported, never modify original |
| Restart / corrupted ownership | Ownership and source fingerprint round-trip, runtime availability is not persisted as durable codec/playability; set missing/replaced source unavailable on restart, exact existing owned paths/UUID/marker required before remove/modify. Validate private guarded source rejects managed aliases and no-copy mode cannot become a privacy bypass |

## Stage / Inspector

- Persistent View / Scene / Lock panels switch real native controls without duplicate live preview players; current selection stable by UUID/media identity/revision.
- Exact View geometry/fit/aspect/center solver and actual native renderer, property controls backed by project interaction and author defaults only; reset preserves unrelated per-item and global preferences. Cached project metadata invalidated by media/locale/identity changes.
- Lock frame preview executes bounded real media frame samples at validated times with generation matching; A→B→A selection/cancel/hide/relock and stale response never updates current selection. Sample range clamped and unsupported item kinds never present misleading timed controls; one bounded generator/player. Pure invalid/missing checks only in automatic suite; no OS lock assignment.
- Separate manual native Stage/Inspector checks use approved synthetic media/profile, while actual application remains isolated from real user settings and lock-screen operations. Geometry/previews/scene properties/sample UI must be observed rather than inferred from compilation.

## Automated regression sources

The additional opt-in actual app cases are:

- `e2e_storage::control_root_has_one_writer_even_with_a_different_socket_or_alias`
- `e2e_storage::storage_dry_run_and_confirm_copy_only_owned_media_keep_old_backup_and_restart`
- `e2e_storage::legacy_managed_labels_do_not_authorize_mutating_outside_wrong_uuid_symlink_or_hardlink_paths`
- `e2e_references::external_source_import_remove_and_privacy_refusals_preserve_file_identity_and_bytes`
- `e2e_references::replaced_reference_requires_explicit_relink_and_make_copy_preserves_uuid_membership_and_sources`
- `e2e_storage::public_author_assets_reject_managed_private_aliases_and_copy_only_explicit_external_sources`

The first bounds the competing raw subprocess test by exact child handle, not a process-name kill. The migration case covers private unlock gate, overlapping/missing/symlink/regular-file parent and multiply-linked source refusal, dry-run no creation, explicit consent, cancelled/stale token and occupied predicted child preservation before successful managed-only copy, fixed-root thumbnails, marker/private mode, external-reference and UUID/membership preservation, restart-required mutation refusal, retained original media, strict startup refusal for missing media root, corrupt manifest and missing initialized manifest, followed by synthetic restoration and reopen. The forged legacy case supplies structurally valid but unauthorized outside/wrong-UUID/symlink/hardlink/missing paths (including a bogus durable availability claim); it requires runtime unavailable/effective-playable false, mutation refusal and metadata-only removal without touching other files. The reference cases compare original bytes/inode/mode/nanosecond mtime, duplicate reference IDs without copy, atomic mixed/private operations, async missing/replaced availability, unmodified durable fingerprint/codec/membership, explicit relink same kind and managed conversion same UUID, original and replacement both preserved. The author asset case uses a local public web fixture (not played) with file/directory author controls: private managed direct/symlink/hardlink attempts fail preflight, a directory with a concealed managed hardlink cannot publish partial public copies, an independent external file copies to exact owned relative path, clearing removes only its owned copy, and a bounded media-job idle query proves completion rather than a fixed sleep. All run only in the exclusive temporary-profile session.

The existing calendar property test remains unchanged. Added `reference_stress::seeded_mixed_reference_availability_persistence_and_playlist_eligibility` with 256 mixed managed/external-reference observation, availability and probe-state steps per nonzero decimal seed, independent playlist candidate oracle (including unsupported-kind and sealed members), exact accepted source fingerprint and raw membership/cursor preservation, and 32 durable save/reload cycles resetting runtime availability. The scheduled regression workflow retains its exact trigger/permission/timeout configuration and now prints both calendar and reference reproduction commands.

```sh
LIVEWALL_QA_SEED=1236820689 cargo test --locked -p livewall-core-tests --test portable_core \
  seeded_mixed_reference_availability_persistence_and_playlist_eligibility -- --nocapture
```

Local first reference property run passed with seed 1236820689 (0.60 s), then seeds 1 (0.60 s), 3735928559 (0.51 s) and 4294967295 (0.52 s) passed. Four distinct seeds cover 1,024 mixed reference steps and 128 durable save/reload cycles. Strict portable core all-target Clippy passed after mechanical lint corrections. This is a pure model/store oracle, not proof of actual media migration or managed-file filesystem authority. Native isolated worker and IPC coverage is separate.

## Final run

### Final normal native suite

Apple Silicon MacBook Pro, pinned Rust 1.97.1, checksum-pinned local Sparkle distribution, locked cached dependency graph (offline Cargo), serial safe tests. Workspace format, strict Clippy including all opt-in targets, Git diff whitespace, all three workflow YAML files and 35 embedded shell blocks, relevant shell/Python scripts, application/Russian locale plist validation passed.

```sh
cargo clippy --workspace --all-targets --locked --features livewall/test-support -- -D warnings
cargo test --locked --workspace --features livewall/test-support --lib --bins \
  --test portable_core --test workshop_flow --test workshop_cli \
  --no-fail-fast -- --test-threads=1
```

| Target | Passed |
| --- | ---: |
| App native unit | 485 |
| Portable core/model | 125 |
| Protocol | 31 |
| Scene | 150 |
| Workshop unit | 21 |
| Workshop integration | 4 |
| CLI unit | 6 |
| CLI fake-socket integration | 7 |
| **Normal final total** | **829** |

Zero failures in final normal run; two app tests deliberately ignored (read-only live public Steam metadata and opt-in synthetic hardware smoke, latter run separately). The first complete run found two pre-existing relocation fixture string comparisons expected lexical macOS `/var/…` but new verified storage relocation deliberately returns canonical `/private/var/…`. Actual moves and media/thumbnail bytes succeeded. The tests now compare exact canonical destination/source and both relocated rows, retaining media, thumbnail and unrelated sentinel integrity assertions; production ownership behavior was not relaxed. Final rerun passed both and every other target.

The new native tests exercised control owner lock independent of sockets (symlink/hardlink/replaced inode, initialized missing/corrupt manifest and FIFO refusal), stale/expired plan and read-only recovery state, exact managed UUID paths, storage source mutation/cancellation/capacity/occupied target/alias swap/inherited ACL, marker/ready-destination proof and atomic manifest authority, actual source fingerprint identity/metadata/mtime and bounded candidate rechecks, split media/cache staging and cross-volume copy helper, external author asset direct and nested managed-link refusal and valid external copy, no stale thumbnail/still publication from replaced sources, managed preview ownership, independent geometry and real GIF variable-delay frame samples, serialized scene preview generation and stale cancellation, Stage/Lock unsupported/time boundary/sample-ticket checks, localized storage/confirmation/privacy state. Tests use actual temp filesystem fixtures and injected failures, not real user volumes, OS power cuts or a comprehensive same-UID filesystem sandbox. A ready/incomplete target is never discovered as authority; old verified media is retained and uncertain leftovers require explicit recovery rather than automatic destructive cleanup.

The exact scheduled portable selection (seed 1) also passed locally on macOS, 194 executions (125 core, 31 protocol, 21+4 Workshop, 6+7 CLI), strict portable lint. This overlaps the native suite; do not add as unique tests or claim a hosted Linux schedule ran. Four distinct new reference property seeds passed as recorded above; the previous calendar property remains included.

Separate native VideoToolbox/FFmpeg hardware smoke passed (2.24 s, generated media fixtures present; not a missing-fixture skip). All eleven opt-in app E2E executables and the installed Workshop-scene integration linked; linking is not actual application or external scene corpus execution. All 11 synthetic installer/rollback mock fixtures passed without installing or changing real Applications. Final package and actual app session results are recorded below after verified completion.

### Native release and packaging

The non-installed arm64 Release bundle built successfully (55.86 s, version 2.3.0 build 109, main executable SHA-256 `473029d2f712a2ef5295fbdbc6dd3308553ccde084ab58905aa31f02b1e07dfc`). No production key or feed configuration: both `SUFeedURL` and `SUPublicEDKey` absent; Sparkle 2.11.1 framework/XPC/helper signatures and policy retained, updater disabled. The checksum-pinned official distribution was used offline. Bundle plist, arm64 app and CLI, deep strict code signature (including nested framework/XPC), and `scripts/test-sparkle.sh` (74 PASS output lines including fixture actions and bundle checks, not 74 independent native tests) passed. No update actually installed in this packaging run.

| Local artifact | Bytes | SHA-256 |
| --- | ---: | --- |
| LiveWall-macOS.zip | 8,251,856 | `e98f4b011d80528deb61775225a144d8a44a5b6ff659ddbd405233395e3170ad` |
| LiveWall.dmg | 8,832,039 | `c84062f9c183b15c488d624a21a8788d2a0fc1c7251823743b9548c500c50800` |

Both SHA256SUMS entries verified, production ZIP archive path preflight passed, extracted ZIP executable matches build hash, nested signatures verified again after extraction. DMG filesystem checksum and read-only no-browse round-trip verified, including arm64 app, Sparkle framework relative link and strict signature; disposable DMG detached. No installation, appcast publication, notarization or production key creation.

### Actual app IPC, guard refinement, and final focused rerun

The first ordinary installed-app Quit (prior owner authorization, awake/unlocked/current console, exact installed PID) exited successfully with the desktop fingerprint unchanged, but changed the aggregate profile fingerprint. The initial fail-closed guard refused the handoff before any fixture process or candidate GUI launched, and the original installed app was immediately restored. Separate stable settings/library/install hashes and mtimes later confirmed that these files did not change; the aggregate change exactly matched the installed app's expected deletion/recreation of its transient swap-state file on ordinary Quit/relaunch. No profile contents were restored or rewritten by QA.

A specifically authorized refined guard compared real settings/library files, installed binary, and physical desktop URL hashes independently, verified the real swap-state path absent (including symlink) throughout isolation, and required the current console awake/unlocked with one display and no LiveWall process between tests. The 20-case guarded test run actually executed on the pinned native debug app with the test-support feature:

| Selected actual app IPC case | Final result | Seconds |
| --- | --- | ---: |
| Wallpaper tint and restart | PASS | 2.05 |
| Empty library server lifecycle | PASS | 2.06 |
| Workshop destination preflight | PASS | 1.29 |
| Private import including managed source aliases | PASS | 2.37 |
| Adaptive FPS setting and restart | PASS | 1.82 |
| Public folder identity and persistence | PASS | 2.46 |
| Unconfigured localized updater controls | PASS | 2.30 |
| Ordered playlist CRUD, revision, deletion and restart | PASS | 2.00 |
| Sealed playlist redaction/denial | PASS | 3.04 |
| Daily schedule invalid edits/member repair/restart | PASS | 2.41 |
| Weekly/manual/timer options and clear/restart | PASS | 1.89 |
| Private calendar and stale mutation redaction | PASS | 3.04 |
| Settings/rules/tint/mature/locale persistence | PASS | 2.30 |
| Stable UUID library rename and originals | PASS | 2.43 |
| New independent control-root owner lock across sockets/alias | PASS | 1.69 |
| New dry-run, consent, stale/occupied plan, actual managed-only copy, restart and fail-closed recovery | PASS (focused rerun) | 4.50 |
| New forged legacy managed paths: refusal and metadata-only removal | PASS (focused rerun) | 2.22 |
| New external originals/duplicate reference/privacy/mutation refusal | PASS (focused rerun) | 2.47 |
| New unavailable/replaced identity, explicit relink, managed copy and stable UUID | PASS (focused rerun) | 4.02 |
| New author property: protected source/hardlink refusal, explicit external copy and exact cleanup | PASS (focused rerun) | 3.49 |

The first 20-case invocation had 15 passes and five early failures (`Locked`) in the new fixtures. Root cause: creating a newly locked folder explicitly relocks the whole application in `set_folder_lock`; the fixtures incorrectly assumed their initial test-only unlocked state would persist. All five fixture setups now assert that actual locked denial, quit only their synthetic process, reopen their temporary profile using the already existing test-support unlocked launch, then reach the original ownership/Invalid-denial and successful authorized operation assertions. No production privacy check, source, or signed artifact changed. Workspace format, strict all-target Clippy and both affected E2E links passed again. The installed app was normally restored before the correction, and only the five corrected cases were rerun under a separate specifically authorized refined guard: all five passed. No real authentication prompt or global Lock Screen action was used.

All 21 first-run and six focused-rerun process/console/real settings/library/install/desktop/swap-state guards passed; no orphan fixture process or real-profile test mutation. The first blocked aggregate guard remains documented rather than treated as permission to ignore changes. The test process group was released cleanly to the separate manual candidate QA session (not an installation).

**Verified final test total for this phase: 850 successful native cases** (829 normal + 1 separately selected hardware smoke + 20 actual no-playback IPC), plus 11 independent installer mock cases and 74 Sparkle package/fixture PASS output lines. Failed first attempts and repeated overlapping portable/seeded runs are not counted as additional successful unique cases. Manual Storage/Stage/Inspector/reference workflows are separate from these IPC results; see their native GUI report once completed. The automatic tests do not claim real user migration, actual OS power cut, real remount of a user volume, exhaustive multi-display coverage, global Lock Screen, Touch ID, authenticated Steam or production release/signing actions.
