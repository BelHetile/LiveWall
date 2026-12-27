# Native first-user QA

**Target:** a logged-in Apple Silicon Mac, macOS 15 or later, running this checkout's app bundle. A browser demo, CLI-only test or successful compilation does **not** count as a native UI pass. Use a disposable macOS user for changing the desktop, login items, privacy preferences, global shortcuts or sound. Never use a real Steam subscription, password, library or personal wallpaper as an automated fixture.

## Start the isolated app

From the repository root, with the regular LiveWall app closed:

```sh
bash scripts/build.sh               # build locally; no --install
bash scripts/qa-user.sh             # noninteractive, native first-launch smoke
bash scripts/qa-user.sh --interactive
```

The smoke pass checks the default launch preference, an empty library, an AppKit window number and an IPC response. The interactive pass then asks you to **click** the launch preference off, reads it back through the app and restarts the same test profile to check persistence. Open the library again from the menu bar and use the matrix below before pressing Return in the terminal. The test instance has its own data directory and socket. It quits normally and removes its temporary data on success. A failed run keeps the temporary location printed to the terminal. A separate data directory does **not** isolate the Mac's desktop, system audio permissions, login items or the Steam account.

Use small, disposable, known-good media files (image, video, GIF) and a second file with the same display name. For generated video fixtures, use `bash scripts/fixtures.sh` if ffmpeg is available. If no approved network connection or test Steam account is available, mark those checks **blocked** rather than treating a mock, a redirect or a disabled control as success.

## Click-through matrix

For each row, record **pass / fail / blocked / not run**, OS version, app commit, and (for failures) numbered steps, expected vs. actual result, and whether it survives relaunch. Check both the narrowest usable window and a wide window. Check Russian and English text and keyboard focus order.

| Area | Actual user actions | Look for |
|---|---|---|
| First run and library | Open the empty library; cancel the add chooser; add each fixture from the chooser and drag a duplicate; type/erase a query; switch grid/list, kind, and sort. | No crash on empty/cancel. Names, results and counts agree; changing sort does not apply or delete a different item. |
| Folders and navigation | Create, rename, assign an icon, move a test item, switch folders; request delete then cancel; finally delete only a test folder. Cycle Library, Desktops, Stage and Workshop; reopen the window from the menu bar. | Right item remains selected or selection clears; no stale inspector/player; only the chosen folder changes. |
| Inspector and display | On disposable wallpaper, choose Fill/Fit/Stretch/Center/Custom, change offset and zoom at both ends, rotate, preview, adjust mute/volume/speed, seek and set a still. Apply to one desktop, all desktops, then isolated lock screen. | Preview and rendered result agree; no unexpected sound, orientation jump, copied source modification or leaking a private wallpaper after lock. |
| Player and schedules | Previous/next/random, pause/resume, mute/global mute, next on timer, sequential/shuffle; rapidly change items during a transition. | Label, actual playback and active item agree; rapid clicks do not leave a disabled control, duplicate window or orphan player. |
| Workshop query | Open with the sidebar and keyboard/menu shortcut; search words, empty text, Unicode, a valid Workshop URL or ID, and a malformed link. Search A then B rapidly; try offline and retry online. | Latest query wins; progress ends; error and empty result are distinct; malformed input does not download the wrong item. |
| Workshop filters | Iterate each type and sort (including Recently Updated); try category alone, with type + search text, then clear it; change mature-content visibility only in a test profile. Page forward/back, change filter from page 2, test first/last page and empty combinations. | Every choice takes effect together; a new query starts on page 1; navigation disabled at boundaries; old cards/thumbnails don't return. |
| Workshop preview | Open Preview and double-click artwork. Try long/missing author or creator ID, missing image/date, tags/description, different wallpaper types. Close/reopen different cards, resize while loading, use Return/Escape. | Correct image, author or truthful fallback, kind, timestamps, size/tags/stats when available. No invented values, stale image, clipped controls or external action from Preview alone. |
| Workshop accounts | Use the subscription management action for one known test item; verify the destination item before making changes. Exercise actual Subscribe/Unsubscribe only with an explicitly authorized test Steam account. Separately test Download, consent cancel, error/retry and destination folder. | Subscription and local download are not conflated. Record whether the operation was completed in-app or by Steam handoff. Refusal/cancel leaves account and library unchanged. |
| Appearance and tint | Choose System/Light/Dark; cycle built-in accents and a custom accent/canvas. Switch every wallpaper tint mode, apply different photos, videos and scenes, turn tint off, toggle OS appearance, relaunch. Compare the preview vs. the desktop; inspect the lock-screen still separately. | Tint follows the selected theme on supported surfaces, preserves readable contrast and native controls; verify the original file is byte-identical. Off restores original rendering. Record any intentionally untinted surfaces. |
| General and Playback settings | Change language, Dock visibility, launch preference, auto-pause options, release timeout, optimization/frame-rate choices, transition kind/duration, shuffle, global/default volume and scene frame rate. Try slider ends and numeric entry. | Dependent rows enable/disable immediately; values persist across a restart; switch back to baseline. Do not change login items or OS permissions outside a disposable account. |
| Privacy and shortcuts | In the disposable account, use a test-only private folder, lock/cancel/unlock, idle/screen-lock preferences and hide-from-desktop options. Assign, clear, conflict-check and cancel recording a shortcut. Try per-item shortcuts on a disposable wallpaper only. | Locked items hidden as intended, cancel doesn't unlock, no hotkey accidentally applies during recording, previous binding preserved on conflict. |
| Robustness/performance | Reopen the Workshop repeatedly, page quickly, resize while images load; repeatedly open/close sheets; switch away mid-request. In Activity Monitor observe CPU and memory before/after idle and several rounds; repeat with a realistic library. | Responsive foreground controls, no wrong thumbnails, runaway work after navigation, rising idle CPU or repeatable unbounded memory growth. Capture measurements rather than asserting a speedup. |
| Exit/relaunch | Quit normally from the menu or QA runner; start another fresh QA session. In the disposable account compare desktop pictures/login item/hotkeys to their starting state. | No lingering app or active downloads; original desktop restored; no preferences carried into another QA profile. |

## Complementary automated checks

Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked --features livewall/test-support -- -D warnings`, and `cargo test --workspace --lib --locked` on macOS. Run the existing native end-to-end suites **one at a time** using [.github/CONTRIBUTING.md](CONTRIBUTING.md#tests); they may touch real desktop state. None of those by itself verifies the click-through matrix. Keep checks not actually executed unmarked.

Offline, without a display: run `cargo test --locked -p livewall-core-tests -p livewall-proto -p livewall-workshop`. On Unix, add `-p lwctl` to exercise the real CLI against a disposable socket. Run the tint persistence test only on a disposable, logged-in Mac: `cargo test --locked -p livewall --test e2e_wallpaper_tint -- --ignored --test-threads=1`. It launches the real app twice, but uses an isolated data directory and never signs into Steam.
