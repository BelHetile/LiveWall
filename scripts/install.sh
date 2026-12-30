#!/bin/bash
set -euo pipefail

say() { printf '\033[1;35m==>\033[0m %s\n' "$1"; }
fail() {
    printf '\033[1;31mError:\033[0m %s\n' "$1" >&2
    exit 1
}

# Legacy releases may discard an unresolved original-wallpaper journal on Quit.
# An installer has no authority to settle that debt. Never send Quit or force
# a termination, and treat process-query failure as unknown, not as stopped.
require_stopped() {
    local result
    if pgrep -x LiveWall >/dev/null 2>&1; then
        fail "LiveWall is running. The installer will not quit it. Before replacing an older release (including 2.3.0), preserve your library and original-wallpaper recovery evidence; if restoration is unresolved, stop and seek recovery guidance. See the README."
    else
        result=$?
        [[ "$result" == 1 ]] || fail "Could not verify that LiveWall is stopped; no automatic replacement is safe."
    fi
}

launch_installed() {
    require_stopped
    open "$1"
}

# Shared with build.sh --install; the downloaded installer is still self-contained.
# Stage on the destination volume, validate the staged copy, then move the old bundle aside.
# A concurrent one-line/source installer is refused, and a failed replacement restores the old app.
install_bundle() (
    # Check before requesting privileges, creating a lock or staging anything.
    # This is an observation, not an atomic exclusion of an independent launch.
    require_stopped
    local source="$1" destination="$2" parent="${2%/*}"
    local lock="$parent/.LiveWall.install.lock" work="" locked=0 committed=0 sudo_needed=0
    if [[ ! -w "$parent" ]] || { [[ -e "$destination" ]] && [[ ! -w "$destination" ]]; }; then
        sudo_needed=1
        echo "    (your password is needed to write to $parent)"
    fi
    run() {
        if [[ "$sudo_needed" == 1 ]]; then sudo "$@"; else "$@"; fi
    }
    exists() { run test -e "$1" || run test -L "$1"; }
    cleanup() {
        local result=$? preserve=0
        trap - EXIT INT TERM
        if [[ -n "$work" ]]; then
            if run test -d "$work/Previous.app" && [[ "$committed" == 0 ]]; then
                if exists "$destination"; then
                    preserve=1
                elif ! run mv -h "$work/Previous.app" "$destination"; then
                    preserve=1
                fi
                if [[ "$preserve" == 1 ]]; then
                    echo "Previous app preserved at $work/Previous.app; restore it manually before retrying." >&2
                    result=1
                fi
            fi
            if [[ "$preserve" == 0 ]]; then
                run rm -rf "$work" || {
                    echo "Could not remove installer staging directory $work." >&2
                    result=1
                }
            fi
        fi
        if [[ "$locked" == 1 ]]; then
            run rmdir "$lock" || {
                echo "Could not remove installer lock $lock." >&2
                result=1
            }
        fi
        exit "$result"
    }
    validate() {
        local app="$1" info="$1/Contents/Info.plist"
        run test -d "$app" && ! run test -L "$app" &&
            run plutil -lint -s "$info" &&
            [[ "$(run plutil -extract CFBundleIdentifier raw -o - "$info")" == io.github.belhetile.livewall ]] &&
            [[ "$(run plutil -extract CFBundleExecutable raw -o - "$info")" == LiveWall ]] &&
            run test -x "$app/Contents/MacOS/LiveWall" &&
            run test -x "$app/Contents/MacOS/lwctl" &&
            [[ "$(run lipo -archs "$app/Contents/MacOS/LiveWall")" == arm64 ]] &&
            [[ "$(run lipo -archs "$app/Contents/MacOS/lwctl")" == arm64 ]] &&
            run codesign --verify --deep --strict "$app"
    }
    ordinary_destination() {
        ! exists "$destination" || { run test -d "$destination" && ! run test -L "$destination"; }
    }
    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    run mkdir "$lock" || fail "An installer is already running, or its lock remains at $lock."
    locked=1
    ordinary_destination || fail "Refusing to replace non-bundle path $destination."
    work="$(run mktemp -d "$parent/.LiveWall.install.XXXXXX")" || fail "Could not create staging directory."
    run ditto "$source" "$work/LiveWall.app" || fail "Could not stage LiveWall; the previous app is unchanged."
    validate "$work/LiveWall.app" || fail "The staged bundle failed identity, architecture or signature validation."
    require_stopped
    # Quarantine removal from the verified new copy only (never from the old installation).
    run xattr -dr com.apple.quarantine "$work/LiveWall.app" 2>/dev/null || true
    require_stopped
    ordinary_destination || fail "The installation path changed while preparing the update."
    if exists "$destination"; then
        run mv -h "$destination" "$work/Previous.app" || fail "Could not move the previous app aside."
    fi
    # A new process could have appeared while moving the previous bundle.
    # Failure leaves committed=0, so cleanup restores the previous bundle.
    require_stopped
    # Do not let mv place a new app inside an unexpectedly recreated destination.
    ! exists "$destination" || fail "The installation path was changed by another process."
    local staged_identity
    staged_identity="$(run stat -f '%d:%i' "$work/LiveWall.app")" || fail "Cannot identify staged bundle."
    require_stopped
    run mv -h "$work/LiveWall.app" "$destination" || fail "Could not replace the app; restoring the previous copy."
    [[ "$(run stat -f '%d:%i' "$destination")" == "$staged_identity" ]] ||
        fail "The destination changed during replacement; retaining any previous copy."
    committed=1
)

main() (
    local REPO="BelHetile/LiveWall"
    local APP="/Applications/LiveWall.app"
    local ASSET="LiveWall-macOS.zip"
    [[ "$(uname -s)" == "Darwin" ]] || fail "LiveWall runs on macOS only."
    [[ "$(uname -m)" == "arm64" ]] || fail "LiveWall needs a Mac with Apple Silicon."
    major="$(sw_vers -productVersion | cut -d. -f1)"
    ((major >= 15)) || fail "LiveWall needs macOS 15 Sequoia or newer (you have $(sw_vers -productVersion))."

    require_stopped
    say "Looking up the latest LiveWall release…"
    release="$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest")" || true
    asset_url() {
        printf '%s\n' "$release" |
            grep -o "\"browser_download_url\": *\"[^\"]*/$1\"" |
            head -1 | sed -E 's/.*"(https[^"]+)"/\1/' || true
    }
    url="$(asset_url "$ASSET")"
    sums_url="$(asset_url SHA256SUMS.txt)"
    [[ -n "$url" ]] || fail "Could not find a release to download. See https://github.com/$REPO/releases"
    [[ -n "$sums_url" ]] || fail "The release has no SHA256SUMS.txt."

    tmp="$(mktemp -d)"
    trap 'rm -rf "$tmp"' EXIT

    say "Downloading ${ASSET}…"
    curl -fL --progress-bar "$url" -o "$tmp/$ASSET"

    say "Verifying the download…"
    curl -fsSL "$sums_url" -o "$tmp/SHA256SUMS.txt" || fail "Could not download SHA256SUMS.txt."
    grep -F " $ASSET" "$tmp/SHA256SUMS.txt" >"$tmp/$ASSET.sha256" || fail "SHA256SUMS.txt has no entry for $ASSET."
    (cd "$tmp" && shasum -a 256 -c "$ASSET.sha256" >/dev/null) || fail "The download failed its integrity check."

    ditto -x -k "$tmp/$ASSET" "$tmp"
    [[ -d "$tmp/LiveWall.app" ]] || fail "The download does not contain LiveWall.app."

    say "Installing to /Applications…"
    install_bundle "$tmp/LiveWall.app" "$APP"

    say "Launching LiveWall…"
    launch_installed "$APP"
    say "Done! LiveWall is in your Applications folder, the Dock and the menu bar."
    say "Command line: $APP/Contents/MacOS/lwctl --help"
)

# `curl | bash` has no BASH_SOURCE; sourcing from build.sh only defines helpers.
if [[ -z "${BASH_SOURCE[0]:-}" || "${BASH_SOURCE[0]}" == "$0" ]]; then
    main "$@"
fi
