# Native updater and playlist validation

## Baseline and safety

Feature branch `feat/in-app-updater` starts from the published LiveWall 2.3.0 source `d847b15a7c2839da97aade8eed28b8e5bf9df00b` (build 107). The production installed application, its library, desktop, preferences and account data are not an update fixture. The previous release's complete native regression and measurement results remain in [QA_DEEP_REVIEW.md](QA_DEEP_REVIEW.md) and [QA_PERFORMANCE.md](QA_PERFORMANCE.md); do not add historical counts to a new run.

The pinned official Sparkle **2.11.1** release archive SHA-256 is `d1ab0b72bb04127d1bc3c530a65521a69399149c772d18937e4b5a18a73ade98`. Official tools are used after checksum validation; the dependency license is preserved. No production signing secret is generated, read from a Keychain, uploaded, embedded or used in these QA tests. Without production signing configuration the in-app updater remains unavailable; a release with a fabricated key or unsigned feed is not a successful deployment.

## Repeatable automated checks

### Signed updates and release fixtures

```sh
# Uses the pinned verified Sparkle distribution; offline if this exact artifact is present.
LIVEWALL_SPARKLE_ARCHIVE=/path/to/verified/Sparkle-2.11.2.tar.xz \
  bash scripts/test-sparkle.sh --fixtures-only

# After building the local production bundle (without --install):
bash scripts/test-sparkle.sh
```

The Python fixture harness uses only public RFC 8032 example seeds, fed to the official `sign_update` tool over stdin and applied to synthetic non-executable ZIP contents in a temporary directory. It never uses the production key, starts LiveWall, contacts the production appcast URL or installs an update. The fixture public keys are explicitly forbidden in the real built bundle. Both macOS Build and Release workflows run the package/fixture gate after building and before packaging/publication. Linux runs the portable core/protocol/CLI tests only.

The fixture-only run passed **58 checked positive/negative fixture actions** (plus verified dependency preparation/cleanup):

- Archive ED25519 signature generation/official verification; wrong key and tampered bytes rejected.
- Signed application feed verification; wrong key, tampered feed and unsigned feed rejected. Signed newer fixture (build 108, marketing 2.4.0) advances the published 107/2.3.0 baseline; another signed 109/2.4.1 verifies; prior feed replay/equal/lower build or marketing version, wrong-key previous feed and signed wrong-product previous feed rejected.
- Missing, malformed, oversized and mismatched private fixture keys; untrusted substituted signing tool rejected before executing; no output file for a failed signing pipeline. Neither a real private key nor a production Keychain is accessed.
- Bad bundle identity, tag/plist mismatch, missing or malformed public key, missing/wrong feed, missing required security policy, disabled-before-extraction verifier or automatic installation enabled; invalid positive build number.
- ZIP metadata mismatch, corrupt archive, traversal, case-folded duplicate entries and symlink Info.plist rejected. Existing signed output cannot be overwritten.
- Protected release artifact pre-extraction path validation: valid Sparkle-style chained relative links are accepted; escape/absolute/NUL/backslash links, cycles, dangling links, members below symlinks or non-directories, Unicode-equivalent duplicate names, malformed directory metadata, special files, absolute paths and unexpected roots are rejected without extraction. The preflight entry point is exercised independently of signing.
- XML metadata is checked for exact release URL, archive byte count, public key signature attributes, canonical bundle ID, ARM64/minimum system version, and version/build fields. The fixture signing tool also verifies the signed feed and archive before a pass.

The complete post-build package gate additionally verifies exact Sparkle framework version, nested static code signatures, in-bundle symlink containment, ARM64 code, `@executable_path/../Frameworks` runpath, no developer-local link dependencies, upstream license bytes and the enforced security plist policy. It handles both a deliberately unconfigured local bundle (absent key and feed) and a configured real public key (canonical, not a fixture key; pinned HTTPS feed). ZIP/DMG round-trip signing/architecture verification belongs to the release packaging validation.

### Native application tests

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked --features livewall/test-support -- -D warnings
cargo test --locked --workspace --features livewall/test-support --lib --bins \
  --test portable_core --test workshop_flow --test workshop_cli \
  --no-fail-fast -- --test-threads=1
cargo test --locked -p livewall --features test-support --tests --no-run
```

The actual isolated-app updater menu E2E requires a disposable data/socket profile and complete absence of a competing real LiveWall process. It verifies a raw test executable without update configuration offers only a disabled Check for Updates control in English and Russian, with no updater preference patch to the library settings, no active wallpaper, and language persistence across a restart:

```sh
cargo test --locked -p livewall --features test-support --test e2e_updater \
  isolated_user_without_update_configuration_has_disabled_localized_controls -- --ignored --test-threads=1
```

These tests are deliberately opt-in and not executed on a CI desktop or while installed LiveWall is running. Real update consent/download/installation uses only a separate test-support minimal host with a unique, temporary QA bundle ID, loopback signed feed and a disposable copy. The initial native host test verified real signed consent/install/relaunch 9001→9002 at the same isolated path, retained marker bytes, strict signature, already-current recheck, and automatic-check opt-in/off. The actual host and negative/rollback tests are distinct from the artifact-signing fixtures and do not prove a production release installation has happened. [QA_SPARKLE.md](QA_SPARKLE.md) records four completed native trials: successful install/relaunch, altered ZIP rejection, skipped update (no archive fetched), and signed wrong-bundle feed rejection; all retained the fixture marker and strict bundle signature.

### Named playlists

Named playlists persist stable ordered item UUIDs and revision numbers; the optional assignment/cursor belongs to default or individual Space assignment, not a second wallpaper library. Older libraries without playlists remain ordinary static/global-rotation libraries. Private membership hides the entire mixed playlist while locked, including its name, revision, membership and assignment projection. An empty or deleted list must not delete its media. Interval and shuffle changes apply only to the scoped playlist; no playlist selected preserves legacy global rotation behavior.

Initial focused portable checks passed 7 playlist/model tests (including 1,000 deterministic revision-checked mutations, exact 256-list/10,000-member/20,000-aggregate limits, deduplication and stable ordering, stale/no-op revision checks, malformed-file repair/idempotence, private/unplayable filtering, assignment deletion/cursor, legacy file roundtrip and ordered/random/shuffle cycles) plus strict portable Clippy. The scheduler has separate due/generation/privacy tests; protocol and actual CLI cases exercise the wire and argument contract.

The two opt-in native no-assignment tests are:

```sh
cargo test --locked -p livewall --features test-support --test e2e_playlists \
  playlist_order_revision_and_member_deletion_survive_restart -- --ignored --test-threads=1
cargo test --locked -p livewall --features test-support --test e2e_playlists \
  mixed_private_playlist_is_redacted_and_cannot_be_edited_while_locked -- --ignored --test-threads=1
```

The first exercises a legacy JSON profile, ordered dedup/trim/reordering, invalid/missing IDs and interval bounds, exact revision conflicts, two concurrent same-revision IPC mutations (one winner), restart persistence, member deletion/revision pruning and deletion without losing original synthetic media. The second uses the test-only internal privacy unlock, verifies a mixed playlist is absent while locked and that stale UUID edits/deletion/creation with a private member fail with Locked, then confirms unchanged membership after an isolated unlocked restart. Neither assigns a playable playlist or manipulates macOS lock/login settings. Actual assignment, rotation, Next/Previous, default versus per-Space selection and normal user UI interactions require a separate exclusive desktop fixture session with approved synthetic wallpaper apply/restore; they must not be inferred from these E2Es.

## Release security and resource-use review

- One updater initialization attempt after AppKit launch, only for the signed canonical production bundle and fixed feed. Alternate data/socket profile and missing/invalid config return before dynamic framework load or preference changes; test-only host mode is feature-gated and constrained to loopback URL and a unique temporary bundle ID. No production feed override in user preferences. The signed local bundle seal is checked without network access before loading the pinned embedded framework.
- The controller and weak delegate graph remain retained until process exit; new commands are refused during termination while the existing AppKit termination delegate restores application state. Availability/automatic-check getters are cheap UI queries, not a new polling loop. Sparkle manages its own optional check schedule; automatic installation, system profiling, package updates, JavaScript release notes, key-rotation fallback and signed-feed expiration fallback are disabled.
- A configured cold app launch can incur local code seal verification and framework loading (and extra resident memory). This is a one-time cost, not per-menu action or per-frame work. Measure it on a genuine configured candidate with the same fixture, not via comparison with the deliberately disabled path or inference from test counts. Download and extraction energy/storage are handled by Sparkle and depend on archive size, updater/helper processes and network conditions. CPU/RSS samples do not establish device watts.
- The release workflow separates a tag-only trusted-repository signed publish job from unsigned build/test jobs and uses a protected environment signing credential. It verifies the tag is on main, exact archive/Info.plist and architecture, previous stable release ancestry and strictly increasing build and marketing versions, previous signed feed if present, and uploads an immutable complete draft, verifies downloaded draft bytes, and then makes it latest. Missing signing configuration cannot replace a latest signed feed with an unsigned release. The previous release's build number 107 is the migration baseline.
- Signed feed + pre-extraction archive validation and bundle binding reject wrong products and untrusted or corrupted bytes; numeric build comparison prevents downgrade. Signed-feed freshness does not magically solve an attacker withholding or replaying an otherwise older valid feed, and any production signing secret remains a maintainer responsibility. No claim is made that Apple notarization occurred.
- Playlist membership and revision caps are bounded and order is independent of library/folder order. Timer-generation and due logic must invalidate old scheduled events when assignments or playback change, avoid looping on empty/private/unplayable membership, and retain legacy global rotation for unassigned targets. Measure large playlist rendering/rotation on realistic synthetic libraries; bounded model tests are not a guarantee of absolute RAM/CPU use for all media types.

## Final run

### Integrated native offline suite

Apple Silicon MacBook Pro, pinned Rust 1.97.1, checksum-pinned local Sparkle distribution, locked Cargo dependency graph, cached public registry; test threads = 1. Workspace formatting, strict Clippy (all targets, test-support feature, -D warnings), git diff whitespace, both workflow YAML files and all 26 embedded shell step syntax checks, relevant shell/Python scripts, Info.plist and Russian localization plist validation passed.

| Test target | Passed |
| --- | ---: |
| Native app unit tests | 408 |
| Portable core/model regression | 113 |
| Protocol | 27 |
| Scene | 150 |
| Workshop | 21 |
| Workshop integration | 4 |
| CLI unit | 4 |
| CLI integration (actual fake IPC socket) | 5 |
| **Normal suite total** | **732** |
| Explicit VideoToolbox/FFmpeg hardware smoke (synthetic fixture media) | 1 |
| Mock installer/rollback fixtures | 11 |

Zero failures in the normal suite; 2 intentionally ignored app tests excluded from the count. The hardware smoke was run separately with the actual prior generated media fixtures present (2.25 s), not merely a missing-fixture skip. All eight native app E2E binaries and the external Workshop-scene integration linked; linking is not execution. Test counts are executions, not a claim that portable/native shared tests are unique. The focused earlier totals above are subsets and must not be added again. The mock installer uses temporary synthetic Applications directories, not the real installed app.

### Signed local package

`scripts/build.sh` (without --install; no public/private production key) built local v2.3.0/107 ARM64 with the official checksum-pinned Sparkle 2.11.1 framework. `codesign --verify --deep --strict`, both ARM64 application executables and plist lint passed. Both production feed URL and public EdDSA key were absent by design; Update controls are unavailable on this local candidate. Executable SHA-256: `1e0d3af4f78844370d305f77fe02c74116f7f6b328471bcf81285f73c5e46a53`.

`bash scripts/test-sparkle.sh` passed again, now including all 13 post-build package checks in addition to the 58 deterministic fixture actions (74 PASS lines including dependency prepare/cleanup and summary). The package gate validates both app/framework architecture, loader runpath and dependency paths, nested helpers/XPC signatures, containment of real Sparkle framework symlinks, exact upstream license bytes and security configuration.

Created local ZIP and compressed DMG, ran actual protected-archive preflight against the ZIP, extracted it, verified strict nested signatures/ARM64/framework links, verified the DMG image, mounted read-only/no browse, reverified the mounted application, and detached. Both SHA256SUMS verification entries passed. These are local QA artifacts, not published assets:

| Artifact | Bytes | SHA-256 |
| --- | ---: | --- |
| LiveWall-macOS.zip | 7,684,003 | `b65cabcc84bf98ab0a904cc7c14621ec5a24e836eabf00bf3d817e4014eb5897` |
| LiveWall.dmg | 8,225,540 | `640e11bb276bd0bcda1e248bfe2beecca24e877fde5d74f987061b063a59d138` |

No installation, external release publication, production-key signing or notarization was performed. The full-app E2E run is recorded separately below. Native host tests do not represent a production update rollout.


### Actual isolated full-app IPC E2Es

The installed 2.3.0 process was normally quit after explicit approval and an exclusive native session was handed off by the QA operator. The original installed app was not replaced. All nine cases were individually executed with synthetic files/temporary profiles, and the guard verified **both before and after each case** that real desktop wallpaper URLs and the actual user settings/library fingerprints were unchanged and no LiveWall process remained. All cases passed (zero failures):

| Test selection | Time |
| --- | ---: |
| `e2e_wallpaper_tint::new_user_can_change_restore_and_persist_the_wallpaper_tint` | 1.98 s |
| `e2e_ipc::ipc_empty_library_server_lifecycle` | 2.09 s |
| `e2e_ipc::ipc_workshop_rejects_nonpublic_destinations_before_downloading` | 1.24 s |
| `e2e_ipc::ipc_library_import_to_private_folder_never_uses_public_storage` | 2.11 s |
| `e2e_adaptive_fps::adaptive_frame_rate_targets_and_disable_survive_restart` | 1.63 s |
| `e2e_ipc::ipc_public_folder_identity_and_members_survive_restart` | 2.08 s |
| `e2e_updater::isolated_user_without_update_configuration_has_disabled_localized_controls` | 1.99 s |
| `e2e_playlists::playlist_order_revision_and_member_deletion_survive_restart` | 1.75 s |
| `e2e_playlists::mixed_private_playlist_is_redacted_and_cannot_be_edited_while_locked` | 2.63 s |

The total **native test executions: 742 (732 regular + 1 hardware + 9 selected actual app E2Es)**, with 11 separate installer mock cases, 58 official Sparkle signing/validation fixture actions, 13 package gate checks and four completed native Sparkle host trials. Zero failures in the final automatic run. This does not claim unique test count, actual production update, external scene/workshop corpus execution, real Steam subscription/account changes, macOS login-item/lock-screen/hotkey mutations, full multi-monitor/Space coverage or measured updater energy consumption.

The final signed candidate was handed back to the native QA operator for separate approved disposable-profile visual and playlist playback validation, after the guard confirmed the desktop/profile unchanged and no remaining test process. See the separate native QA evidence for that session and restoration status. No actual user wallpaper assignment was performed by the nine IPC regressions.

### Residual scope

- Production stable appcast publishing remains disabled until maintainer-supplied signing configuration is available and the protected GitHub environment is configured. Local ad-hoc code signing and a successful isolated signed update are not notarization/Developer ID delivery or external release verification.
- Signed update fixture checks cover malformed, wrong key, unsigned, tampered, rollback/equal-version and pre-extraction path cases. The native host UI exercised valid update/relaunch, tampered archive, skip and signed wrong bundle feed, not every network failure or retry/auto-check interval.
- Previous hardware/energy reports remain specific to their measured build and hardware. No claim is made about real multi-hour battery consumption or overhead of a production-configured Sparkle controller.
- Expanded time-of-day/weekly scheduling, video-end transitions, and exact new visual-reference parity are separate next-phase requirements; these tests exercise ordinary named ordered/shuffled/timer playlists as currently implemented.
