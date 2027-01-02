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
- Optional: [Homebrew](https://brew.sh), for videos from links. LiveWall installs `yt-dlp`, `ffmpeg` and `deno` with
  it, and asks first. WebM, MKV, VP8, and AV1 on Macs that cannot play it, need `ffmpeg` too: `brew install ffmpeg`.
  MP4, MOV, GIF and images need nothing extra.
- Optional: a Steam account that owns [Wallpaper Engine](https://store.steampowered.com/app/431960), to download
  from its Workshop and to show scenes.

## Install

```bash
curl -q --proto '=https' --proto-redir '=https' -fsSL https://raw.githubusercontent.com/BelHetile/LiveWall/main/scripts/install.sh | bash
```

Paste this into Terminal. The command installs the latest release or upgrades the copy you have. It checks the
download, asks a running LiveWall to quit, puts the new version in place and opens it. Your library and settings stay
where they are. The old copy goes to the Trash once the new one has started; if the new one does not start, the old
copy comes back. Run the command as your own user, without `sudo`. If you cannot write to `/Applications`, LiveWall
goes to `~/Applications`.

If the installation was interrupted, run the command again. If it cannot sort out what is left, it names a folder:
keep that folder, your previous copy may be in it.

For a first installation there is also a DMG:

1. Download `LiveWall.dmg` from the [latest release](https://github.com/BelHetile/LiveWall/releases/latest).
2. Open it and drag **LiveWall** to **Applications**.
3. Open LiveWall. It is not notarized, so macOS can block the first launch: allow it in **System Settings →
   Privacy & Security**.

### Updates

**From 2.3.0 or older:** run the command above while LiveWall is open, do not quit it first. These versions cannot
update themselves, and when they quit they forget your own desktop pictures, even if one of them is not back yet. The
command remembers them.

**From 2.4.0 on** LiveWall updates itself: **Check for Updates…** in the LiveWall menu, or **Settings → General**. It
can also look for updates on its own; this is off until you turn it on. LiveWall always asks before it installs
anything. A build of your own has no updates.

## Build from source

Needs the Command Line Tools (`xcode-select --install`) and [rustup](https://rustup.rs);
`rust-toolchain.toml` pins the Rust version.

```bash
git clone https://github.com/BelHetile/LiveWall.git
cd LiveWall
./scripts/build.sh --install
```

`--install` replaces the copy you have in the same way as the command above.
`./scripts/build.sh` alone builds `build/LiveWall.app` without installing it. See
[CONTRIBUTING](.github/CONTRIBUTING.md) for tests.

## Features

- **Wallpapers:** videos (mp4, mov, m4v, webm, mkv), animated GIFs and images (png, jpg, heic, webp, tiff, bmp),
  below the desktop icons. One wallpaper for all desktops or a different one for each: in the library press 1–9 for a
  desktop, ` for all of them.
- **Several displays:** videos, scenes and web wallpapers play on the primary display. Every other display, and every
  desktop on it, can have an image or a GIF of its own: right-click a wallpaper and choose the display.
- **Wallpaper Engine:** search the Workshop in the app, download scenes, videos and web wallpapers, and play them
  natively, without Windows or a virtual machine ([details](#wallpaper-engine)).
- **Library:** add files and folders with the **+** button, by dropping them on the library or the Dock icon, or with
  ⌘V. A link to a video works too: YouTube first, other sites [yt-dlp](https://github.com/yt-dlp/yt-dlp) supports may
  work. LiveWall keeps copies of your files, or only links to them if you prefer ([details](#your-files)). There are
  folders with icons, search, a grid and a list; Delete removes the wallpaper under the pointer.
- **Every wallpaper its own way:** **Fill, Fit, Stretch, Center** or **Custom** (position and zoom), volume and speed.
  The preview in the inspector can play with sound while the desktop stays silent. A video or an image lying on its
  side can be turned by 90°, without converting it.
- **Playlists:** wallpapers that change by themselves, by a timer, the time of day or the day of the week
  ([details](#playlists)).
- **Lock Screen and Mission Control** show a still of the wallpaper, and the Lock Screen can have one of its own
  ([details](#lock-screen)).
- **Transitions:** fade, wipe, wave, grow, sweeps from every side and more, drawn by the GPU.
- **Optimize:** converts videos to HEVC at the size of your screen with a frame-rate limit, so that they need less
  power (HDR and 10-bit are kept). New videos are converted on their own when they need it to play smoothly; you can
  turn that off in **Settings → General**.
- **Smart pause:** the wallpaper pauses when an app is full screen, windows cover the desktop, the Mac is in Low Power
  Mode or gets hot, another app is in front (optional), or an app from your own rules runs. It stops while the display
  sleeps, the screen is locked or the screen saver runs. The menu bar and the library show whether the wallpaper plays
  and why not. A video that stays paused is replaced by its last frame and frees its memory. On battery the wallpaper
  keeps playing.
- **Private folders:** their wallpapers disappear from the library and the menu bar until you unlock them with Touch ID
  or your password. They lock again when the screen locks, the display sleeps, another display connects, or with ⌃⌥⌘X,
  and if you like after some time without input. They can be hidden entirely while locked. A private wallpaper that is
  on the desktop stays there, unless **Settings → Privacy → Take Private Wallpapers off the Desktop** is on. This is
  against casual glances: the files are not encrypted.
- **Menu bar and Dock:** a menu bar item, and LiveWall can open at login. The Dock icon shows only while a window of
  LiveWall is open; turn off **Settings → General → Show in Dock** to keep LiveWall in the menu bar only.
- **Appearance:** light, dark or system, six color themes and your own accent color. Save your own styles, and import
  or export them as `.livewall-style` files. **Settings → Appearance → Live Wallpaper Tint** colors the wallpaper
  itself with the accent of macOS or your theme. Your files and the still on the Lock Screen keep their colors.
- **Languages:** English and Russian; a new language in Settings applies at once.
- **Command line:** `lwctl` controls the running app ([details](#command-line)).

## Playlists

Create one with **New Playlist…** in the sidebar or the **File** menu. Drag wallpapers onto it, or use **Add to
Playlist** in their menu; files you drop on an open playlist go into the library and the playlist. A playlist changes
its wallpaper

- with a **Timer**, every 1 to 1440 minutes, in order or shuffled, and if you like only once a video has ended,
- by the **Time of Day**: the day is divided into parts, each with a wallpaper of its own,
- by the **Days of Week**: on a day without a wallpaper the current one stays,
- or only when you press Next: **Manual**.

Assign a playlist to all desktops or to single ones, also with a shortcut. It can have a transition of its own.
Deleting a playlist never deletes its wallpapers. While private folders are locked, a playlist with a private wallpaper
is hidden and does not change.

Desktops without a playlist can change their wallpaper through the whole library: **Settings → Playback → Rotation**.

## Lock Screen

macOS shows the picture of the desktop on the Lock Screen and in Mission Control. So LiveWall sets a still of the
wallpaper as this picture while it runs, on the primary display. Your own pictures come back when you quit LiveWall;
after a crash the next start brings them back. A picture you choose yourself in the meantime stays.

To give the Lock Screen a wallpaper of its own, choose **Set as Lock Screen** in the menu of a wallpaper, or open the
**Lock Screen** tab of the inspector. There you choose the moment of a video, the frame of a GIF, the time of a scene
or another image. **Settings → Privacy → Lock Screen → Follow Desktop** brings the picture of the desktop back.

macOS has moving wallpapers too, and since macOS 26 its standard one can be such a wallpaper. macOS does not tell apps
which of them is set, so LiveWall could not bring it back. It leaves such a wallpaper on the Lock Screen until you
agree to replace it: **Replace macOS Wallpaper** in the **Lock Screen** tab.

## Wallpaper Engine

Open **File → Browse Wallpaper Engine Workshop…** (⌘B), type a few words or paste a Workshop link, and press
**Download**. The first time LiveWall

1. asks to fetch [DepotDownloader](https://github.com/SteamRE/DepotDownloader), a free open-source tool (32 MB,
   checked against a fixed checksum),
2. shows a QR code: scan it with the Steam app on your phone (the shield, *Steam Guard*). LiveWall never sees your
   password; the tool keeps the sign-in on your Mac until you use **Settings → Playback → Sign Out**,
3. downloads the shaders and textures scenes share from your own copy of Wallpaper Engine (about 70 MB). If you have
   that copy at hand, choose its `wallpaper_engine` folder instead.

Results can be narrowed by type, category and age rating and sorted by match, weekly trend, subscribers or date. The
preview shows what Steam tells about a wallpaper: author, dates, tags and description. Choose the folder for a download
beforehand; private folders are not offered. A download is a copy in your library: it does not subscribe your Steam
account, and unsubscribing on Steam does not delete it. To subscribe, open the page of the item on Steam from its
preview.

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

**Frame rate.** Scenes and web wallpapers run at 30 frames per second; **Settings → Playback** has 15 to 120.
**Adaptive Frame Rate** uses 30 on battery and 60 on AC power, also as a limit for GIFs. Videos always keep their own
frame rate.

**Sound.** The first wallpaper that moves to sound makes macOS ask whether LiveWall may record system audio. LiveWall
measures how loud the sound is and keeps nothing. Turn it off with **Settings → Playback → React to Sound**.

**Mouse.** Widgets take clicks without a permission. If the windows move aside when you click a wallpaper, that is
macOS: set **System Settings → Desktop & Dock → Click wallpaper to reveal desktop** to *Only in Stage Manager*.

A web wallpaper can use the internet like any page. It sees only its own folder on your Mac: files you choose in its
settings are copied there.

## Shortcuts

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

Shortcuts need no permissions. Combinations macOS already uses are refused, and LiveWall says what uses them.

Any wallpaper can have a shortcut of its own (**Shortcut** in the inspector): the first press shows the wallpaper, the
next one brings back what was there before. It can change the desktop, the Lock Screen or both. Playlists can have a
shortcut too.

## Your files

LiveWall keeps copies of the files you add, in the folder described [below](#data). Your originals are never changed.

**Linking instead of copying.** Turn off **Settings → General → Copy Added Files into Library**, and new images, GIFs
and videos stay where they are; LiveWall only links to them. If such a file has moved or changed, use **Relink…** in
the inspector and choose it again. Rotating, optimizing and private folders need a copy: **Copy into LiveWall…** makes
one, and the original stays where it is. Scenes and web wallpapers are always copied, and downloads are always kept by
LiveWall. Removing a linked wallpaper removes it from the library only.

**Another folder or disk.** **Settings → General → Library → Location → Change…** moves the library. Choose a folder on
a disk formatted as APFS or Mac OS Extended; exFAT, FAT and network drives are not suitable. LiveWall makes a new folder
in it, shows how much will be copied and how much space there is, and starts after you confirm. Unlock private folders
first. Quit and reopen LiveWall when it is done. The old files stay as a backup until you delete them yourself. If the
disk is missing later, connect it and open LiveWall again.

**Going back to an older version.** LiveWall 2.3.0 and older do not know linked files, a moved library and wallpapers of
single displays. They could change your original files and lose these choices. Copy all linked files into LiveWall and
make a backup of the data folder before you open such a version.

## Command line

`lwctl` is inside the app. Link it somewhere on your `PATH` if you like (the app may also be in `~/Applications`):

```bash
ln -s /Applications/LiveWall.app/Contents/MacOS/lwctl /usr/local/bin/lwctl
```

`lwctl [--json] <command>` talks to the running LiveWall. `lwctl --help` and `lwctl <command> --help` explain every
command and option. Exit codes: 0 ok, 1 error, 2 LiveWall not running, 64 usage error.

```
pause  resume  toggle-pause  mute  unmute  next  previous  random  lock
status  current  quit  spaces  windows  desktop  rules
library {list,add PATH... [--folder ID],remove,rename,move,make-managed ID [--consent],relink ID PATH}
storage {status,plan FOLDER,migrate PLAN_ID [--consent],cancel PLAN_ID}
playlist {list,create,update,delete,assign,unassign}
folder {create,rename,delete,lock,icon ID [symbol:NAME|image:FILE]}
apply [--item ID] [--target default|space] [--target-id ID]
apply-both ID [--target default|space] [--target-id ID] [--everywhere] [--time SECONDS]
lock-follow-desktop
rotate ID [--turns 1|2|3]
item-hotkey ID [COMBO] [--scope desktop|lock|both]
set-geometry ID --mode fill|fit|stretch|center|custom [--x N --y N --zoom N]
set-item ID [--volume N --speed N --muted BOOL --still-time N]
properties ID  set-property ID NAME [VALUE]   (for a file or folder, its full path)
workshop search [TEXT] [--kind any|scene|video|web] [--category "Pixel art"]
               [--sort relevance|trending|popular|newest|updated] [--mature] [--page N]
workshop download ID|LINK [--again] [--folder PUBLIC_FOLDER_ID] [--consent] [--no-wait]
workshop files [--folder DIR] [--consent] [--no-wait]  workshop sign-out
settings {get,set JSON}
hotkeys {get,set ACTION [COMBO]}
login-item {get,set BOOL}
persistence {status,retry}
menu  tools  tools-install TOOL [--consent]
probe PATH
download URL [--consent] [--no-wait]  download-status ID  download-cancel ID  downloads
optimize ID  optimize-status ID  optimize-cancel ID
```

`--mature` needs **Settings → Playback → Show Mature Workshop Results**.

`apply`, `apply-both`, `next`, `previous`, `random` and `playlist create|update` take a transition:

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

**Playlists.** `playlist create NAME` and `playlist update ID` take `--item ID` (again for every wallpaper, in their
order), `--schedule timer|manual|JSON`, `--interval-minutes N`, `--shuffle` (`--shuffle BOOL` for `update`),
`--auto-rotate BOOL`, `--wait-video-end BOOL`, `--change-while-paused BOOL`, `--start-first BOOL` and
`--hotkey ctrl+opt+1`. `update` also has `--name NAME`, `--clear-items`, `--clear-hotkey`, `--clear-transition`, and
`--expected-revision N`, which changes nothing if the playlist was changed in the meantime. The IDs are in
`library list` and `playlist list`. Schedules as JSON:

- a day: `{"kind":"daily","slots":[{"id":"SLOT_UUID","start-minute":0,"item":"ITEM_UUID"}]}`, with a different UUID for
  every part and rising start minutes from 0 to 1439,
- a week: `{"kind":"weekly","days":["ITEM_UUID",null,null,null,null,null,null]}`, seven entries from Monday on.

**Limits.** One request can name 2,048 files to add, or 10,000 wallpapers to move or remove. A command waits a minute
for its answer; what LiveWall has accepted by then goes on. `BUSY` means that LiveWall cannot do it right now and has
changed nothing: try again later, and if a wallpaper cannot be moved into or out of a private folder, show another one
on the desktop first.

**When saving fails**, `lwctl persistence status` says so and `persistence retry` tries again. With
`recovery-required: true` LiveWall was interrupted while it moved private files: it changes nothing until you quit and
reopen it, then it finishes the move.

## Data

Everything is in `~/Library/Application Support/LiveWall/`:

| Path | Contents |
| --- | --- |
| `library.json` | wallpapers, folders, playlists, and what is shown where |
| `settings.json` | settings and shortcuts |
| `swap-state.json` | your own desktop pictures, while LiveWall replaces them |
| `Wallpapers/`, `private/Wallpapers/` | the copies of your files (a web wallpaper is a folder) |
| `Thumbs/`, `Stills/` | thumbnails and still frames |
| `private/` | the same for private folders, readable only for you |
| `Icons/` | folder icons made from your images |
| `Wallpaper Engine/` | shaders and textures scenes share, from your copy of Wallpaper Engine |
| `Tools/` | DepotDownloader, and your own ffmpeg, yt-dlp or deno, used before Homebrew's |
| `Incoming/`, `private/Incoming/` | downloads and imports in progress |

After you have moved the library, `Wallpapers/` and `private/Wallpapers/` are in the new folder and everything else
stays here.

What web wallpapers remember is kept by WebKit in `~/Library/WebKit/io.github.belhetile.livewall/`, apart for each one,
and goes when you remove the wallpaper.

## Uninstall

Quit LiveWall from the menu bar: your own desktop pictures come back. Then move `LiveWall.app` from `/Applications` (or
`~/Applications`) to the Trash. To remove your wallpapers and settings too, delete
`~/Library/Application Support/LiveWall` and `~/Library/WebKit/io.github.belhetile.livewall`, and the folder named
`LiveWall Library-…` if you have moved the library.

## License

[PolyForm Strict License 1.0.0](LICENSE) © 2026 BelHetile and MoguchiyDuh.

LiveWall is source-available. PolyForm Strict does not grant permission to modify or redistribute the software or to use it commercially. Separate permission may be obtained from the copyright holders. Earlier MIT and GPL-3.0-or-later grants remain in effect; see [copyright and licensing scope](COPYRIGHT.md). Third-party components retain their own licenses.

LiveWall is not affiliated with Wallpaper Engine or Valve. It contains none of Wallpaper Engine's files.
