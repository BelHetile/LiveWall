#!/bin/bash
# Pinned official Sparkle binary distribution. No network download is loaded,
# signed or copied into the app until its exact release SHA-256 is verified.
set -euo pipefail

SPARKLE_VERSION=2.11.2
SPARKLE_SHA256=5bf1bedbee125ed4de7fa2499969976ba5bd8e2a5bd0c2e3a6ad8757178ac528
SPARKLE_URL="https://github.com/sparkle-project/Sparkle/releases/download/$SPARKLE_VERSION/Sparkle-$SPARKLE_VERSION.tar.xz"
SPARKLE_FEED_URL=https://github.com/BelHetile/LiveWall/releases/latest/download/appcast.xml
SPARKLE_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
SPARKLE_CACHE="$SPARKLE_ROOT/build/.sparkle-$SPARKLE_VERSION"

sparkle_error() { echo "Sparkle: $*" >&2; return 1; }

sparkle_verify_archive() {
    local archive="$1"
    [[ -f "$archive" && ! -L "$archive" ]] || { sparkle_error "expected a regular $SPARKLE_VERSION archive"; return 1; }
    [[ "$(shasum -a 256 "$archive" | awk '{print $1}')" == "$SPARKLE_SHA256" ]] || {
        sparkle_error "archive SHA-256 mismatch (remove the bad cache or supply the official tar.xz)"; return 1;
    }
}

sparkle_validate_distribution() {
    local dist="$1" framework="$1/Sparkle.framework" executable="$1/Sparkle.framework/Versions/Current/Sparkle"
    [[ -d "$framework" && ! -L "$framework" && -f "$executable" ]] || {
        sparkle_error "the pinned distribution does not contain Sparkle.framework"; return 1;
    }
    [[ -f "$dist/LICENSE" && ! -L "$dist/LICENSE" ]] &&
        cmp -s "$dist/LICENSE" "$SPARKLE_ROOT/LICENSES/Sparkle-$SPARKLE_VERSION.txt" || {
        sparkle_error "upstream license does not match the retained third-party notice"; return 1;
    }
    [[ "$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$framework/Versions/Current/Resources/Info.plist")" == "$SPARKLE_VERSION" ]] || {
        sparkle_error "unexpected embedded framework version"; return 1;
    }
    [[ " $(lipo -archs "$executable") " == *" arm64 "* ]] || { sparkle_error "framework has no Apple Silicon slice"; return 1; }
    codesign --verify --deep --strict "$framework" || { sparkle_error "upstream framework signature is invalid"; return 1; }
    [[ -f "$dist/bin/sign_update" && ! -L "$dist/bin/sign_update" && -x "$dist/bin/sign_update" ]] &&
        codesign --verify --strict "$dist/bin/sign_update" || { sparkle_error "pinned signing tool is invalid"; return 1; }
}

sparkle_cleanup() {
    local dist="$1"
    # Only remove the fresh extraction returned by sparkle_prepare, never a
    # caller-selected path or the archive cache.
    [[ "$(dirname "$dist")" == "$SPARKLE_CACHE" && "$(basename "$dist")" == distribution.* && -d "$dist" && ! -L "$dist" ]] || {
        sparkle_error "refusing to clean an unexpected distribution path"; return 1;
    }
    rm -rf -- "$dist"
}

# The extraction mode is safe only while the same fresh directory is owned
# by this user, private, and at its exact canonical cache path. Use the full
# octal st_mode (directory 040000 + 0700), not just its low permission bits.
sparkle_private_distribution_stamp() {
    local dist="$1" owner metadata
    [[ "$(dirname "$dist")" == "$SPARKLE_CACHE" && "$(basename "$dist")" == distribution.* && -d "$dist" && ! -L "$dist" ]] || return 1
    [[ "$(cd "$dist" && pwd -P)" == "$dist" ]] || return 1
    owner="$(id -u)" || return 1
    metadata="$(stat -f '%u:%Op:%d:%i' "$dist")" || return 1
    [[ "$metadata" =~ ^[0-9]+:40700:[0-9]+:[0-9]+$ && "${metadata%%:*}" == "$owner" ]] || return 1
    printf '%s\n' "$metadata"
}

sparkle_prepare() {
    local archive="${LIVEWALL_SPARKLE_ARCHIVE:-$SPARKLE_CACHE/Sparkle-$SPARKLE_VERSION.tar.xz}" temp dist stamp
    mkdir -p "$SPARKLE_CACHE"
    [[ ! -L "$SPARKLE_CACHE" && "$(cd "$SPARKLE_CACHE" && pwd -P)" == "$SPARKLE_CACHE" ]] || {
        sparkle_error "unexpected archive cache directory"; return 1;
    }
    if [[ -z "${LIVEWALL_SPARKLE_ARCHIVE:-}" && ! -e "$archive" && ! -L "$archive" ]]; then
        temp="$(mktemp "$SPARKLE_CACHE/download.XXXXXX")"
        echo "==> Fetching Sparkle $SPARKLE_VERSION (official pinned release)" >&2
        if ! curl --proto '=https' --proto-redir '=https' --tlsv1.2 --fail --location --silent --show-error \
            --max-filesize 20971520 --connect-timeout 20 --max-time 180 --retry 1 "$SPARKLE_URL" -o "$temp" || ! sparkle_verify_archive "$temp"; then
            rm -f -- "$temp"
            sparkle_error "could not obtain the verified distribution"; return 1
        fi
        # Publish the verified cache atomically without replacing a concurrent
        # build's existing archive. Every build checks the winning bytes again.
        ln "$temp" "$archive" 2>/dev/null || true
        rm -f -- "$temp"
    fi
    sparkle_verify_archive "$archive" || return 1
    dist="$(mktemp -d "$SPARKLE_CACHE/distribution.XXXXXX")" || return 1
    stamp="$(sparkle_private_distribution_stamp "$dist")" || {
        sparkle_error "fresh extraction directory is not verified private"; return 1;
    }
    # Preserve the pinned framework symlinks and executable modes even when
    # the caller uses umask 077. Limit the extraction mask to this subshell;
    # never change the caller's mask or chmod existing files.
    # Reject absolute/traversal member names before extracting, as before.
    if ! tar -tf "$archive" | awk '$0 ~ /^\// || $0 ~ /(^|\/)\.\.(\/|$)/ {bad=1} END{exit bad+0}' ||
        [[ "$(sparkle_private_distribution_stamp "$dist")" != "$stamp" ]] ||
        ! (umask 022; tar -xf "$archive" -C "$dist") ||
        [[ "$(sparkle_private_distribution_stamp "$dist")" != "$stamp" ]] ||
        ! sparkle_validate_distribution "$dist" ||
        [[ "$(sparkle_private_distribution_stamp "$dist")" != "$stamp" ]]; then
        # A changed root is not permission to recursively remove it.
        if [[ "$(sparkle_private_distribution_stamp "$dist")" == "$stamp" ]]; then
            sparkle_cleanup "$dist"
        fi
        sparkle_error "could not validate the extracted pinned distribution"; return 1
    fi
    printf '%s\n' "$dist"
}

sparkle_embed() {
    local app="$1" dist="$2" framework="$1/Contents/Frameworks/Sparkle.framework" binary="$1/Contents/MacOS/LiveWall"
    sparkle_validate_distribution "$dist" || return 1
    [[ -d "$app/Contents" && ! -e "$framework" ]] || { sparkle_error "expected a fresh app bundle"; return 1; }
    mkdir -p "$app/Contents/Frameworks"
    # Copy the exact, upstream signed framework including relative symlinks
    # and nested helpers. Do not edit or thin the framework or re-sign its
    # contents with --deep; the final host is signed separately.
    ditto "$dist/Sparkle.framework" "$framework"
    codesign --verify --deep --strict "$framework"
    cmp -s "$dist/LICENSE" "$app/Contents/Resources/LICENSES/Sparkle-$SPARKLE_VERSION.txt" || {
        sparkle_error "third-party license missing from application"; return 1;
    }
    # The Rust host loads the in-bundle framework explicitly via NSBundle;
    # this standard host runpath also resolves @rpath references to it.
    if ! otool -l "$binary" | grep -F 'path @executable_path/../Frameworks ' >/dev/null; then
        install_name_tool -add_rpath '@executable_path/../Frameworks' "$binary"
    fi
    otool -l "$binary" | grep -F 'path @executable_path/../Frameworks ' >/dev/null || { sparkle_error "missing framework runpath"; return 1; }
}

sparkle_configure() {
    local info="$1" key="${LIVEWALL_SPARKLE_PUBLIC_KEY:-}"
    # Default source builds retain every security setting, but no feed or
    # key is present until the maintainer explicitly opts in with a genuine
    # public EdDSA key. Never accept a private key or runtime URL override.
    if [[ -z "$key" ]]; then
        echo "==> Sparkle packaged; in-app updates disabled (no configured public key)" >&2
        return 0
    fi
    if ! printf '%s' "$key" | python3 -c 'import base64,sys; s=sys.stdin.read(); raw=base64.b64decode(s,validate=True); sys.exit(0 if len(raw)==32 and any(raw) and base64.b64encode(raw).decode()==s else 1)' >/dev/null 2>&1; then
        sparkle_error "public EdDSA key must be canonical base64 for 32 nonzero bytes"; return 1
    fi
    plutil -insert SUFeedURL -string "$SPARKLE_FEED_URL" "$info"
    plutil -insert SUPublicEDKey -string "$key" "$info"
    echo "==> Sparkle configured with the signed release feed and public key" >&2
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    case "${1:-}" in
        prepare) [[ "$#" == 1 ]] || { sparkle_error "usage: $0 prepare"; exit 64; }; sparkle_prepare ;;
        cleanup) [[ "$#" == 2 ]] || { sparkle_error "usage: $0 cleanup DISTRIBUTION"; exit 64; }; sparkle_cleanup "$2" ;;
        *) echo "Usage: $0 prepare | cleanup DISTRIBUTION" >&2; exit 64 ;;
    esac
fi
