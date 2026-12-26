# Contributing to LiveWall

Bug reports, ideas and pull requests are welcome.

## Reporting a bug

Open an [issue](https://github.com/BelHetile/LiveWall/issues/new/choose) and include:

- your macOS version and Mac model,
- the LiveWall version (LiveWall → About LiveWall),
- what you did, what you expected and what happened,
- for a specific wallpaper: its format (mp4/mov/webm/gif/…) and, if possible, a link to it,
- optionally the log: `log show --last 10m --predicate 'subsystem == "io.github.belhetile.livewall"'`.

## Building

You need an Apple Silicon Mac with macOS 15 or newer, the Command Line Tools (`xcode-select --install`) and
stable Rust from [rustup](https://rustup.rs).

```bash
make           # build/LiveWall.app
make install   # also copy to /Applications and launch
make help      # everything else
```

The workspace has three crates:

- `crates/app` — the app (`LiveWall`): wallpaper engine, library window, menu bar item, IPC server.
- `crates/ctl` — `lwctl`, the command-line client.
- `crates/proto` — the IPC types shared by both.

## Tests

```bash
make test   # unit tests
make e2e    # end-to-end suites; the first run generates test media (needs ffmpeg)
LW_E2E=1 cargo test -p livewall --test e2e_ipc   # one suite
```

The end-to-end suites need a logged-in desktop session, run the app with a temporary data directory and change
the real desktop picture (restored when they finish). Before running them:

- `e2e_media` expects `ffmpeg`, `yt-dlp` and `deno` from Homebrew (`brew install ffmpeg yt-dlp deno`);
- `e2e_hotkeys` needs the default shortcuts free, so quit your own LiveWall first.

To run a development build without touching your own library:

```bash
make dev                          # rebuilds and relaunches on every change
make ctl ARGS='library list'      # lwctl against the dev app
```

## Pull requests

- Keep changes focused: one feature or fix per pull request.
- `make check` must pass; GitHub Actions runs it on every pull request.
- Rust 2024 edition, `objc2` bindings for Apple frameworks; no Swift or Objective-C sources.
- Interface text shown by the menu bar item and in messages goes through `resources/*.lproj`; add the Russian
  translation to `resources/ru.lproj/Localizable.strings`, and plural forms to `Localizable.stringsdict`.
- Mention user-visible changes in `CHANGELOG.md` under an *Unreleased* heading.

## Releasing (maintainers)

1. Bump `version` in `Cargo.toml` and move the *Unreleased* notes in `CHANGELOG.md` under a new heading, e.g.
   `## [2.1.0] - 2026-11-01`.
2. Tag and push (`git tag v2.1.0 && git push origin v2.1.0`), or run **Actions → Release → Run workflow** with
   the version.
3. GitHub Actions builds the app and publishes `LiveWall-macOS.zip`, `LiveWall.dmg` and `SHA256SUMS.txt`. The
   one-line installer always picks up the newest release.
