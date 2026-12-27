# Native GUI QA execution record

See [QA_USER.md](QA_USER.md) for the full click-through matrix and [QA_RESULTS.md](QA_RESULTS.md) for automated tests. This is a record of what was actually executed in a real AppKit window, not a claim that every row in the matrix passed.

## Environment and isolation

- Apple Silicon MacBook Pro (arm64); macOS 27.2.1, build 26B131; logged-in desktop, one reported desktop surface. Native release bundle built from the dedicated QA branch. First interactive run: commit `0125a1e9e1c2cb98777ffe3c1d5852f1efe72aaa`.
- Ran binaries from the locally built bundle, not the pre-existing installed application. The installed app was normally stopped before testing, never overwritten or uninstalled.
- Temporary app profiles and dedicated Unix sockets; no real user library opened or copied. Synthetic fixtures: two 480×300 RGB PNG gradients, 2 s 480×300 H.264 silent MP4 (15 fps), 1 s 320×200 GIF (6 fps). SHA-256 verified before and after the first native session.
- The smoke runner verifies first-launch settings, empty library, an AppKit window number, and actual IPC. Interactive mode asks for a real UI click and independently checks persistence after a complete app restart.
- Actions were performed through accessibility controls or observed app-window coordinates. State was checked in the UI and through the isolated `lwctl --json` socket where applicable. A read-only independent active-display wallpaper-URL fingerprint and login-item status were compared before/after, and no outstanding desktop swap state was allowed at cleanup. No personal filenames, wallpaper paths, account tokens or media are recorded here.

## Executed: first native release build

| Area | Result and evidence |
|---|---|
| Fresh launch, persistence | PASS. `bash scripts/qa-user.sh` and `bash scripts/qa-user.sh --interactive` both exited 0. First launch showed an empty library. Clicked General → Open Library at Launch OFF; after a full restart IPC still returned false and no library window was open until explicitly invoked from File → Wallpaper Engine Workshop. |
| Workshop provider browsing | PASS. Real public search results loaded from Steam; default browse reported 2,733,716 results. The video type filter narrowed results to 1,119,113; Video + Landscape to 15,799. Recently Updated changed the returned result ordering. These are counts observed at test time, not fixed fixtures. |
| Workshop query, pagination | PASS. Next advanced from page 1 to 2; searching `waterfall` then returned to page 1 of 6 (153 results) while keeping type/category/sort. Exact quoted nonsense query `"LwQAzz47x9NoSuchWallpaper"` returned the empty-state message and disabled page navigation. Clearing the search restored 15,799 filtered results. Steam itself returns approximate matches for an unquoted nonsense query; this is provider behavior, not a local parsing defect. |
| Workshop preview | PASS for metadata and dialog controls. Opened Preview and saw actual author, wallpaper type/size, publish/update dates, tags, subscriber/view/favorite counts, and description. The sheet exposed a preview image element and a distinct Subscribe/Unsubscribe on Steam handoff. Closed the sheet normally. The existing handoff opens a Steam page; it is not an in-app account mutation. No actual subscription change was performed. |
| Workshop download/account cancellation | PASS. Clicked Download in the disposable profile; Steam QR sign-in dialog appeared. Cancelled before authenticating. Cards returned to Download, linked Steam account false, and the library count remained four. No wallpaper archive or scene assets downloaded. |
| Appearance | PASS for selector/UI and persisted setting. Original, macOS accent and LiveWall theme choices were present; selected macOS accent and theme and checked corresponding IPC values. Switched System → Light → Dark → System and observed selected segments. A separate raw-pixel screenshot comparison for each desktop tint mode was **not run**. |
| Playback/settings | PASS. Transition ON/OFF correctly enabled/disabled style and duration controls; default volume slider displayed 27%. Privacy idle-lock switch enabled/disabled the interval control and was restored. Shortcuts and privacy pages opened; no global hotkey was changed, no Touch ID prompt approved. |
| Library import | PASS. Used the native file chooser to select only the four synthetic fixtures. Library showed four items, two videos and two images; GIF was optimized into a playable HEVC video. |
| Library views and inspector | PASS for grid/list switching, kind counts, geometry controls (Custom zoom 1.6), playback speed 1.5×, and reset to defaults. **FAIL** for filter/selection consistency in this first build (see below). |
| Folders | PASS for creating a disposable non-private folder by name. |
| Real desktop and playback | PASS. Selected only Desktop 1 and applied synthetic PNG. The app reported `owned`, captured=true, current path under the QA profile, no error, and desktop summary displayed the fixture. Applied silent MP4 to the same desktop; default covered-window pause appeared correctly. Disabled that one QA-only pause preference, confirmed playing=1 beyond the preview, and manually paused before Workshop search. The source fixture hashes remained unchanged. |
| Cleanup | PASS. The runner quit only its child normally; process list confirmed no remaining LiveWall. Active-display wallpaper fingerprint and login-item status matched baseline, swap-state absent, and the temporary profile was removed. SHA-256 of the installed app's existing settings/library files matched the pre-session values exactly. No real Steam authentication, subscriptions or login-item mutations. |

### Regression found by the UI run

**Hidden selection remained actionable.** On the first build, importing four fixtures selected the video QA-animation. Switching the library kind to Images showed only QA-hills and QA-sunset. Switching to List still left QA-animation (video) visible and playing in the Inspector, with Apply/Delete enabled despite the item being excluded from the visible list. Verified both in the accessibility tree and an actual native screenshot. This could lead to editing/applying/deleting the wrong item.

The scoped fix clears a selection no longer visible after kind, query or folder changes, and exits a Stage whose selection becomes invalid. The corrected build passed the native regression retest below.

### Performance sampling

Measured the single test LiveWall process using `ps -p PID -o %cpu=,rss=` once per second after other test builds finished, on the same initial native-release session. %CPU is macOS per-process CPU percent (one core ≈ 100%); RSS is resident KiB converted to MiB. Short samples only; no GPU/frame-time instrumentation or pre-change benchmark.

| State | Samples | Mean CPU | Peak CPU | Peak RSS |
|---|---:|---:|---:|---:|
| Synthetic PNG desktop; idle app | 5 | 0.94% | 1.3% | 294.7 MiB |
| Silent 480×300 video in inspector; image desktop | 5 | 1.86% | 2.1% | 296.1 MiB |
| Silent 480×300 video desktop plus inspector (IPC playing=1) | 5 | 3.20% | 3.6% | 298.2 MiB |
| New public Workshop query and thumbnails; manually paused desktop video | 20 | 3.66% | 21.6% | 307.7 MiB |

Workshop settled to 1.2% CPU on the final sample. RSS reflects the full session, including previously browsed pages and both media types; these are not cold-start-memory numbers, not evidence of an improvement over the old build, and not a long-run leak test.

## Targeted native regression: corrected release build

Repeated the interactive QA startup and persistence test on the corrected release build, with a new isolated profile. Used the IPC API only to seed three synthetic fixtures, then performed actual native UI selections and menu commands.

| Regression | Result |
|---|---|
| Hidden selection when kind/view changes | PASS. Selected QA-video, observed its Inspector and Apply/Delete controls, switched to Images. The video Inspector disappeared. Switching to List did not resurrect it; Wallpaper menu Apply/lock/rotate/delete actions were disabled. Restored All without resurrecting selection. Selecting QA-hills and then applying a matching image filter and Grid view retained its Inspector. Searching QA-sunset excluded QA-hills and closed its Inspector. |
| Workshop exact-search messaging | PASS. The search field help and visible Russian “Кавычки для точного поиска” hint explain Steam approximate results. The quoted nonsense query displayed “Ничего не найдено. Попробуйте другие слова или фильтры.” Both page buttons disabled. Clearing returned public results. |
| Workshop public-only destination | PASS. Created one ordinary QA folder and one empty private QA folder with the native folder dialog; no authentication happened. Both appeared in the sidebar. Workshop's picker offered only Unfiled and the ordinary folder, never the private folder. Selected the ordinary folder successfully; did not download. |
| Stage refresh and invalidation | PASS. Opened QA-sunset via View → Preview Wallpaper, then used Wallpaper → Rotate 90° clockwise. The displayed gradient physically rotated and the metadata changed from 480×300 to 300×480 while Stage remained open. Isolated IPC confirmed the same UUID with updated dimensions. Original source PNG hash remained identical. Selecting the empty public folder while Stage was open exited the preview, returned to the library, and correctly showed no matching wallpaper. |
| Russian duration localization | PASS. Actual Privacy settings displayed “15 минут”, replacing the English “15 Minutes” seen in the initial GUI run. |
| Cleanup of corrected release build | PASS. Interactive runner exited 0, no LiveWall remained, isolated profile removed after wallpaper/login-item baseline checks, no outstanding swap-state, installed binary SHA-256/version and real settings/library SHA-256 unchanged. |
| Stage sidebar overlap (newly observed) | With the sidebar visible, the full-bleed Stage layout positioned title, Apply and a portion of the Lock Screen button beneath the sidebar; the thumbnail strip also began there. Screenshot and AX confirmed controls existed, but their visual/mouse targets were obscured. Hiding the sidebar restored all controls and the thumbnail strip. The final safe-area layout correction passed a focused native retest (below). |

### Final Stage-only regression: safe-area release

PASS on the final rebuilt/signed arm64 release. Repeated the noninteractive smoke and interactive launch-setting/restart checks in two fresh profiles, both exit 0. Seeded two synthetic images through the isolated IPC and opened the native Stage using View → Preview Wallpaper in the standard window. With the sidebar **expanded**, screenshot and accessibility tree confirmed the title, metadata, full Apply/Lock Screen/Close controls and both thumbnails were visible to the right of the sidebar. A real mouse click on the second thumbnail changed the Stage image/title to QA-sunset. Collapsed the sidebar, verified the controls and strip shifted correctly without clipping, and clicked the first thumbnail to select QA-hills. Re-expanded the sidebar, verified the same layout again, and clicked the visible Close button with the mouse, returning to the library. No real desktop/lock-screen change was performed in this last targeted pass; isolated desktop IPC reported idle/no error. App output contained no matching constraint-conflict or panic diagnostics during the pass.

Final cleanup: both temporary profiles removed only after desktop/login guards, no LiveWall process remaining, original active-display wallpaper fingerprint unchanged, real settings/library SHA-256 unchanged, no outstanding swap state, installed LiveWall binary SHA-256/version unchanged.

## Remaining scope / constraints

This execution does not cover every checkbox or all permutations. Real Steam subscription/unsubscription and authenticated downloads, explicit system login-item changes, new OS permissions, Touch ID/private data unlock, lock-screen mutation, multiple displays/Spaces, prolonged soak and 4K/GPU/FPS benchmarks were not run. The separate automated report records additional tests. The original Russian privacy page displayed “15 Minutes” rather than Russian; the final focused retest confirmed the corrected “15 минут”. Long localized labels can still truncate at compact widths. No claim is made that every localization or accessibility control passed.

## HTML design reference check (not native QA)

Separately, on the Windows host, a temporary self-contained copy of the HTML design reference was exercised in an isolated headless Chrome profile with external connections blocked. 3 design variants, 90 screen/theme combinations, 28 settings-subpage navigations, 186 toggle checks, 548 choice checks, 66 slider moves and 12 arrow-key navigations completed with zero harness or JavaScript runtime errors. The test copy/profile was discarded. This only tests the reference's DOM interactions, not the Rust/AppKit app.
