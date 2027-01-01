<p align="center"><img src="resources/AppIcon.iconset/icon_256x256.png" width="128" alt="LiveWall icon"></p>

<h1 align="center">LiveWall</h1>

<p align="center">
  Videos, GIFs, images and Wallpaper Engine wallpapers on your macOS desktop, below the desktop icons, on every Space.
  A native app written in Rust, with hardware video decoding.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-15%2B-blue" alt="macOS 15+">
  <img src="https://img.shields.io/badge/Apple%20Silicon-only-lightgrey" alt="Apple Silicon only">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-green" alt="GPL-3.0-or-later license"></a>
</p>

<p align="center"><b>English</b> · <a href="README.ru.md">Русский</a></p>

## Requirements

- macOS 15 Sequoia or newer.
- A Mac with Apple Silicon (M1 or newer).
- Optional: [Homebrew](https://brew.sh). LiveWall uses it to install `ffmpeg` (for WebM, MKV, VP8 and AV1 on Macs
  without AV1 decoding) and `yt-dlp` + `deno` (for links). It asks before installing anything. MP4, MOV, GIF and
  images need nothing extra.
- Optional: a Steam account that owns [Wallpaper Engine](https://store.steampowered.com/app/431960), to download from
  its Workshop.

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/BelHetile/LiveWall/main/scripts/install.sh | bash
```

The script downloads the latest release, checks it against the release's `SHA256SUMS.txt`, installs it to
`/Applications` and launches it. Run it again to update.

Or from the DMG:

1. Download `LiveWall.dmg` from the [latest release](https://github.com/BelHetile/LiveWall/releases/latest).
2. Open it and drag **LiveWall** to **Applications**.
3. LiveWall is not notarized, so macOS blocks the first launch. Open **System Settings → Privacy & Security**,
   scroll down and click **Open Anyway**. Alternatively run
   `xattr -dr com.apple.quarantine /Applications/LiveWall.app` once.

## Build from source

Needs the Command Line Tools (`xcode-select --install`) and stable Rust from
[rustup](https://rustup.rs).

```bash
git clone https://github.com/BelHetile/LiveWall.git
cd LiveWall
make install
```

`make` alone builds `build/LiveWall.app` without installing it; `make help` lists the rest. See
[CONTRIBUTING](.github/CONTRIBUTING.md) for tests.

## Features

- **Wallpapers:** videos (mp4, mov, m4v, webm, mkv), animated GIFs and images (png, jpg, heic, webp, tiff, bmp),
  below the desktop icons on every Space, including full-screen app Spaces. One wallpaper for all desktops, or a
  different one per desktop (keys 1–9 in the library, ` for all).
- **Wallpaper Engine:** scene, web and video wallpapers, with their own settings in the inspector. Scenes and web pages
  react to the mouse and to the sound your Mac plays. macOS asks for permission to record system audio the first time
  such a wallpaper runs; **Settings → Playback → React to Sound** turns it off. The frame rate limit is there too.
- **Workshop:** **File → Browse Workshop…** (⌘B) opens a window to search, filter and sort the Workshop, subscribe to,
  favorite and rate wallpapers, and download them with your Steam account. Sign in with a QR code or your password;
  only the sign-in token is saved, in an encrypted file. The first scene also downloads the shaders and textures
  scenes share. If you have a copy of Wallpaper Engine, choose its folder in **Settings → Playback** instead.
- **Library:** add files and folders with a button or by drag & drop (files are copied into the library), or
  paste a video link (YouTube first; other sites [yt-dlp](https://github.com/yt-dlp/yt-dlp) supports may work).
  New files land in the folder you are viewing. Folders live in the sidebar: created private right away if you
  like, renamed in place, given an SF Symbol or your own image and a Finder tag color (or any hex color), and filled
  by dragging wallpapers or files onto them. Search, grid and list views, sorting, filters and
  favorites; Delete removes the selected wallpaper after asking.
- **Per-wallpaper settings:** **Fill, Fit, Stretch, Center** or **Custom** (position and zoom), volume, mute and
  playback speed. The inspector preview can play with sound while the desktop copy stays silent.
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
- **Lock screen:** there is one lock screen for all desktops. LiveWall sets it through the macOS desktop picture, as a
  still frame you can pick in the inspector. Your own desktop picture comes back when LiveWall quits, even after a
  crash.
- **Linked wallpaper and lock screen:** while the chain between the two toolbar previews is linked, the lock screen
  follows the **All Desktops** wallpaper, including Next, Previous, Random and playlists. A wallpaper set on a single
  desktop never changes it. **Set as Lock Screen** gives the lock screen its own picture and splits the chain; click
  the chain to link them again.
- **Locked folders:** mark a folder as locked and its wallpapers disappear from the library and the menu bar
  until you unlock with Touch ID (or your Mac password). Locking replaces a private wallpaper on the desktop with
  a safe one; turn off **Settings → Privacy → Take Private Wallpapers off the Desktop** to keep it on the desktop
  and the lock screen while locked (the library and the menu bar still hide it). Folders lock again when the
  screen locks, the display sleeps, after an idle time or with ⌃⌥⌘X. Optionally the folder itself is hidden too.
  This keeps wallpapers away from casual glances; the files are not encrypted.
- **Playlists:** tick wallpapers in the library or drag them into the strip under it, then press Play for all desktops
  or one of them. The wallpaper changes on a timer, by the time of day, by the day of the week or only by hand, in
  order or shuffled, and optionally when a video ends. Each playlist can have its own transition and shortcut, and the
  menu bar can switch between them. Setting a wallpaper by hand stops the playlist on that desktop.
- **Hotkeys, menu bar and Dock:** global hotkeys, a menu bar item, launch at login. The Dock icon shows only
  while the library or Settings window is open.
- **Appearance:** light, dark or system.
- **Languages:** English and Russian, following the macOS language. To pick one for LiveWall only, use
  **System Settings → General → Language & Region → Applications** and reopen LiveWall.
- **Command line:** `lwctl` controls the running app (see below).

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

Any wallpaper can have its own shortcut: select it and record one under **Shortcut** in the inspector, then pick
whether it switches the desktop, the lock screen or both. Press it to show that wallpaper on the current desktop,
press it again to go back to what was there before, or to the All Desktops wallpaper. ✕ next to the shortcut
clears it.

## Command line

`lwctl` is inside the app. Link it somewhere on your `PATH` if you like:

```bash
ln -s /Applications/LiveWall.app/Contents/MacOS/lwctl /usr/local/bin/lwctl
```

`lwctl [--json] <command>` talks to the running LiveWall. Exit codes: 0 ok, 1 error, 2 LiveWall not running,
64 usage error.

```
pause  resume  toggle-pause  mute  unmute  next  previous  random  lock
status  current  quit  spaces  windows  desktop  rules
library {list,add [--folder ID],remove,rename,move}
folder {create,rename,delete,lock,style ID [--icon symbol:NAME|image:FILE|none] [--color TAG|#RRGGBB|none]}
icon {import PATH,list,remove image:FILE}
lock-screen {set ID [--time S],clear}
apply [--item ID] [--target default|space] [--target-id ID]
set-geometry ID --mode fill|fit|stretch|center|custom [--x N --y N --zoom N]
set-item ID [--volume N --speed N --muted BOOL --still-time N]
settings {get,set JSON}
hotkeys {get,set ACTION [COMBO]}
item-hotkey ID [COMBO] [--scope desktop|lock|both]
playlist {list,create NAME [ITEM…],rename ID NAME,delete ID}
playlist {add ID ITEM… [--at N],remove ID ENTRY…,move ID ENTRY… --to N}
playlist {set ID JSON,slot ID ENTRY [--ends HH:MM],hotkey ID [COMBO]}
playlist {play ID,stop} [--target default|space] [--target-id ID]
login-item {get,set BOOL}
menu  tools  tools-install TOOL [--consent]
probe PATH
download URL [--consent] [--no-wait]  download-status ID  download-cancel ID  downloads
optimize ID  optimize-status ID  optimize-cancel ID
properties ID  set-property ID NAME [VALUE]
workshop search [TEXT…] [--view all|subscribed|favorites|following|friends] [--type scene|video|web|preset]
                [--genre G] [--resolution R] [--feature F] [--rating everyone|questionable|mature]
                [--sort popular|top-rated|recent|updated|subscribed] [--span today|week|month|year|all] [--page N]
workshop {download ID|LINK [--no-wait],sign-out}
```

`apply`, `next`, `previous`, `random` and `playlist play` take a transition:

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
lwctl playlist set ID '{"change":"timer","minutes":15,"shuffle":true}'
lwctl workshop search night lake --type scene --sort top-rated --span all
```

## Data

Everything lives in `~/Library/Application Support/LiveWall/`:

| Path | Contents |
| --- | --- |
| `library.json` | wallpapers, folders, playlists, what is shown where |
| `settings.json` | settings and hotkeys |
| `swap-state.json` | your original desktop pictures, while LiveWall replaces them |
| `Wallpapers/`, `Thumbs/`, `Stills/` | media, thumbnails, still frames |
| `private/` | the same for locked folders (hidden, owner-only) |
| `Incoming/` | downloads in progress |
| `steam-login` | the encrypted Steam sign-in, works only on this Mac |
| `Wallpaper Engine/` | Workshop downloads and the files scenes share |
| `WorkshopPreviews/` | cached Workshop pictures |

## Uninstall

Quit LiveWall from the menu bar (this puts your desktop picture back), then delete
`/Applications/LiveWall.app`. To remove your wallpapers and settings too, delete
`~/Library/Application Support/LiveWall`.

macOS keeps its own copy of every picture an app sets as the desktop, so the still frames LiveWall puts on the
desktop also show up in **System Settings → Wallpaper → Your Photos**. Remove them there.

## License

[GPL-3.0-or-later](LICENSE) © 2026 BelHetile and MoguchiyDuh
