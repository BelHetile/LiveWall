# Native playlist GUI and placement validation

This manual run exercised the signed, non-installed Apple Silicon candidate built from the `feat/in-app-updater` baseline (`55d1c36`, local version 2.3.0 build 107, executable SHA-256 `1e0d3af4f78844370d305f77fe02c74116f7f6b328471bcf81285f73c5e46a53`). It follows the nine successful isolated full-app E2Es documented in [QA_UPDATER_PLAYLISTS.md](QA_UPDATER_PLAYLISTS.md). All actions were performed with a fresh disposable profile, local synthetic 640×400 PNGs (blue A, green B, orange C, purple X outside the playlist), one active display/current Space, muted audio, global hotkeys disabled, and no external content or production updater key. No real library content was read.

| Scenario | Actual evidence |
|---|---|
| New Playlist / empty state | Native sidebar New Playlist… sheet accepted `QA Timeline`, selected the new row, displayed 0 members and explicit drag/context-add guidance. |
| Add members | Actual wallpaper context menu Add to Playlist → QA Timeline successfully added A, B and C. Sidebar count increased 1→2→3; X remained outside. Add-to-same-playlist was disabled for an existing member. |
| Reorder | In playlist list view, actual green B context menu Move Earlier changed the visible order A,B,C → B,A,C; IPC returned identical B,A,C UUID order. |
| Default assignment and manual transport | Actual Playlist Actions → Assign Playlist → Default for Unassigned Desktops selected B. Native footer Next/Previous both worked and wrapped B→A→B→C→B. |
| One-minute automatic timer | Actual Edit Playlist sheet changed 30→1 minute with Rotate Automatically enabled; header and footer updated. No user action advanced B→A at the configured interval; polling observed change after 12 s of its observation window (started after the UI save and settings checks). Rules reported keep-running; active desktop URL was inside the synthetic test profile. The image is static, so video rate/ready are not a frame-rate measurement. |
| Current Space independent binding | Real app IPC created `QA Space` C,B and assigned the platform-reported current Space while preserving the original default assignment. Next selected a different member of the Space list, not the unrelated library. No Spaces were created or switched globally. |
| Explicit empty binding | Removing both members from the still-bound Space list produced no current item, preserved its binding, and refused Next with `NotFound` / `No playable wallpapers are available.` It did not inherit or rotate the default library/playlist. |
| Unassign/static inheritance | Refilled Space list; unassign preserved its last ordinary wallpaper, then explicit Space clear restored inheritance of default. |
| Normal isolated restart | Renamed default list `QA Timeline Restart`; normal quit and relaunch yielded new PID. JSON snapshots matched exactly for both playlist IDs/names/member order/interval/auto-rotate/shuffle flags/assignments and active wallpaper. |
| Random / static apply | Actual IPC Random selected a noncurrent member of the list and excluded X. Explicit static Apply(X) showed X only when deliberately selected and cleared the named binding. |
| Updater unavailable | Actual General settings text “Updates are not configured for this build”; Check Now and automatic-check switch disabled. No external feed checked. |

## Observed limitations and follow-up

- A single computer-use drag from a wallpaper thumbnail to the playlist sidebar row did **not** add the member; it briefly displayed the desktop/lock drop overlay, then clicking the playlist cleared it. Context-menu add worked. This drag interaction was not counted as passed; reproduce with ordinary native mouse drag and inspect destination routing before asserting the cause.
- Visual/IPC order was correct after reordering, but the aggregated accessibility text remained A,B,C rather than B,A,C. The Playlists header `+` accessibility help incorrectly read “New Folder”; 1-minute header used “Every 1 Minutes.” These are UI parity/accessibility follow-ups, not scheduler failures.
- Only one actual timer tick was observed; the automatic shuffle no-repeat cycle is covered by deterministic tests, not by the manual Random action. Mixed-private playlist handling was tested in the guarded automated E2E, not by real private data or a real authentication prompt. Daily/weekly modes are not part of this baseline. Multi-display, actual lock/sleep, full screen and accessibility screen-reader interaction were not exercised in this run.

## Restoration checks

The installed `/Applications/LiveWall.app` v2.3.0 was temporarily and normally quit with explicit permission for exclusive native E2E and manual testing. Its binary SHA-256 (`a2f5afa9e7aa1a9c4c514d6f14ff8470a73352031970a89ea58b8f3f51fd6b8b`), user settings/library aggregate fingerprints and desktop wallpaper URL fingerprint stayed unchanged from before quit through post-E2E/manual cleanup and ordinary installed-app relaunch. Login-item status was observed unchanged; no login-item or system preferences changed. The final ordinary launch resolved the installed bundle/executable at the exact `/Applications` path with one running process; no QA process, profile or temporary baseline remained. This was not an install or upgrade of the actual user app.
