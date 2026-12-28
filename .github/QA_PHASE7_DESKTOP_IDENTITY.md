# Native default Space identity: measured evidence and verification boundary

## Read-only Mac preflight (2026-12-28)

Before any proposed synthetic wallpaper assignment on the Phase6 candidate
(`cdc9c8be44b44df8a8ea0122338575e768a8cdab`), a read-only preflight queried the
existing installed LiveWall 2.3.0 using the exact installed `lwctl`. Its bundle
signature, exclusive running executable, owned normal socket and socket process
identity were checked. Only categorical/count output was retained; no private
desktop URLs, filenames, display identifiers, Space IDs or user data.

| Observation | Result |
| --- | --- |
| Physical displays | 1 |
| Native topology | Nonfallback |
| Spaces / User Spaces / Fullscreen Spaces | 1 / 1 / 0 |
| Current Space raw UUID shape | Empty string |
| Sole User Space raw UUID shape | Empty string |
| Sole User Space internal numeric ID | Positive |
| Sole User Space matches current raw token | Yes |
| Native desktop mode / available | Per-Space / yes |
| Locked / desktop error | No / no |
| Desktop surfaces | 1 |
| Sole reported desktop target token | Empty string, matches current |
| Readable desktop URL returned by old API | Yes, not exact Space authority |

Installed 2.3.0 reported one captured/owned surface. Its "owned" state represents
setter intent, not the new durable exact readback policy. Actual raw-empty
setter semantics were **not** tested. The user was away by the time the
preflight completed. No application was quit/launched, no real or synthetic
wallpaper assigned, and no display/power/Lock Screen settings were changed.
The candidate physical benchmark was cancelled; the independently guarded
no-assignment scale protocol did not need this native setter.

## Phase7 narrow correction

The live window planner uses the separate positive native numeric Space ID to
pin its layer and matches the current logical token. That path is independent of
the persistent macOS desktop/Lock Screen artwork setter. The renderer is not
disabled by this guard; actual default-Space playback after this change still
requires native supervised validation. macOS persistent static still/Lock Screen
assignment for an empty raw token is refused, rather than misreported as
applied. The stored app-side selection and local Lock Screen frame preview are
not proof that macOS has adopted it.

All new capture, apply, restore and durable lease authority checks now reject
empty raw tokens. Per-Space wildcard remains blocked; Screen wildcard remains
requestable but never affirmative exact lease evidence. No new original swap
record is persisted for an unsupported target. Historical ambiguous original or
artwork evidence is retained. Historical direct-file retirement requires an
unambiguous set of exact User Spaces on every known display; an empty/wildcard,
duplicate or missing User Space identity, or fallback topology, is not
confirmation. A readable URL alone cannot clear those legacy obligations.

The `desktop` IPC report gives the affected surface
`blocked_reason: "unverified-space-identity"` and no authoritative current
picture. A localized warning explains the distinction in the Lock Screen UI.
No numeric ID or fabricated UUID is passed into a native setter, and no new raw
empty setter support is implied.

Pure regression coverage (no desktop operations):
- `empty_native_space_refuses_capture_apply_restore_identity_and_reports_blocked`
- `empty_default_uuid_with_positive_native_id_remains_live_plan_not_exact_legacy_readback`
- `empty_native_space_cannot_record_a_lease_or_confirm_release`
- Seeded independent desktop plan oracle includes empty and wildcard raw
  tokens in both modes while preserving independent Screen display records.

## Required supervised follow-up (not done)

The underlying native default-Space compatibility issue remains a release
blocker for persistent system/Lock Screen wallpaper integration on the
observed Mac. Do not convert an empty token to a numeric/fictional UUID, trust
one matching path as all-Space proof, or bypass the artifact lease.

First prove a distinct session-bound authority for the actual raw API token:
stable physical display UUID, positive numeric CGS Space ID, verified boot and
GUI-login/WindowServer session epoch, and exact single active User Space
topology. Check stability across an ordinary app restart within the same
session; a changed/missing epoch or display/topology must not permit recovery
or release. Boot identity alone does not establish a stable login/WindowServer
epoch. Historic opaque targets must remain unresolved. Read both supported
native picture readback and public screen readback, retaining only equality
and aggregate diagnostics, before authorizing any experimental setter.

With the user present and separately authorizing temporary synthetic wallpaper
changes: only after exact identity proof, use an isolated signed candidate and
two generated static images A and B in succession. Capture the original full
native configuration and URL fingerprints first. Independently confirm each
latest durable setter readback on the same target before issuing the next;
demonstrate retained lease while A is active, verified B handoff, and normal
Quit restoring the exact original configuration/URL. Verify the real
profile/install were unchanged, the isolated swap is absent, and no pending,
confirmed or uncertain isolated artifact lease remains. Stop and retain
recovery evidence if any proof is unavailable. Any temporary extra Space,
fullscreen, lock/wake or display topology change requires separate explicitly
supervised evidence; no forced sleep/wake or cross-reboot identity assumptions.
This would demonstrate a scoped app-owned path handoff, not macOS cached-pixel
erasure or all historical wallpaper copies.
