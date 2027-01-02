# Phase 4 native GUI verification boundary

Candidate: signed arm64 `v2.3.0` build 110, executable SHA-256 `46bbae8dd7d79cd585e918fe1d0f7cb42aee4c1a17aabe05adc63d87652602b9`. This candidate was not installed; production updater feed/key were absent. The separate Phase 4 automated report records **26/26 actual native isolated no-playback IPC tests passing on the first full run**, with all 27 intercase/terminal guards passing. Those tests are distinct from manual visual verification.

## Observed manual setup and safety

The Mac was awake on AC with a single display and the current logged-in console. The exact installed application was normally quit using the existing authorization. Its own transient swap-state cleared as expected; separately checked settings, library and installed executable fingerprints, physical desktop URL fingerprint and alternate installation absence were unchanged. The real swap-state stayed absent throughout the successful isolated IPC suite.

For the planned manual session, an owner-only temporary profile and separate IPC socket were created. Local synthetic PNG images (36 distinct regular-file reference candidates), a short silent 1080p video, GIF, minimal local scene fixture and a destination sentinel were generated. The intended manual test was an ordinary isolated candidate launch for fixture import followed by an ordinary restart and visible-only reference verification, with no `LibraryList` call before observing the GUI.

**Manual session blocked in setup:** the initial harness shell had a Bash quoting/parse error after launching the setup candidate, before the fixture-import/restart/GUI steps. Its trap shut down that disposable candidate normally. Independent process checks confirmed no LiveWall process, no synthetic swap-state and no real swap-state. There is no evidence of an application crash or app regression from this harness failure. A corrected persistent harness was prepared in the isolated temporary directory and passed `bash -n`; it was **not run**, because the instructed next action was to restore the original app and not repeat the test window. No manual app GUI action, reference verification, Stage/Inspector frame selection, timeline/weekday manipulation, status-popover control check, storage-warning confirmation or performance measurement is counted as a pass.

## Restoration

Prior to restoring the original app, the independent guard confirmed no candidate process, no outstanding real or synthetic swap-state, unchanged individual real settings/library/installed binary fingerprints and physical desktop fingerprint. The exact installed `/Applications/LiveWall.app` was normally relaunched as the sole process, original `v2.3.0` executable SHA-256 `a2f5afa9e7aa1a9c4c514d6f14ff8470a73352031970a89ea58b8f3f51fd6b8b`. Login-item status remained `enabled`. Stable real profile and desktop fingerprints still matched exactly; only the original app's own expected transient swap-state was recreated on ordinary launch. No candidate was installed and there was no real data, wallpaper, Lock Screen, migration, authentication or system-setting mutation.

## Pending focused manual retest

Only with a newly approved, awake/current, guarded test window:

1. Run the syntax-checked persistent isolated harness; capture exact child PIDs and normal exit statuses. Import reference fixtures and managed media into disposable storage, with no assigned wallpaper/playlist and automatic rotation disabled. Restart the isolated candidate and avoid `LibraryList` until visible-reference observations are complete.
2. Verify visible references become available from viewport demand, with real thumbnails and reference badge, including rows beyond the initial viewport, reopen/scroll and missing original behavior. Explicit relink/managed copy only for a chosen synthetic item; verify the original files remain unchanged. Review the downgrade warning and storage dry-run/cancel with no real migration.
3. Select synthetic video/GIF/Scene and verify Stage/Inspector View–Scene–Lock controls, actual generated frame thumbnails/times and preview crop/seek. Do not apply a real desktop/Lock Screen or trigger authentication. Test daily timeline/weekday editor and status popover only if those controls are accessible. Record CPU/RSS samples only under a genuinely observed, stable preview state, not as app-specific power/FPS.
4. Ordinarily quit only the candidate, verify no pending isolated recovery state and stable original file/desktop fingerprints, then normally restore the exact original app. If the harness or candidate fails, retain isolated evidence and stop; do not make a manual PASS claim for unrun cases.
