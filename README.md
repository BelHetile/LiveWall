<p align="center"><img src="resources/AppIcon.iconset/icon_256x256.png" width="128" alt="LiveWall icon"></p>

<h1 align="center">LiveWall</h1>

<p align="center">
  Videos, GIFs, images, Wallpaper Engine scenes and web wallpapers on your macOS desktop, below the desktop icons,
  on every Space. A native app written in Rust, with hardware video decoding.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-15%2B-blue" alt="macOS 15+">
  <img src="https://img.shields.io/badge/Apple%20Silicon-only-lightgrey" alt="Apple Silicon only">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-PolyForm%20Strict%201.0.0-orange" alt="PolyForm Strict 1.0.0 license"></a>
</p>

<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a></p>

## Requirements

- macOS 15 Sequoia or newer.
- A Mac with Apple Silicon (M1 or newer).
- Optional: [Homebrew](https://brew.sh). LiveWall uses it to install `ffmpeg` (for WebM, MKV, VP8 and AV1 on Macs
  without AV1 decoding) and `yt-dlp` + `deno` (for links). It asks before installing anything. MP4, MOV, GIF and
  images need nothing extra.
- Optional: a Steam account that owns [Wallpaper Engine](https://store.steampowered.com/app/431960), to download
  from its Workshop and to show scenes.

## Install

```bash
curl -q --proto '=https' --proto-redir '=https' -fsSL https://raw.githubusercontent.com/BelHetile/LiveWall/main/scripts/install.sh | bash
```

The script is for a genuinely **fresh installation only**. It downloads the latest release, checks the ZIP against
its `SHA256SUMS.txt`, verifies the bundle identity and strict code seal, and checks for recognized existing local
LiveWall application or profile evidence. It refuses existing evidence or unknown state, including a stopped older app.
The installer never quits, replaces, or launches LiveWall; it refuses a residual installer lock and publishes a new app only to an absent `/Applications/LiveWall.app`
using exclusive filesystem rename. Run as your own account, not with `sudo`. If macOS refuses the helper, the volume
does not support exclusive publication or you lack write permission, stop; do not strip security attributes or use an old installer.
If publication fails or is uncertain, preserve the indicated private stage and `.LiveWall.install.lock` in `/Applications`; do not clear them to retry.
A checksum and ad-hoc code seal do not prove publisher identity, and no recognized local evidence is not proof of no past use.

In an updater-enabled release, use **LiveWall → Check for Updates…** in the application or menu bar menu.
**Settings → General → Software Updates** also offers a manual check and optional automatic background checks,
which are off by default. Installation requires your confirmation. If the HTTPS update feed, public key for
verifying signed update archives or bundled Sparkle framework is not configured, the controls are unavailable. Existing users need a separately verified manual migration before replacing an older release;
the fresh-only installer does not perform upgrades.

**Before a first manual upgrade from 2.3.0 (including the DMG):** do not quit or replace a running older
LiveWall if the original desktop picture has not been restored or recovery is uncertain. The old release can
discard its recovery journal even when restoration fails. Preserve a verified backup of the complete library,
settings, managed media and original-wallpaper recovery evidence before any shutdown or replacement. Do not
delete or edit the journal, guess a Space identity, or regard a missing journal after Quit as proof of restoration.
If restoration or the backup cannot be verified, stop; use a supervised recovery procedure before upgrading.
The fresh-only installer cannot certify legacy restoration, identify every historical storage location or make
a concurrent launch impossible. Existing or uncertain users must not use a DMG or other installer as a workaround;
any manual replacement needs an independently verified, supported recovery and migration procedure first.

Or from the DMG (genuinely fresh install only). A Finder copy does not run the fresh-only installer preflight;
do not use it to bypass refusal or install over existing or uncertain LiveWall data.

1. Download `LiveWall.dmg` from the [latest release](https://github.com/BelHetile/LiveWall/releases/latest).
2. Open it and drag **LiveWall** to **Applications** only if you know this is a fresh installation and the destination is absent.
   If Finder offers **Replace** or **Keep Both**, cancel. Do not remove any earlier application, profile or recovery evidence.
3. LiveWall is not notarized. If macOS blocks the launch, use the normal **System Settings → Privacy & Security**
   approval provided by macOS, if you trust the release; otherwise stop.

## Build from source

Needs the Command Line Tools (`xcode-select --install`) and [rustup](https://rustup.rs);
`rust-toolchain.toml` pins the Rust version.

```bash
git clone https://github.com/BelHetile/LiveWall.git
cd LiveWall
./scripts/build.sh --install
```

`--install` uses the same fresh-only, nonprivileged installer; it does not upgrade or automatically launch.
For other profiles build without `--install` and keep the result separate.

`./scripts/build.sh` alone builds `build/LiveWall.app` without installing it. See
[CONTRIBUTING](.github/CONTRIBUTING.md) for tests.

## Features

- **Wallpapers:** videos (mp4, mov, m4v, webm, mkv), animated GIFs and images (png, jpg, heic, webp, tiff, bmp),
  below the desktop icons on supported Spaces, including full-screen app Spaces when eligible. Choose one wallpaper
  for all desktops or a different one per desktop on the primary display (keys 1–9 in the library, ` for all).
  Live rendering depends on display/Space topology and material support. The limited multi-display implementation
  is restricted to eligible public images and GIFs, not arbitrary wallpaper types or independent secondary-display
  playlists. Physical multi-display operation has not been validated.
- **Wallpaper Engine:** search the Workshop in the app, download scenes, videos and web wallpapers, and play them
  natively, without Windows or a virtual machine ([details](#wallpaper-engine)).
- **Library:** add files and folders with a button or by dropping them on the library or the Dock icon (files are
  copied by default; supported local media can also be linked without a copy), or
  paste a video link (YouTube first; other sites [yt-dlp](https://github.com/yt-dlp/yt-dlp) supports may work).
  New files land in the folder you are viewing. Folders (created private right away if you like, renamed,
  deleted and given an SF Symbol or your own image as icon from the folder menu), search, grid and list views;
  Delete removes the wallpaper under the pointer. Rename changes its library title, not the original filename;
  Show in Finder reveals the currently accessible file. Paste uses the selected import destination.
  Files already inside LiveWall's managed storage (including aliases) cannot be imported again; use the existing
  wallpaper or Move to Folder. External originals can still be imported again.
- **Per-wallpaper settings:** **Fill, Fit, Stretch, Center** or **Custom** (position and zoom), volume, mute and
  playback speed. The inspector preview can play with sound while the desktop copy stays silent. A video or image
  stored on its side can be turned by 90° (inspector or context menu); videos are not re-encoded for it.
- **Transitions:** fade, wipe, wave, grow, directional sweeps and more between wallpapers, rendered on the GPU.
- **Optimize for This Mac:** videos are converted to HEVC at your screen's size with a frame-rate limit
  (VideoToolbox, HDR and 10-bit kept). New imports are optimized automatically when it helps; videos that are
  already light are left alone.
- **Smart pause:** playback pauses when an app is full screen, windows cover the desktop, the Mac runs in Low
  Power Mode or gets hot, another app is focused (optional), or an app from your own rules runs; it stops while
  the display sleeps, the screen is locked or the screen saver runs. The menu bar and the library toolbar show
  whether the wallpaper plays, is paused or unloaded and why, and whether sound is on, muted for this wallpaper or
  muted everywhere. A video paused long enough is unloaded and replaced by its exact paused frame. On battery
  the wallpaper keeps playing.
- **Lock Screen and Mission Control:** while LiveWall runs, the macOS desktop picture follows the wallpaper as a still
  frame, so both match it. Your own pictures come back when LiveWall quits. With several displays, or with a wallpaper
  chosen for one display, LiveWall leaves the pictures of macOS alone.
- **Local Lock Screen preview:** choose a sampled still frame in the inspector and save the local preview. LiveWall
  does not support independent macOS Lock Screen assignment or a combined Desktop and Lock Screen setter. Legacy
  choices are retained as data, not sent to the system. Ordinary live wallpapers and verified native desktop
  stills are separate; an exact system restoration is not guaranteed after every crash or topology change.
- **Private folders:** their wallpapers disappear from the library and the menu bar until you unlock with Touch ID
  (or your Mac password). **Settings → Privacy → Take Private Wallpapers off the Desktop** hides private playback
  when privacy locks; earlier system desktop artwork or operating-system snapshots may remain until a safe
  replacement is verified. Folders lock again when the screen locks, the display sleeps, after an idle time or with
  ⌃⌥⌘X, and can be hidden entirely while locked. This keeps wallpapers away from casual glances; the files are not encrypted.
- **Automatic change and playlists:** use a timer (1–1440 minutes, ordered or shuffled), a daily schedule in local
  time, a weekly schedule (Monday through Sunday), or manual selection. Daily schedules begin at midnight; an
  unassigned weekly day leaves the current wallpaper in place. Use **New Playlist…** in the sidebar or File menu,
  drag existing wallpapers onto a playlist or use **Add to Playlist** in their context menus. Each playlist can
  have its own transition and shortcut; waiting for a video to end and shuffle apply in Timer mode, starting with
  the first member applies in Timer/Manual modes, and changing while paused applies to automatic modes. These
  preferences are retained when changing modes. Assign a list to the default desktop or a specific Space. Removing
  a member or deleting a playlist does not delete media. Import new files into the library first. A playlist with
  private members is hidden and its actions are paused while locked; public-only lists continue.
- **Menu bar and Dock:** a menu bar item and launch at login. The Dock icon shows only while the library window is
  open; turn off **Settings → General → Show in Dock** to keep LiveWall in the menu bar only.
- **Appearance:** light, dark or system; six color themes plus a custom accent. Save your own styles, and import
  or export them as `.livewall-style` files. In **Settings → Appearance → Live Wallpaper Tint**, choose **macOS Accent**
  to follow the system accent or **LiveWall Theme** to follow your palette. **Original Colors** (the default) turns
  the tint off. Only the live desktop and stage preview are tinted; source files and local sampled stills keep their colors.
- **Languages:** English and Russian everywhere; a new language in Settings applies at once.
- **Command line:** `lwctl` controls the running app (see below).

## Wallpaper Engine

Search by words or item link, then narrow the results by wallpaper type, category and age rating. Sort by best
match, weekly trend, total subscribers, newest publication or last update. A preview shows the metadata Steam
provides, including author, dates, tags and description. Type, category and age filters also apply to pasted links.

**Download** imports a copy into the LiveWall library; it does not subscribe your Steam account. Choose an unfiled
or public destination before downloading. If that folder is deleted or becomes private before the download finishes,
the import is rejected instead of placing the wallpaper somewhere else.
To subscribe or unsubscribe, open the item's subscription controls on Steam and confirm the change there.
Unsubscribing on Steam does not delete your LiveWall copy.

Open **File → Browse Wallpaper Engine Workshop…** (⌘B), type a few words or paste a Workshop link, and press
**Download**. The first time LiveWall

1. asks to fetch [DepotDownloader](https://github.com/SteamRE/DepotDownloader), a free open-source tool (32 MB,
   checked against a fixed checksum),
2. shows a QR code: scan it with the Steam app on your phone (the shield, *Steam Guard*). LiveWall never sees your
   password; the tool keeps the sign-in on your Mac until you use **Settings → Playback → Sign Out**,
3. downloads the shaders and textures scenes share from your own copy of Wallpaper Engine (about 70 MB). If you have
   that copy at hand, choose its `wallpaper_engine` folder instead.

You can also drop a wallpaper folder, its `project.json` or a `scene.pkg` on the library: the folders in
`steamapps/workshop/content/431960` of a Steam library work as they are.

| | |
| --- | --- |
| Scenes | layers and effects, particles, puppet animation and physics, text and clocks, parallax, scripts, sounds, videos inside scenes, presets |
| Web wallpapers | pages of any kind, 2D and WebGL, with your own pictures and folders in their settings; they run in WebKit, the engine of Safari |
| Both | visualizers that move to the sound of your Mac, widgets you can click and drag, and the settings the author made (in the inspector) |
| Stays still | widgets that show the track being played |
| Left out | images you would pick yourself in a scene's settings |
| Not supported | application wallpapers: they are Windows programs |

Scenes and web animations target 30 frames per second by default (**Settings → Playback** has 15 to 120), pause and
unload like videos. A local sampled still can be previewed and saved; this does not set the macOS Lock Screen.
Scene snapshot times are limited to 116 seconds
(plus four seconds of renderer warm-up) to keep simulation work bounded. Optional **Adaptive Frame Rate** switches the scene and
web animation callback target to 30 FPS on battery or UPS and 60 FPS on external unlimited power. GIFs skip
intermediate presentation frames above that cap while keeping their original animation timing. Turning it off
restores the saved manual rate and unrestricted GIF timing. Video and browser-native video/CSS animation timing
remain unchanged; the app does not re-encode media for this feature. macOS Low Power Mode and normal pause rules
continue to take precedence. `lwctl rules` reports effective requested targets (not measured rendered FPS).

**Sound.** The first wallpaper that moves to sound makes macOS ask whether LiveWall may record system audio. LiveWall
measures how loud the sound is and keeps nothing. Turn it off with **Settings → Playback → React to Sound**.

**Mouse.** Widgets take clicks without a permission. If the windows move aside when you click a wallpaper, that is
macOS: set **System Settings → Desktop & Dock → Click wallpaper to reveal desktop** to *Only in Stage Manager*.

A web wallpaper can use the internet like any page. It sees only its own folder on your Mac: files you choose in its
settings are copied there.

## Hotkeys

Change or clear them in **Settings → Shortcuts**:

| Action | Default |
| --- | --- |
| Next wallpaper | ⌃⌥⌘→ |
| Previous wallpaper | ⌃⌥⌘← |
| Random wallpaper | ⌃⌥⌘R |
| Pause / resume | ⌃⌥⌘Space |
| Mute / unmute | ⌃⌥⌘M |
| Volume up / down | ⌃⌥⌘↑ / ⌃⌥⌘↓ |
| Lock private folders | ⌃⌥⌘X |

Hotkeys need no permissions. Combinations macOS already uses are refused, and LiveWall says what uses them.

Any wallpaper can have its own desktop shortcut (**Shortcut** in the inspector): the first press selects it for
the desktop, the next press restores the previous LiveWall selection. Independent Lock Screen and Both scopes
are unsupported; old shortcut records are retained but are not registered or replayed as desktop shortcuts.

## Command line

`lwctl` is inside the app. Link it somewhere on your `PATH` if you like:

```bash
ln -s /Applications/LiveWall.app/Contents/MacOS/lwctl /usr/local/bin/lwctl
```

`lwctl [--json] <command>` talks to the running LiveWall. Exit codes: 0 ok, 1 error, 2 LiveWall not running,
64 usage error.

The local IPC request limit is 1 MiB per newline-terminated frame, and the separate reply limit is 256 MiB
so large libraries can still be listed. Oversized results return an error rather than a partial list. Split
CLI imports of over 2,048 paths (maximum 4,096 UTF-8 bytes per path) or bulk library moves/removals of over
10,000 IDs into smaller requests. Workshop search text/category limits are 2,048/256 UTF-8 bytes. At most
two costly IPC requests per admission group (large projections or preparation work) run concurrently; extra
requests return `BUSY`, so ordinary status/cancel/quit requests are not queued behind that work. The CLI has
a five-second connection deadline and a one-minute complete request-write/reply-read deadline each; a timeout
does not cancel an already accepted operation. These transport limits do not change native file-picker batching
or claim to bound all background download jobs.

Moving wallpapers across the public/private boundary may return `BUSY` before changing folder membership or
authoritative media if the app cannot yet safely retire an old preview or system desktop still. Switch to another
wallpaper if needed, wait for artwork work to finish, and explicitly retry the move; LiveWall does not replay a
stale selection automatically. Some artwork from older releases may remain `BUSY` even after switching if its
use cannot be verified; LiveWall does not guess which old files are safe to remove. A privacy relocation protects
the active managed library only: it does not secure or erase retained storage migration backups, exported copies,
external originals or operating-system snapshots.

LiveWall writes your own desktop pictures down before it replaces them with a still of the wallpaper, and gives them back
when it quits. After a crash the next start does that. A picture you choose yourself in the meantime stays. `lwctl desktop`
shows the state of every desktop. There is no separate wallpaper for the Lock Screen, it shows the picture of the desktop.

The separate **Default Screen Integration** preference (off by default) allows an explicitly planned one-shot
static desktop change on a verified awake single-screen session, with a known personal static original, clean
unassigned playback state and a public managed image. Enabling the preference changes no system picture. Use a
fresh plan proof and explicit consent; status must confirm macOS readback, not merely report a request accepted.
Restore the original explicitly; if source, screen, session or restoration evidence cannot be verified, LiveWall
retains recovery information instead of guessing. This is not a per-Space, multi-monitor, playlist, private or
Lock Screen setter. Ordinary `apply` stays the live desktop selection. The legacy `apply-both` and
`lock-follow-desktop` commands return `NotImplemented` and make no Desktop or Lock change; they remain recognized
only for wire compatibility (the `lock` command still locks private folders).

If a privacy relocation needs recovery, `lwctl persistence status` reports `recovery-required: true`. Item-bearing
queries and changes are refused rather than exposing uncertain public/private state. Close and reopen LiveWall to
reconcile the retained journal and media; `persistence retry` is not a transaction replay and is refused during recovery.

```
pause  resume  toggle-pause  mute  unmute  next  previous  random  lock
status  current  quit  spaces  windows  desktop  rules
library {list,add [--folder ID],remove,rename,move,make-managed ID [--consent],relink ID PATH}
storage {status,plan FOLDER,migrate PLAN_ID [--consent],cancel PLAN_ID}
playlist {list,create,update,delete,assign,unassign}
folder {create,rename,delete,lock,icon ID [symbol:NAME|image:FILE]}
rotate ID [--turns 1|2|3]
item-hotkey ID [COMBO] [--scope desktop]
apply [--item ID] [--target default|space] [--target-id ID]
static-baseline status
static-baseline plan ITEM_ID
static-baseline apply ITEM_ID --proof TOKEN --consent
static-baseline restore --consent
set-geometry ID --mode fill|fit|stretch|center|custom [--x N --y N --zoom N]
set-item ID [--volume N --speed N --muted BOOL --still-time N]
properties ID  set-property ID NAME [VALUE]   (for a file or folder, its full path)
workshop search [TEXT] [--kind any|scene|video|web] [--category "Pixel art"]
               [--sort relevance|trending|popular|newest|updated] [--mature] [--page N]
workshop download ID|LINK [--folder PUBLIC_FOLDER_ID] [--consent] [--no-wait]
workshop files [--folder DIR] [--consent] [--no-wait]  workshop sign-out
settings {get,set JSON}
hotkeys {get,set ACTION [COMBO]}
login-item {get,set BOOL}
menu  tools  tools-install TOOL [--consent]
probe PATH
download URL [--consent] [--no-wait]  download-status ID  download-cancel ID  downloads
optimize ID  optimize-status ID  optimize-cancel ID
```

`lwctl playlist create NAME` and `lwctl playlist update ID` accept repeated `--item UUID`,
`--interval-minutes N`, `--schedule timer|manual|JSON`, `--wait-video-end BOOL`,
`--change-while-paused BOOL`, `--start-first BOOL`, `--auto-rotate BOOL`, and `--hotkey ctrl+opt+1`.
On create `--shuffle` enables shuffle; on update `--shuffle BOOL` changes it. Update accepts `--expected-revision N`,
`--clear-items`, `--clear-hotkey`, and `--clear-transition` for explicit clears. List real IDs with `lwctl library list`
and `lwctl playlist list`. For daily JSON, use `{"kind":"daily","slots":[{"id":"SLOT_UUID","start-minute":0,"item":"ITEM_UUID"}]}`
with unique slot UUIDs and increasing start minutes (0–1439). For weekly JSON, use `{"kind":"weekly","days":["ITEM_UUID",null,null,null,null,null,null]}`
with exactly seven entries starting on Monday; scheduled wallpaper IDs must be members of the list.
`workshop search --mature` requires the enabled `workshop_show_mature_results` browsing preference.

`apply`, `next`, `previous`, `random`, and playlist create/update take a transition:

```
-t, --transition KIND   none simple fade left right top bottom wipe wave grow center any outer random
--duration SECONDS      default 1.0
--bezier A,B,C,D        default 0.54,0,0.34,0.99
--angle DEG             wipe/wave direction
--pos X,Y | ALIAS       circle origin: fractions, pixels or center/top-right/...
--invert-y              flip the y axis of --pos
--wave PERIOD,AMPLITUDE default 20,20
```

```bash
lwctl next -t wipe --angle 90 --duration 0.8
lwctl settings set '{"transition":{"kind":"grow","pos":"bottom-left"}}'
```

## Library storage and external references

**Important: compatibility with older releases.** Before disabling Copy Added Files or moving storage, keep a
verified backup of the current library manifest and media. Do not open an upgraded library containing external
references or a relocated media root with an older LiveWall release (including 2.3.0). Older releases ignore
the new ownership information and may rotate, optimize or move the referenced original itself. The in-app updater
does not downgrade. If you need an older release, use this version to make managed copies and restore a verified
older-compatible library manifest and media from backup before opening that release. Do not edit the manifest
or storage marker to force compatibility, and do not assume the previous media directory alone is a manifest backup.

A library may also contain saved monitor-specific placement records (`placement.display_targets`). When display
and Space topology, the source and persistence can be verified, the Library wallpaper menu offers checked saved
assignments for individual displays and desktops for eligible public images and GIFs. These are LiveWall's logical
live-wallpaper assignments, not native macOS system wallpaper or independent Lock Screen setters. A saved
assignment is not proof that its live overlay is attached; check each display's live overlay status in Display
Inventory. Unverified destinations and unsupported materials are refused. Physical multi-display operation has
not yet been validated. Older versions can silently discard the records on save. Keep a verified compatible
manifest and media backup before opening an older release; use a compatible version to edit them. Resetting
primary desktops does not erase every monitor's saved placement.

**Change storage location.** In **Settings → General → Library → Location → Change…**, choose an existing folder
outside LiveWall's storage. LiveWall reviews the exact new child directory, managed media size, and free space
before asking for confirmation. Unlock private folders first and wait for imports, downloads, conversion and
previews to finish. A fresh owner-marked `LiveWall Library-…` directory is created only after confirmation; the
selected parent is not replaced or taken over. LiveWall copies and verifies the managed files into separate public
and hidden private directories. It refuses incompatible permissions, inherited access ACLs, unsafe aliases, and
missing space rather than sharing private bytes or overwriting another file. External references, settings,
account/tools data, and caches are not moved.

Follow the progress in Settings. Cancel before the manifest commits and the old library remains authoritative.
When the move completes, **quit and reopen LiveWall** to use the new location. The old media is **retained as a
backup**, not deleted automatically. If the disk is unavailable afterwards, reconnect it and reopen the app; do not
remove the old backup or edit the storage marker/manifest manually. LiveWall will not silently create an empty
replacement library on another volume. Keep both copies until the new storage has been checked.

**Copy Added Files into Library** (on by default) affects future ordinary file imports only. Turn it off to add
regular local images, GIFs or videos as read-only external references instead of duplicating their media. References
cannot point to LiveWall's own storage, symlink or multiply-linked files, private destinations or unsupported
project types. Turn copying back on for scene/web projects; Workshop and web downloads remain managed copies.
LiveWall owns its thumbnail/still caches, not the referenced original. Saving a local sampled frame is not a
system Lock Screen assignment.

An unavailable/replaced original is skipped, rather than silently following a changed path. Use **Relink…** to
select the original or another supported file of the same kind; the item ID and playlist memberships stay intact.
In-place edits to a file with the same identity are rechecked. To rotate, optimize or move a reference to a private
folder, choose **Make Managed Copy…** first. This makes an independent managed copy while the original stays where
it is, including when you later make the copy private. Removing a reference removes it from the library, not the
original. Private folders are a convenience lock, not disk encryption or an OS-level security boundary. The
standalone `lwctl probe PATH` diagnostic is for a path explicitly supplied by the local macOS user; do not rely on
an application folder lock to prevent that same user from inspecting bytes through filesystem paths or alternate
links. This is separate from LiveWall's redacted library and recovery-state projections.

The command-line equivalents are `lwctl storage plan FOLDER`, `lwctl storage migrate PLAN_ID --consent`,
`lwctl storage status` (including progress and restart-required), and `lwctl storage cancel PLAN_ID`. Plans are
short-lived and invalidated by library changes. After `restart-required`, use `lwctl quit` and reopen the app.
`lwctl settings set '{"copy_added_files":false}'` selects reference imports;
`lwctl library make-managed ITEM_ID --consent` and `lwctl library relink ITEM_ID PATH` perform the explicit actions.

## Data

The fixed control root is `~/Library/Application Support/LiveWall/`, also the default media location:

| Path | Contents |
| --- | --- |
| `library.json` | wallpapers, folders, playlists, placements, managed media location |
| `settings.json` | settings and hotkeys |
| `swap-state.json` | your original desktop pictures, while LiveWall replaces them |
| `Thumbs/`, `Stills/` | app-owned thumbnails and still frames |
| `private/` | hidden owner-only private caches and temporary staging |
| `Wallpapers/`, `private/Wallpapers/` | default managed media (a web wallpaper is a folder) |
| `Icons/` | folder icons made from your images |
| `Wallpaper Engine/` | shaders and textures scenes share, from your copy of Wallpaper Engine |
| `Tools/` | DepotDownloader, and your own ffmpeg, yt-dlp or deno, used before Homebrew's |
| `Incoming/` | downloads in progress |
| `private/Incoming/` | temporary ordinary import previews, and media staging at the default location |

When a custom location is committed, only managed media directories (`Wallpapers/`, `private/Wallpapers/`) and
same-volume private media staging use the selected owned media root. The library manifest, fixed control-root
lock, settings, tools, icons and image caches remain at the control root. Older media directories are retained
until you decide what to do with the backup. External originals remain at their own paths.

What web wallpapers remember is kept by WebKit in `~/Library/WebKit/io.github.belhetile.livewall/`, apart for each one,
and goes when you remove the wallpaper.

## Uninstall

Quit LiveWall from the menu bar only after confirming that restoration is safe. If an original desktop picture
or recovery journal remains unresolved, do not quit a legacy release or delete its evidence. After a confirmed
restoration and stopped state, delete
`/Applications/LiveWall.app`. To remove your wallpapers and settings too, delete
`~/Library/Application Support/LiveWall` and `~/Library/WebKit/io.github.belhetile.livewall`.
Custom managed storage and retained backups outside those paths are not removed automatically; review their exact
locations separately if you choose to remove them. Do not delete the selected parent or your external originals.

## License

[PolyForm Strict License 1.0.0](LICENSE) © 2026 BelHetile and MoguchiyDuh.

LiveWall is source-available. PolyForm Strict does not grant permission to modify or redistribute the software or to use it commercially. Separate permission may be obtained from the copyright holders. Earlier MIT and GPL-3.0-or-later grants remain in effect; see [copyright and licensing scope](COPYRIGHT.md). Third-party components retain their own licenses.

LiveWall is not affiliated with Wallpaper Engine or Valve. It contains none of Wallpaper Engine's files.
