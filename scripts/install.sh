#!/bin/bash
set -euo pipefail

say() { printf '\033[1;35m==>\033[0m %s\n' "$1"; }
fail() {
    printf '\033[1;31mError:\033[0m %s\n' "$1" >&2
    exit 1
}

# Fixed Apple tools; do not resolve installer admission tools from PATH.
checked_tool() {
    local name="$1"; shift
    case "$name" in
        pgrep|plutil|lipo|codesign|stat|getconf|mktemp|shasum|ditto|uname|sw_vers|cut) "/usr/bin/$name" "$@" ;;
        curl) /usr/bin/env -i PATH=/usr/bin:/bin LC_ALL=C /usr/bin/curl "$@" ;;
        *) return 64 ;;
    esac
}

# Never send Quit or force termination. Process-query failure is unknown.
require_stopped() {
    local result
    if checked_tool pgrep -x LiveWall >/dev/null 2>&1; then
        fail "LiveWall is running. This fresh-only installer will not quit or replace it. Preserve all library and recovery evidence and seek supervised migration guidance."
    else
        result=$?
        [[ "$result" == 1 ]] || fail "Could not verify that LiveWall is stopped; no automatic installation is safe."
    fi
}

require_clean_installer_environment() {
    local name
    [[ "$UID" != 0 && "$EUID" == "$UID" && -n "${HOME:-}" ]] || fail "Run the installer as your own non-root account, without sudo."
    while IFS= read -r name; do
        case "$name" in
            LIVEWALL_*|LW_*|DYLD_*|LD_*|SUDO_*|DOAS_*) fail "An account, profile or loader override is present; installation refused." ;;
        esac
    done < <(compgen -e)
}

candidate_stamp() {
    local path="$1"
    [[ ! -L "$path" ]] && checked_tool stat -f '%d:%i:%u:%p:%l:%z:%m:%c' "$path"
}

validate_candidate() {
    local app="$1" info="$1/Contents/Info.plist" name binary
    [[ -d "$app" && ! -L "$app" && -d "$app/Contents" && ! -L "$app/Contents" \
        && -d "$app/Contents/MacOS" && ! -L "$app/Contents/MacOS" && -f "$info" && ! -L "$info" ]] || return 1
    checked_tool plutil -lint -s "$info" || return 1
    [[ "$(checked_tool plutil -extract CFBundleIdentifier raw -o - "$info")" == io.github.belhetile.livewall \
        && "$(checked_tool plutil -extract CFBundleExecutable raw -o - "$info")" == LiveWall ]] || return 1
    for name in LiveWall lwctl lwinstall-publish; do
        binary="$app/Contents/MacOS/$name"
        [[ -f "$binary" && ! -L "$binary" && -x "$binary" ]] || return 1
        [[ "$(checked_tool lipo -archs "$binary")" == arm64 ]] || return 1
    done
    checked_tool codesign --verify --deep --strict "$app" &&
        checked_tool codesign --verify --strict "$app/Contents/MacOS/lwinstall-publish"
}

invoke_candidate() {
    # The exact validated original helper only; never sudo or remove quarantine.
    /usr/bin/env -i HOME="$HOME" PATH=/usr/bin:/bin LC_ALL=C "$@" </dev/null
}

# Shared with build.sh --install. No shell move, lock, staging, sudo or launch.
# The separate native helper owns a fresh private stage and one exclusive
# rename. A refusal is retained; no old installer or alternate path is tried.
install_bundle() (
    require_clean_installer_environment
    require_stopped
    local source="$1" destination="$2" prefix app_stamp ctl_stamp publisher_stamp state published
    [[ "$destination" == /Applications/LiveWall.app && "${source##*/}" == LiveWall.app \
        && -d "$source" && ! -L "$source" ]] || fail "Unexpected source or destination."
    [[ $# == 2 || $# == 5 ]] || fail "Unexpected installer arguments."
    prefix="$(cd -P -- "${source%/*}" && pwd -P)" || fail "Cannot verify the source parent."
    source="$prefix/LiveWall.app"
    local download_parent="${3:-}" download_parent_stamp="${4:-}" download_stamp="${5:-}"
    check_original_download() {
        [[ -z "$download_parent" ]] || verify_download_root "$download_parent" "$download_parent_stamp" "$prefix" "$download_stamp"
    }
    check_original_download || fail "Download root changed."
    app_stamp="$(candidate_stamp "$source")" || fail "Cannot identify the source bundle."
    ctl_stamp="$(candidate_stamp "$source/Contents/MacOS/lwctl")" || fail "The release has no verified fresh-install preflight."
    publisher_stamp="$(candidate_stamp "$source/Contents/MacOS/lwinstall-publish")" || fail "The release has no exclusive fresh installer."
    [[ -n "$app_stamp" && -n "$ctl_stamp" && -n "$publisher_stamp" ]] || fail "Unproved source identity."
    validate_candidate "$source" || fail "The original bundle failed identity, architecture or strict signature validation."
    [[ "$(candidate_stamp "$source")" == "$app_stamp" \
        && "$(candidate_stamp "$source/Contents/MacOS/lwctl")" == "$ctl_stamp" \
        && "$(candidate_stamp "$source/Contents/MacOS/lwinstall-publish")" == "$publisher_stamp" ]] || fail "Source identity changed."
    check_original_download || fail "Download root changed."
    # The sentinel preserves the final newline of the fixed positive line.
    state="$(invoke_candidate "$source/Contents/MacOS/lwctl" manual-install-state && printf '\037')" ||
        fail "Fresh-install evidence is present or unknown. Do not quit, delete, move or replace earlier LiveWall data; supervised recovery is required."
    [[ "$state" == $'NO_RECOGNIZED_LOCAL_EVIDENCE\n\037' ]] || fail "Unexpected fresh-install observation; installation refused."
    require_clean_installer_environment
    require_stopped
    validate_candidate "$source" || fail "The original bundle changed before the exclusive installer."
    [[ "$(candidate_stamp "$source")" == "$app_stamp" \
        && "$(candidate_stamp "$source/Contents/MacOS/lwctl")" == "$ctl_stamp" \
        && "$(candidate_stamp "$source/Contents/MacOS/lwinstall-publish")" == "$publisher_stamp" ]] || fail "Source identity changed."
    check_original_download || fail "Download root changed."
    published="$(invoke_candidate "$source/Contents/MacOS/lwinstall-publish" && printf '\037')" ||
        fail "Fresh installation refused or publication uncertain. Preserve any indicated stage; no replacement or bypass was attempted."
    [[ "$published" == $'FRESH_INSTALL_PUBLISHED\n\037' ]] || fail "Unexpected publication result; stop and preserve all evidence."
)

# Only a system-reported canonical per-account temporary directory, not TMPDIR.
# Stat the exact real directory without following a final alias. `%p` is Darwin
# full octal mode; only owner0700 is accepted for the parent and fresh root.
private_dir_stamp() {
    local path="$1" canonical stamp
    [[ "$path" == /* && -d "$path" && ! -L "$path" ]] || return 1
    canonical="$(cd -P -- "$path" && pwd -P)" || return 1
    [[ "$canonical" == "$path" ]] || return 1
    stamp="$(checked_tool stat -f '%d:%i:%u:%p' "$path")" || return 1
    [[ "$stamp" =~ ^[0-9]+:[0-9]+:$UID:40700$ ]] || return 1
    printf '%s\n' "$stamp"
}

private_download_parent() {
    local raw parent
    raw="$(checked_tool getconf DARWIN_USER_TEMP_DIR)" || return 1
    [[ "$raw" == /* && "$raw" != *$'\n'* ]] || return 1
    parent="$(cd -P -- "$raw" && pwd -P)" || return 1
    private_dir_stamp "$parent" >/dev/null || return 1
    printf '%s\n' "$parent"
}

verify_download_root() {
    local parent="$1" parent_stamp="$2" root="$3" root_stamp="$4"
    [[ "${root%/*}" == "$parent" && "${root##*/}" =~ ^livewall-download\.[A-Za-z0-9]{12}$ ]] || return 1
    [[ "$(private_dir_stamp "$parent")" == "$parent_stamp" && "$(private_dir_stamp "$root")" == "$root_stamp" ]]
}

# Only fixed GitHub initial URLs, no inherited curlrc/proxy/custom CA env.
# Asset delivery may redirect (HTTPS only) through GitHub's delivery service.
fetch_release() {
    local output="$1"
    checked_tool curl -q --proto '=https' --proto-redir '=https' --max-redirs 0 \
        --connect-timeout 15 --max-time 120 --max-filesize 1048576 -fsS \
        'https://api.github.com/repos/BelHetile/LiveWall/releases/latest' -o "$output"
}

fetch_asset() {
    local output="$1" tag="$2" asset="$3" limit
    [[ "$tag" =~ ^v(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})$ ]] || return 1
    case "$asset" in
        LiveWall-macOS.zip) limit=536870912 ;;
        SHA256SUMS.txt) limit=65536 ;;
        *) return 1 ;;
    esac
    checked_tool curl -q --proto '=https' --proto-redir '=https' --max-redirs 5 \
        --connect-timeout 15 --max-time 300 --max-filesize "$limit" -fsSL \
        "https://github.com/BelHetile/LiveWall/releases/download/$tag/$asset" -o "$output"
}

bounded_download() {
    local path="$1" limit="$2" size owner
    [[ -f "$path" && ! -L "$path" ]] || return 1
    owner="$(checked_tool stat -f '%u:%l' "$path")" || return 1
    [[ "$owner" == "$UID:1" ]] || return 1
    size="$(checked_tool stat -f '%z' "$path")" || return 1
    [[ "$size" =~ ^[1-9][0-9]{0,8}$ ]] && ((size <= limit))
}

release_field() {
    local file="$1" key="$2" type="$3" raw
    # Preserve exact raw field spelling: suppress plutil's presentation newline,
    # append a delimiter, then remove only that delimiter. Typed system parser.
    raw="$(checked_tool plutil -extract "$key" raw -expect "$type" -n -o - "$file" && printf '\037')" || return 1
    [[ "$raw" == *$'\037' ]] || return 1
    RELEASE_FIELD="${raw%$'\037'}"
    [[ "$RELEASE_FIELD" != *$'\n'* && "$RELEASE_FIELD" != *$'\r'* && "$RELEASE_FIELD" != *$'\037'* ]]
}

# Typed system parser; raw array extraction supplies a bounded count. On an
# unsupported/uncertain parser do not download guessed assets or fall back.
release_tag() {
    local file="$1" tag count index name url expected zip_seen=0 sums_seen=0 RELEASE_FIELD
    release_field "$file" tag_name string || return 1
    tag="$RELEASE_FIELD"
    [[ "$tag" =~ ^v(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})$ ]] || return 1
    release_field "$file" html_url string && [[ "$RELEASE_FIELD" == "https://github.com/BelHetile/LiveWall/releases/tag/$tag" ]] || return 1
    release_field "$file" draft bool && [[ "$RELEASE_FIELD" == false ]] || return 1
    release_field "$file" prerelease bool && [[ "$RELEASE_FIELD" == false ]] || return 1
    release_field "$file" assets array || return 1
    count="$RELEASE_FIELD"
    [[ "$count" =~ ^[1-9][0-9]?$ ]] && ((count <= 64)) || return 1
    for ((index=0; index<count; index++)); do
        release_field "$file" "assets.$index.name" string || return 1
        name="$RELEASE_FIELD"
        case "$name" in
            LiveWall-macOS.zip) ((zip_seen += 1)) ;;
            SHA256SUMS.txt) ((sums_seen += 1)) ;;
            *) continue ;;
        esac
        release_field "$file" "assets.$index.browser_download_url" string || return 1
        url="$RELEASE_FIELD"
        expected="https://github.com/BelHetile/LiveWall/releases/download/$tag/$name"
        [[ "$url" == "$expected" ]] || return 1
    done
    [[ "$zip_seen" == 1 && "$sums_seen" == 1 ]] || return 1
    # Return only the validated tag; never execute a URL returned by the parser.
    printf '%s\n' "$tag"
}
zip_checksum() {
    local file="$1" line name expected="" dmg_seen=0 regex='^([0-9a-f]{64})  (LiveWall-macOS\.zip|LiveWall\.dmg)$'
    while IFS= read -r line || [[ -n "$line" ]]; do
        [[ "$line" =~ $regex ]] || return 1
        name="${BASH_REMATCH[2]}"
        if [[ "$name" == LiveWall-macOS.zip ]]; then
            [[ -z "$expected" ]] || return 1
            expected="${BASH_REMATCH[1]}"
        else
            ((dmg_seen += 1))
        fi
    done < "$file"
    [[ -n "$expected" && "$dmg_seen" == 1 ]] || return 1
    printf '%s\n' "$expected"
}

verify_zip_checksum() {
    local zip="$1" expected="$2" actual
    bounded_download "$zip" 536870912 || return 1
    actual="$(checked_tool shasum -a 256 "$zip")" || return 1
    [[ "${actual%% *}" == "$expected" ]]
}

extract_private_zip() {
    local parent="$1" parent_stamp="$2" tmp="$3" tmp_stamp="$4" expected="$5"
    verify_download_root "$parent" "$parent_stamp" "$tmp" "$tmp_stamp" || return 1
    verify_zip_checksum "$tmp/LiveWall-macOS.zip" "$expected" || return 1
    [[ ! -e "$tmp/LiveWall.app" && ! -L "$tmp/LiveWall.app" ]] || return 1
    # Scoped only to extraction in the verified owner0700 private directory;
    # retain archive executable/symlink modes, with no global umask or strip.
    (umask 022; checked_tool ditto -x -k "$tmp/LiveWall-macOS.zip" "$tmp") || return 1
    verify_download_root "$parent" "$parent_stamp" "$tmp" "$tmp_stamp" || return 1
    verify_zip_checksum "$tmp/LiveWall-macOS.zip" "$expected" || return 1
    [[ -d "$tmp/LiveWall.app" && ! -L "$tmp/LiveWall.app" ]]
}
main() (
    require_clean_installer_environment
    export PATH=/usr/bin:/bin:/usr/sbin:/sbin
    [[ "$(checked_tool uname -s)" == Darwin ]] || fail "LiveWall runs on macOS only."
    [[ "$(checked_tool uname -m)" == arm64 ]] || fail "LiveWall needs a Mac with Apple Silicon."
    local major
    major="$(checked_tool sw_vers -productVersion | checked_tool cut -d. -f1)" || fail "Could not verify the macOS version."
    [[ "$major" =~ ^[1-9][0-9]?$ ]] && ((major >= 15)) || fail "LiveWall needs macOS 15 Sequoia or newer."
    require_stopped

    local parent parent_stamp tmp tmp_stamp tag expected
    umask 077
    parent="$(private_download_parent)" || fail "Cannot verify the account's private temporary directory."
    parent_stamp="$(private_dir_stamp "$parent")" || fail "Cannot identify private temporary directory."
    tmp="$(checked_tool mktemp -d "$parent/livewall-download.XXXXXXXXXXXX")" || fail "Cannot create a fresh private download root."
    # Keep the private original ZIP/receipt and source on every outcome. The
    # download cleanup is not allowed to recurse into a mutable/unknown path.
    trap 'printf "Private download retained: %s\n" "$tmp" >&2' EXIT
    tmp_stamp="$(private_dir_stamp "$tmp")" || fail "Cannot identify private download root."
    verify_download_root "$parent" "$parent_stamp" "$tmp" "$tmp_stamp" || fail "Download root changed."

    say "Looking up the latest LiveWall release:"
    fetch_release "$tmp/release.json" || fail "Could not download the release metadata."
    verify_download_root "$parent" "$parent_stamp" "$tmp" "$tmp_stamp" || fail "Download root changed."
    bounded_download "$tmp/release.json" 1048576 || fail "Release metadata is not a bounded private file."
    tag="$(release_tag "$tmp/release.json")" || fail "Release tag or exact asset identity could not be verified."
    verify_download_root "$parent" "$parent_stamp" "$tmp" "$tmp_stamp" || fail "Download root changed."
    say "Downloading LiveWall-macOS.zip:"
    fetch_asset "$tmp/LiveWall-macOS.zip" "$tag" LiveWall-macOS.zip || fail "Could not download the exact release ZIP."
    verify_download_root "$parent" "$parent_stamp" "$tmp" "$tmp_stamp" || fail "Download root changed."
    fetch_asset "$tmp/SHA256SUMS.txt" "$tag" SHA256SUMS.txt || fail "Could not download the exact checksum manifest."
    verify_download_root "$parent" "$parent_stamp" "$tmp" "$tmp_stamp" || fail "Download root changed."
    bounded_download "$tmp/SHA256SUMS.txt" 65536 || fail "Checksum manifest is not a bounded private file."
    expected="$(zip_checksum "$tmp/SHA256SUMS.txt")" || fail "Unexpected or duplicate ZIP/DMG checksum."
    say "Verifying the download:"
    extract_private_zip "$parent" "$parent_stamp" "$tmp" "$tmp_stamp" "$expected" || fail "Verified private ZIP extraction refused or changed."
    say "Fresh-only installation to /Applications:"
    verify_download_root "$parent" "$parent_stamp" "$tmp" "$tmp_stamp" || fail "Download root changed."
    install_bundle "$tmp/LiveWall.app" /Applications/LiveWall.app "$parent" "$parent_stamp" "$tmp_stamp"
    say "Fresh installation published. Open LiveWall from Applications yourself using normal macOS approval."
    say "Command line: /Applications/LiveWall.app/Contents/MacOS/lwctl --help"
)
# `curl | bash` has no BASH_SOURCE; sourcing from build.sh only defines helpers.
if [[ -z "${BASH_SOURCE[0]:-}" || "${BASH_SOURCE[0]}" == "$0" ]]; then
    main "$@"
fi
