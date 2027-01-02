# Changelog

All notable changes to LiveWall are listed here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and versions follow
[Semantic Versioning](https://semver.org/).

## [2.4.0] - Unreleased

### Added
- **Updates in the app:** **Check for Updates…** in the LiveWall menu and in the settings. Every update is signed, and
  LiveWall asks before it installs one. It looks for updates on its own only if you turn that on.
- **Playlists** that change the wallpaper by a timer, the time of day, the day of the week or by hand, for all desktops
  or single ones. Each can have its own transition and shortcut.
- **Images and GIFs on other displays**, also a different one on every desktop: right-click a wallpaper and choose the
  display. Videos, scenes and web wallpapers still play on the primary display only.
- **Links instead of copies:** new images, GIFs and videos can stay where they are. Turn off **Settings → General → Copy
  Added Files into Library**.
- **Another folder or disk for the library:** **Settings → General → Library → Location**. The old files stay as a
  backup.
- **A Lock Screen tab in the inspector**, where you can now also choose the frame of a GIF, the time of a scene or
  another image.
- **A small window in the menu bar** with what is playing, previous and next, the volume and the playlists. The full
  menu is one click away.
- Downloads can be stopped in the library, and `.tif` files can be added.
- `lwctl` has commands for playlists, linked files and moving the library, and explains every command with `--help`.

### Changed
- **Less memory:** on a MacBook Pro with two desktops, images and videos take about 25 MB instead of 75 to 95, a web
  wallpaper 56 MB instead of 142 and a scene 380 MB instead of 450. An open library with hundreds of wallpapers takes
  less than half of what it took.
- **Faster with large libraries:** every change is saved several times faster, and many files are added at once.
- LiveWall asks before it replaces a moving wallpaper of macOS with a still on the Lock Screen, because it could not
  bring that wallpaper back.
- Menus, settings and messages use plainer words, the Russian translation is complete, and numbers, sizes and units
  follow the language.
- The installation command upgrades any version from 2.0.0 on, finishes what was interrupted, and uses your own
  Applications folder when the common one is not writable.

### Fixed
- Your own desktop pictures come back on every desktop of every display, also on desktops that were not visible, after a
  crash, and when macOS loses the change.
- LiveWall crashed at every start on macOS 15 once all shortcuts were cleared.
- Deleting a web wallpaper crashed LiveWall if no web wallpaper had been shown since it started.
- Some damaged scenes from the Workshop crashed or froze LiveWall.
- Sounds a scene had ended went on, one sound that could not be played stopped the others, some music visualizers
  stopped with an error, and web wallpapers kept every sound they had played in memory.
- The still of a scene with a video inside needed up to 1 GB of memory, and some of these videos were not shown.
- Converted WebM and MKV videos looked much worse than the original, converted GIFs were lighter, and the colors of
  some videos changed. WebP pictures could not be turned, and turning cost JPEG and HEIC photos quality and their HDR.
- Videos that were cut without converting them often had no still for the Lock Screen and were black for a moment at
  every repetition.
- A wallpaper from an external disk turned black or stood still after the disk was pulled out, also once it was back.
- A link to a playlist or a channel downloaded all of its videos, although only one was kept.
- Web wallpapers that show a website stayed empty after a moment without network, and a muted one could still be heard.
- A wallpaper added from a locked or read-only file could not be made private, and its file stayed behind when it was
  deleted.
- A number typed in the inspector or the settings was lost after a click elsewhere, or overwritten during a download.
- The slider under the preview could stop seconds away from the moment it was moved to.
- The first double-click on a wallpaper could set the one next to it.
- Shortcuts stopped working when another app came to the front or the private folders locked while one was being
  recorded.
- Escape did not close dialogs in Russian.
- The Dock icon and the menu bar of LiveWall disappeared while only the settings were open.

### Upgrading
- **From 2.3.0 or older** use the command in the README while LiveWall is open, and do not quit it first. These versions
  cannot update themselves and forget your own desktop pictures when they quit; the command remembers them. The DMG is
  for a first installation. Your library and settings stay where they are.
- **Before you go back to 2.3.0 or older**, copy all linked files into LiveWall. Older versions do not know linked files
  and a moved library and could change your original files. They also forget your playlists.

## [2.3.0] - 2026-12-28

### Added
- Reworked Wallpaper Engine Workshop browser: search by words or item link, filter by wallpaper type, category and
  age rating, and sort by relevance, weekly trend, subscribers, publication date or last update. A larger preview
  shows available author, dates, description, tags and other item details. Use quotes for exact Steam searches.
- Download into an unfiled or public library destination. Subscribe or unsubscribe on the item's official Steam
  page; these account actions are separate from copies downloaded into LiveWall.
- **Settings → Appearance → Live Wallpaper Tint** follows the macOS accent or the LiveWall theme. Original colors
  remain the default. The tint affects the live desktop and stage preview, not source files or lock-screen stills.
- Optional **Adaptive Frame Rate** targets 30 FPS on battery or UPS and 60 FPS on unlimited external power for
  scenes and web animation callbacks. GIFs skip excess presentation frames without changing animation timing;
  native video and browser-native video/CSS animation timing stay unchanged. Disabling restores the manual rate.
- New command-line options: `lwctl workshop search --category Nature --sort updated` and
  `lwctl workshop download --folder PUBLIC_FOLDER_ID`.

### Changed
- Bounded, Retina-sized Workshop preview cache; load thumbnails around the visible viewport, cancel stale requests
  and release previews when leaving the Workshop or hiding the library.
- Improved paused-video unloading, still-image scheduling, hidden previews and covered-desktop playback policy.
  In a repeated synthetic 4K pause/unload test the earlier process-memory increase did not recur.
- The installer validates the staged bundle and preserves the previous app if replacement fails.
- PolyForm Strict License 1.0.0 applies prospectively to LiveWall's own source and documentation; earlier grants
  and third-party licenses remain in effect. See [COPYRIGHT.md](COPYRIGHT.md).

### Fixed
- A delayed Workshop reply is ignored after a newer search, and deferred inspector controls retain the original
  item identity. Switching language preserves the query, filters, page and destination.
- Library and Workshop imports retain their checked destination. Missing, changed or private Workshop destinations
  are rejected instead of silently publishing elsewhere; checked private-library imports stay private.
- Folder actions retain their original IDs across rename or reordering, and a delayed confirmation rejects changed
  membership or privacy state.
- Local WebKit wallpapers can load their contained files again; stale rendering callbacks cannot replace the
  current wallpaper, and playback status correctly reflects settled transitions.
- Hardened recovery from corrupt library/settings data, IPC framing, media loading, Workshop responses, scene
  packages and helper processes with bounded parsing and explicit error handling.

### Validation
- 701 native test executions passed on Apple Silicon, including a hardware media smoke test and six isolated
  actual-app end-to-end cases. The count includes reused test modules, not 701 distinct cases. Strict Clippy,
  formatting, 11 installer mock cases and the signed arm64 bundle checks also passed.
- Native AppKit and synthetic desktop media retests verified selected Workshop, folder, tint, WebKit and 4K
  playback scenarios. See the [QA reports](.github/QA_DEEP_REVIEW.md) for evidence and remaining limitations:
  real Steam account changes, multi-display stress, measured rendering FPS and device energy were not tested.

## [2.2.0] - 2026-12-27

### Added
- Wallpaper Engine scenes play natively: layers and effects, particles, puppet animation and physics, text and clocks,
  parallax, scripts, sounds and videos inside scenes. The settings of a scene are in the inspector. Scenes pause and
  unload like videos and give the lock screen a still. Only what changes is drawn again, so a scene where nothing moves
  costs next to nothing.
- Web wallpapers from Wallpaper Engine, with their settings, including pictures and folders of your own. A page sees
  only its own folder, and what it remembers goes with it.
- Visualizers in scenes and web wallpapers move to the sound of your Mac. macOS asks for a permission the first time;
  *Settings → Playback → React to Sound* turns it off.
- Widgets of scenes and web wallpapers can be clicked and dragged on the desktop.
- *File → Browse Wallpaper Engine Workshop…* (⌘B): search the Workshop, look through what is popular, and download
  scenes, videos and web wallpapers with your Steam account. You sign in by scanning a QR code with the Steam app;
  LiveWall never sees your password.
- Drop files, folders and links on the library window, or files on the Dock icon, to add them. A folder from a
  Wallpaper Engine library, its `project.json` or a `scene.pkg` works too.
- Settings → Playback → *Wallpaper Engine Scenes*: frame rate, scene files and the Steam account.
- `lwctl workshop`, `lwctl properties` and `lwctl set-property`.

### Changed
- Files that can't be added are named together with the reason; before, nothing happened.
- LiveWall needs less energy and memory: switching desktops no longer makes macOS load the desktop pictures again,
  the preview in the inspector rests while the library is closed or covered, and very large pictures are loaded no
  bigger than the screen can use.

### Fixed
- LiveWall starts on macOS 15 again.
- A new wallpaper could show for a moment before its transition began, and a video that replaced another wallpaper
  without an animation began with a black desktop.
- On macOS 26 the first rows of the pages in Settings were hidden below the toolbar.
- *Take Private Wallpapers off the Desktop* works at once, also while the folders are locked.
- A wallpaper added to a private folder stays private when it needs optimizing; it used to land among the public ones.
- Private folders lock when an external display connects, not whenever something about the displays changes.
- Restarting or shutting down the Mac is no longer called off by LiveWall.
- *Random Wallpaper* and *Shuffle* reach the whole library; with 2, 4, 5, 8 or 10 wallpapers and many other numbers
  they went back and forth between the first two.
- `lwctl library list` works for libraries of more than about a hundred wallpapers.
- *Next*, *Previous* and *Random Wallpaper* change the desktop you are on, also when it has a wallpaper of its own, and
  the menu names the wallpaper of that desktop.
- The speed of a wallpaper changes at once, not after the next pause.
- Saving a style without a name and removing an icon of your own no longer crash LiveWall.
- GIFs with very short delays keep their speed when they are converted; they played five times too fast.
- Adding a whole folder of wallpapers no longer reads all of them into memory at once.
- Rotating a wallpaper while it is moved, removed or converted no longer leaves files behind, and neither does quitting
  in the middle of a conversion.
- Starting LiveWall a second time no longer deletes what the running one is downloading.
- A library file that can't be read is put aside instead of being written over.

## [2.1.0] - 2026-10-16

### Added
- The whole app is in Russian as well as English, and a language picked in Settings applies at once.
- Your own styles: save the current colours under a name, and import or export them as `.livewall-style` files.
- Folder icons: an SF Symbol or one of your own images for any folder.
- A shortcut for any wallpaper: the first press puts it on the desktop, the lock screen or both, the next press
  brings back what was there before. It works for wallpapers in private folders without unlocking them.
- Turn a video or image that is stored on its side by 90°, from the inspector or the context menu.
- Settings → Privacy → *Take Private Wallpapers off the Desktop*.
- Settings → General → *Show in Dock*: turn it off to keep LiveWall in the menu bar only.
- `lwctl rotate`, `lwctl item-hotkey` and `lwctl folder icon`.

### Fixed
- Locking a private folder no longer takes its wallpaper off the desktop, and automatic change leaves it there
  until you unlock.
- A private wallpaper on the desktop or picked for the lock screen is no longer swapped for another one on the
  lock screen, in Mission Control and after quitting LiveWall.
- Photos taken in portrait no longer show on their side on the desktop.
- Some optimized videos showed shifted or turned.
- The toolbar fits again on macOS 26: Add, Search and Settings no longer hide behind ». Buttons stay readable
  when the window is in the background, and Russian labels are no longer cut off.
- *Pause When Desktop Is Covered* works again with a zoomed window: coverage is measured on the screen between the
  menu bar and the Dock, as in 1.x, so a window that fills it pauses the wallpaper.
- Settings open in their own window again, with Liquid Glass on macOS 26 and newer. As a sheet they were taller
  than the library on smaller screens and left the library window moved down after closing. Pages scroll when
  the screen is too short.

## [2.0.0] - 2026-10-16

LiveWall is now a native Rust app for Apple Silicon Macs on macOS 15 or newer. It starts with an empty library.

### Added
- Videos (mp4, mov, m4v, webm, mkv), animated GIFs and images (png, jpg, heic, webp, tiff, bmp) as wallpaper below
  the desktop icons on every Space, including full-screen app Spaces; one wallpaper for all desktops or one per
  desktop.
- Library window with folders, search, grid and list views, an inspector for every wallpaper, drag & drop and
  video links through yt-dlp (YouTube first). New files land in the folder being viewed; folders can be created
  private, renamed and deleted in the window; Delete removes the wallpaper under the pointer.
- Fill, Fit, Stretch, Center and Custom (position and zoom) per wallpaper, plus volume, mute and speed; the
  inspector preview can play with sound while the desktop copy stays silent.
- Animated transitions between wallpapers (fade, wipe, wave, grow, directional sweeps and more), with a global
  default and per-command options in `lwctl`.
- Optimize for This Mac: conversion to HEVC at screen size with a frame-rate limit using Apple's VideoToolbox;
  HDR and 10-bit kept; ffmpeg only for formats macOS can't read. New imports are optimized when it helps.
- Smart pause for full-screen apps, covered desktops, Low Power Mode, heat, focus (optional) and app rules;
  playback stops while the display sleeps, the screen is locked or the screen saver runs. The menu bar and the
  library toolbar show whether the wallpaper plays, is paused or unloaded and why, and how sound is muted. Paused videos are unloaded after a delay and replaced by their exact
  paused frame.
- The macOS desktop picture follows the wallpaper as a still frame, so the lock screen and Mission Control
  match; the frame can be picked, or a separate lock screen wallpaper chosen. The original desktop picture of
  every Space is restored on quit and after a crash; still frames nobody shows are deleted.
- Private folders: hidden from the library, the menu bar and the desktop until unlocked with Touch ID or the Mac
  password; they lock again on screen lock, display sleep, idle time or ⌃⌥⌘X. A folder can be hidden entirely
  while locked. Files of private folders live in a hidden, owner-only `private/` directory.
- Rotation on a timer, in order or shuffled.
- Global hotkeys for next, previous, random, pause, mute, volume and lock, checked against shortcuts macOS
  already uses; menu bar item; a Dock icon only while the library window is open; launch at login.
- Light, dark and system appearance with six color themes and a custom accent.
- `lwctl`, a command-line client for everything the app does, bundled inside the app.
- Menu bar item and messages in English and Russian.
- One-line installer that verifies the download against the release's SHA-256 checksums; DMG and zip on every
  release.
