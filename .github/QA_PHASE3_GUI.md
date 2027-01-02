# Phase 3 native GUI observations

Candidate: signed arm64 `v2.3.0` build 109, executable SHA-256 `473029d2f712a2ef5295fbdbc6dd3308553ccde084ab58905aa31f02b1e07dfc`. This is a non-installed candidate. Production updater feed/key were absent. The native automated test report is separate; all 20 guarded full-app E2E cases eventually passed after correcting the five fixture setups to respect intentional global relocking.

## Safety boundary

The installed app was normally quit under existing authorization, after verifying the exact running application, current awake/unlocked single-display session and stable profile/desktop fingerprints. Its transient `swap-state.json` disappeared normally on Quit. Independent settings, library and installed executable fingerprints were unchanged; the physical desktop URL fingerprint was identical. The successful E2E run checked these guards and absence of the real swap-state throughout.

The manual candidate used a mode-0700 disposable `/tmp` profile, separate IPC socket, local synthetic PNGs, GIF and a short 720p H.264 video. No real library, migration destination, desktop assignment, Lock Screen assignment, login item, global hotkey, authenticated Workshop action or private authentication action was changed. The actual Mac was on AC, with one awake display. The original/synthetic-media hashes and a destination sentinel were recorded before interacting with the GUI.

## Actual completed manual checks

| Check | Result |
| --- | --- |
| Startup and import | Isolated candidate responded on its own socket; three synthetic managed items imported (image / video / GIF), all available, no wallpaper assigned. Native library presented all three. |
| General settings | Native Russian General page showed the isolated storage location, real Change button, Copy Added Files switch, the explanatory reference-mode help, and disabled/unconfigured updater controls. Clicked Copy Added Files off; the switch changed to 0 and the isolated settings file later independently confirmed `copy_added_files=false`. Existing three items remained managed. No new reference was added in this manual run. |
| Dry run | Native folder chooser navigated to the exact synthetic destination parent. The ready plan showed a new uniquely named child, 460,260 bytes of managed data (sum of the three fixture file lengths), actual available-space field and old-root backup information. Existing storage location stayed unchanged. |
| Consent and cancellation | Review & Move displayed an explicit confirmation sheet repeating the exact destination, managed byte count, available space, backup/reopen requirement. Cancelled the sheet; plan remained ready. Clicked Cancel Move; localized cancelled status appeared, review/cancel controls disappeared. Independently verified no target child was created, the unrelated destination sentinel was unchanged, all four local original fixture hashes matched, and isolated manifest had no new media-root. |
| RU layout | The status/controls were reachable and values readable. **Observed UI issue:** the new Copy Added Files explanatory note truncates its last words in the two-line Russian row (complete text available through accessibility/help). During the native storage file/alert sheet workflow, the isolated process's AppKit unified log also emitted `Invalid view geometry: height is negative.` These are follow-up layout findings; no assertion that they caused the process termination below. |

## Unexpected termination / untested manual cases

The isolated process unexpectedly disappeared after the Cancel Move interaction and the settings screenshot, before the next direct IPC verification. Its isolated socket was stale; its own transient `swap-state.json` remained. The OS running-board log for the exact isolated PID reported `termination reported by proc_exit` at 06:23:06 local; the last recorded AppKit action was at 06:22:56. The candidate stdout/stderr log was empty. No matching recent `.ips` or `.crash` report or exit signal, exception stack, or explicit reason was found in the bounded exact-PID diagnostic check. Hence **unexpected process termination, cause unknown**, not a confirmed application crash or assertion about the computer-control lifecycle.

No manual retry or state deletion was attempted. The disposable profile and unresolved synthetic swap-state were retained for diagnosis. Actual GUI reference badge/relink/managed-copy, completed migration/restart, Stage crop, View/Scene/Lock tabs, frame selection and Stage performance samples were **not run in this session**. Their separately passing deterministic/native IPC tests cannot substitute for manual visual verification.

## Restoration

After the unexpected exit, an independent guard verified: no LiveWall process, physical desktop URL fingerprint unchanged, real settings/library/installed binary fingerprints unchanged, no real swap-state, all four synthetic originals unchanged, and the synthetic destination unchanged. The exact original `/Applications/LiveWall.app` was normally relaunched, verified as the sole process, original `v2.3.0` executable SHA-256 `a2f5afa9e7aa1a9c4c514d6f14ff8470a73352031970a89ea58b8f3f51fd6b8b`. Login-item status remained `enabled`; stable profile and desktop fingerprints still matched exactly. Only the original app's own expected transient swap-state was recreated on ordinary launch. No real file was overwritten or manually reverted and no candidate was installed.
