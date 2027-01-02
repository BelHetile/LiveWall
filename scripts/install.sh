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

# System and home installs share the same transaction, including older releases
# which have no installer in the bundle. Only a record removed by a legacy Quit may be restored.
require_clean_installer_environment() {
    local mode="${1:-release}" name
    [[ "$UID" != 0 && "$EUID" == "$UID" && -n "${HOME:-}" ]] || fail "Run as your own account, without sudo."
    [[ "$HOME" == "$(account_home)" ]] || fail "Cannot verify your home folder."
    while IFS= read -r name; do
        case "$name" in
            LIVEWALL_VERSION|LIVEWALL_BUILD|LIVEWALL_SPARKLE_ARCHIVE|LIVEWALL_SPARKLE_PUBLIC_KEY)
                [[ "$mode" == build ]] || fail "Remove $name from the installer environment." ;;
            LIVEWALL_*|LW_*|DYLD_*|LD_*|SUDO_*|DOAS_*) fail "Remove $name from the installer environment." ;;
        esac
    done < <(compgen -e)
}

account_home() { /usr/bin/env -i PATH=/usr/bin:/bin /usr/bin/perl -e 'print((getpwuid($<))[7])'; }
exists() { [[ -e "$1" || -L "$1" ]]; }
file_id() { [[ ! -L "$1" ]] && checked_tool stat -f '%d:%i' "$1"; }
ordinary_directory() { [[ -d "$1" && ! -L "$1" && "$(cd -P -- "$1" && pwd -P)" == "$1" ]]; }

# Keep an existing user installation in the same place. Without write access
# to /Applications use the user's Applications folder; never request elevation.
preferred_parent() {
    if [[ "$1" == yes && "$2" == no ]]; then printf '%s\n' /Applications; else printf '%s\n' "$HOME/Applications"; fi
}

choose_parent() {
    local system=/Applications personal="$HOME/Applications" writable=no existing=no
    ordinary_directory "$system" && ordinary_directory "$HOME" || return 1
    if exists "$personal"; then ordinary_directory "$personal" || return 1; fi
    [[ ! -w "$system" || ! -x "$system" ]] || writable=yes
    if exists "$personal/LiveWall.app"; then existing=yes; fi
    if [[ "$(preferred_parent "$writable" "$existing")" == "$personal" ]]; then
        if ! exists "$personal"; then (umask 022; /bin/mkdir "$personal") || return 1; fi
        ordinary_directory "$personal" && [[ -w "$personal" && -x "$personal" && "$(checked_tool stat -f %u "$personal")" == "$UID" ]] || return 1
        printf '%s\n' "$personal"
    else
        printf '%s\n' "$system"
    fi
}

# The copy that is there may be damaged, that is what people install again for.
is_livewall() {
    local info="$1/Contents/Info.plist"
    ordinary_directory "$1" && ordinary_directory "$1/Contents" && ordinary_directory "$1/Contents/MacOS" \
        && [[ -f "$info" && ! -L "$info" ]] || return 1
    checked_tool plutil -lint -s "$info" || return 1
    [[ "$(checked_tool plutil -extract CFBundleIdentifier raw -o - "$info")" == io.github.belhetile.livewall \
        && "$(checked_tool plutil -extract CFBundleExecutable raw -o - "$info")" == LiveWall ]]
}

validate_candidate() {
    local app="$1" name binary
    is_livewall "$app" || return 1
    for name in LiveWall lwctl; do
        binary="$app/Contents/MacOS/$name"
        [[ -f "$binary" && ! -L "$binary" && -x "$binary" ]] || return 1
        [[ "$(checked_tool lipo -archs "$binary")" == arm64 ]] || return 1
    done
    checked_tool codesign --verify --deep --strict "$app" &&
        checked_tool codesign --verify --strict "$app/Contents/MacOS/lwctl"
}

# The kernel lock is on the held Applications directory descriptor. It survives
# this short child and is released on process exit, even after a crash. Never
# unlink/recreate a lock inode that a concurrent installer could still hold.
# Perl has no handles for folders, so this is flock(9, LOCK_EX | LOCK_NB) itself.
lock_parent() { /usr/bin/env -i PATH=/usr/bin:/bin /usr/bin/perl -e 'exit(syscall(131, 9, 6) ? 1 : 0)'; }

# Darwin's atomic no-replace and exchange operations. No shell mv and no
# intermediate state where a working old app has disappeared. JXA calls libc
# directly, without Apple events, an Xcode toolchain or an installed helper.
move_bundle() {
    /usr/bin/osascript -l JavaScript - "$1" "$2" "$3" <<'JXA'
ObjC.bindFunction('renamex_np', ['int', ['char *', 'char *', 'unsigned int']])
function run(args) {
    var flag = {swap: 2, exclusive: 4}[args[0]]
    if (!flag || $.renamex_np(args[1], args[2], flag) !== 0)
        throw Error('Could not exchange application bundles on this volume.')
}
JXA
}

# One LiveWall, from this exact installed copy and account. Refuse to quit or
# replace a bundle when a different copy, another user, or an unknown process
# is running. Distinguish an empty query from an error.
running_image() {
    local pid owner path listed
    if pid="$(checked_tool pgrep -x LiveWall)"; then
        [[ "$pid" =~ ^[1-9][0-9]*$ ]] || return 2
        owner="$(/bin/ps -p "$pid" -o uid=)" || return 2
        [[ "$owner" =~ ^[[:space:]]*([0-9]+)[[:space:]]*$ && "${BASH_REMATCH[1]}" == "$UID" ]] || return 2
        for path in /Applications/LiveWall.app/Contents/MacOS/LiveWall "$HOME/Applications/LiveWall.app/Contents/MacOS/LiveWall"; do
            [[ -f "$path" && ! -L "$path" ]] || continue
            listed="$(/usr/sbin/lsof -nP -a -p "$pid" -d txt -Fpn -- "$path" 2>/dev/null)" || continue
            if [[ "$listed" == *$'\n'"n$path" && "$(checked_tool pgrep -x LiveWall)" == "$pid" ]]; then
                printf '%s\n' "$path"
                return 0
            fi
        done
        return 2
    else
        [[ "$?" == 1 ]] || return 2
        printf 'stopped\n'
    fi
}

ctl() {
    # Old clients may wait a minute for IPC. Bound this client, never signal the app.
    /usr/bin/env -i HOME="$HOME" PATH=/usr/bin:/bin LC_ALL=C /usr/bin/perl -e \
        'alarm($ARGV[1] eq "quit" ? 6 : 2); exec {$ARGV[0]} @ARGV or exit 1' "$1/Contents/MacOS/lwctl" "$2" </dev/null 9<&-
}
start_app() { /usr/bin/open "$1" 9<&-; }

bundle_seal() {
    local output line seal=""
    output="$(checked_tool codesign -d --verbose=4 "$1" 2>&1)" || return 1
    while IFS= read -r line; do
        if [[ "$line" == CDHash=* ]]; then
            [[ -z "$seal" && "$line" =~ ^CDHash=([[:xdigit:]]{40})$ ]] || return 1
            seal="${BASH_REMATCH[1]}"
        fi
    done <<< "$output"
    [[ -n "$seal" ]] && printf '%s\n' "$seal"
}

ready_at() {
    [[ "$(running_image)" == "$1/Contents/MacOS/LiveWall" ]] && ctl "$1" status >/dev/null 2>&1
}

check_running_target() {
    local app="$1" running
    running="$(running_image)" || return 1
    [[ "$running" == stopped ]] || { [[ "$running" == "$app/Contents/MacOS/LiveWall" ]] && is_livewall "$app"; }
}

# 2.3 and older throw their record of the original desktop pictures away when they quit, also for the displays that
# are not connected then. The new version gives those back once it finds the record.
remember_pictures() {
    local app="$1" record="$2" work="$3" version directory parent
    version="$(checked_tool plutil -extract CFBundleShortVersionString raw -o - "$app/Contents/Info.plist")" || return 1
    [[ "$version" == 2.[0-3].* ]] || return 0
    if ! exists "$record"; then ! exists "$work/pictures"; return; fi
    [[ -f "$record" && ! -L "$record" ]] || return 1
    directory="$(cd -P -- "$(dirname "$record")" && pwd -P)" && parent="$(file_id "$directory")" || return 1
    if exists "$work/pictures"; then
        [[ -f "$work/pictures" && ! -L "$work/pictures" && -f "$work/pictures-parent" && ! -L "$work/pictures-parent" ]] &&
            [[ "$(/bin/cat "$work/pictures-parent")" == "$parent" ]] && /usr/bin/cmp -s "$record" "$work/pictures"
        return
    fi
    ! exists "$work/pictures" && ! exists "$work/pictures.new" && ! exists "$work/pictures-parent" || return 1
    (set -C; umask 077; printf '%s\n' "$parent" > "$work/pictures-parent" &&
        /bin/cat "$record" > "$work/pictures.new") &&
        /usr/bin/cmp -s "$record" "$work/pictures.new" &&
        /bin/mv "$work/pictures.new" "$work/pictures"
}

# Restore only after the old process has stopped, into the same profile directory.
# A late Quit reply, signal or retry must not lose the old bytes or overwrite a new record.
settle_pictures() {
    local work="$1" base="$HOME/Library/Application Support/LiveWall" directory parent tmp
    exists "$work/pictures" || return 0
    [[ -f "$work/pictures" && ! -L "$work/pictures" && -f "$work/pictures-parent" && ! -L "$work/pictures-parent" ]] &&
        IFS= read -r parent < "$work/pictures-parent" && [[ "$parent" =~ ^[0-9]+:[0-9]+$ ]] &&
        directory="$(cd -P -- "$base" && pwd -P)" && [[ "$(file_id "$directory")" == "$parent" ]] &&
        [[ "$(running_image)" == stopped ]] || return 1
    if ! exists "$directory/swap-state.json"; then
        tmp="$(checked_tool mktemp "$directory/.livewall-pictures.XXXXXXXXXXXX")" || return 1
        if ! /bin/cat "$work/pictures" > "$tmp" || ! /usr/bin/cmp -s "$work/pictures" "$tmp" ||
            [[ "$(file_id "$directory")" != "$parent" ]] || ! /bin/ln "$tmp" "$directory/swap-state.json"; then
            /bin/rm -f "$tmp"
            return 1
        fi
        /bin/rm -f "$tmp" || return 1
    else
        [[ -f "$directory/swap-state.json" && ! -L "$directory/swap-state.json" ]] || return 1
    fi
    /bin/rm -f "$work/pictures" "$work/pictures-parent"
}

quit_for_install() {
    local app="$1" work="$2" running record="$HOME/Library/Application Support/LiveWall/swap-state.json" i tries=40
    check_running_target "$app" || return 1
    running="$(running_image)" || return 1
    [[ "$running" != stopped ]] || return 0
    [[ "$running" == "$app/Contents/MacOS/LiveWall" ]] && remember_pictures "$app" "$record" "$work" || return 1
    # Without an answer it may still be on its way out.
    ctl "$app" quit >/dev/null || tries=12
    for ((i=0;i<tries;i++)); do
        # A process that is ending is listed a little longer than the file it runs is known.
        running="$(running_image)" || running=ending
        case "$running" in
            stopped) settle_pictures "$work"; return ;;
            ending|"$app/Contents/MacOS/LiveWall") /bin/sleep .25 ;;
            *) return 1 ;;
        esac
    done
    return 1
}

target_to_quit() {
    local parent="$1" running="$2" dest="$1/LiveWall.app"
    if [[ "$running" == stopped || "$running" == "$dest/Contents/MacOS/LiveWall" ]]; then printf '%s\n' "$dest"
    elif [[ "$parent" == "$HOME/Applications" && "$running" == /Applications/LiveWall.app/Contents/MacOS/LiveWall ]]; then printf '%s\n' /Applications/LiveWall.app
    else return 1; fi
}

preflight_install() (
    local parent="$1" app="$1/LiveWall.app" work="$1/.LiveWall.install.lock" live old_id new_id phase owner
    exec 9<"$parent" && lock_parent || fail "Another installer is working in $parent."
    drop_empty_stage "$work"
    if exists "$work"; then owned_stage "$work" && read_state "$work" || fail "Check the unrecognized installer stage at $work."; fi
    if exists "$app"; then
        is_livewall "$app" || fail "$app is not LiveWall. Move it away and try again."
        # macOS does not let one account replace the app of another one.
        owner="$(bundle_owner "$app")" && [[ "${owner%% *}" == "$UID" ]] \
            || fail "$app belongs to the account ${owner#* }. Update it there, or move it to the Trash and run this again."
    fi
    live="$(target_to_quit "$parent" "$(running_image)")" && check_running_target "$live" \
        || fail "LiveWall is open from another folder or for another user. Quit it there and try again."
)

bundle_owner() { checked_tool stat -f '%u %Su' "$1"; }
stage_copy() { (umask 022; checked_tool ditto "$1" "$2"); }
# The installer of 2.3 used an empty folder as its lock and could leave it behind.
drop_empty_stage() { [[ -L "$1" ]] || /bin/rmdir -- "$1" 2>/dev/null || :; }
owned_stage() {
    ordinary_directory "$1" && [[ "$(checked_tool stat -f '%u:%p' "$1")" == "$UID:40700" ]]
}
record_state() {
    # Never source journal contents as code. Both identifiers come from stat.
    if exists "$1/state.new"; then
        [[ -f "$1/state.new" && ! -L "$1/state.new" ]] && /bin/rm -f -- "$1/state.new" || return 1
    fi
    (set -C; umask 077; printf 'LiveWall install 1\n%s\n%s\n%s\n' "$2" "$3" "${4:-pending}" > "$1/state.new") &&
        /bin/mv -f -- "$1/state.new" "$1/state"
}

read_state() {
    local work="$1" magic trailing
    [[ -f "$work/state" && ! -L "$work/state" ]] || return 1
    {
        IFS= read -r magic && [[ "$magic" == 'LiveWall install 1' ]] &&
        IFS= read -r old_id && [[ "$old_id" == absent || "$old_id" =~ ^[0-9]+:[0-9]+$ ]] &&
        IFS= read -r new_id && [[ "$new_id" == staging || "$new_id" =~ ^[0-9]+:[0-9]+$ ]] &&
        IFS= read -r phase && [[ "$phase" == pending || "$phase" == complete ]] &&
        ! IFS= read -r trailing && [[ -z "$trailing" ]]
    } < "$work/state"
}

app_id_or_absent() {
    if exists "$1"; then ordinary_directory "$1" && file_id "$1"; else printf 'absent\n'; fi
}

# Only remove a private, identified transaction created by this installer.
# Never guess what a previous installer left in an unrecognized lock.
discard_stage() {
    local work="$1" stamp="$2" leaf
    [[ "${work##*/}" == .LiveWall.install.lock && "$(file_id "$work")" == "$stamp" ]] && owned_stage "$work" || return 1
    (
        shopt -s dotglob nullglob
        for leaf in "$work"/*; do
            case "${leaf##*/}" in
                LiveWall.app) ordinary_directory "$leaf" || exit 1 ;;
                state|state.new|pictures-parent|pictures.new) [[ -f "$leaf" && ! -L "$leaf" ]] || exit 1 ;;
                *) exit 1 ;;
            esac
        done
        [[ "$(file_id "$work")" == "$stamp" ]] || exit 1
        /bin/rm -rf -- "$work/LiveWall.app" || exit 1
        /bin/rm -f -- "$work/state" "$work/state.new" "$work/pictures-parent" "$work/pictures.new" && /bin/rmdir -- "$work"
    )
}

# The previous installation can contain user-added files. Put it in Trash as
# one object after a confirmed launch, rather than recursively deleting it.
trash_previous() {
    /usr/bin/osascript -l JavaScript - "$1" <<'JXA'
ObjC.import('Foundation')
function run(args) {
    var url = $.NSURL.fileURLWithPath(args[0])
    if (!$.NSFileManager.defaultManager.trashItemAtURLResultingItemURLError(url, null, null))
        throw Error('Could not move the previous app to Trash.')
}
JXA
}

finish_stage() {
    local work="$1" stamp="$2" old="$3"
    if exists "$work/LiveWall.app"; then
        [[ "$old" != absent && "$(file_id "$work")" == "$stamp" && "$(file_id "$work/LiveWall.app")" == "$old" ]] \
            && owned_stage "$work" && trash_previous "$work/LiveWall.app" || return 1
        ! exists "$work/LiveWall.app" || return 1
    fi
    discard_stage "$work" "$stamp"
}

recover_stage() {
    local work="$1" dest="$2" old_id new_id phase stamp current saved running
    owned_stage "$work" && stamp="$(file_id "$work")" && read_state "$work" || return 1
    current="$(app_id_or_absent "$dest")" && saved="$(app_id_or_absent "$work/LiveWall.app")" || return 1
    if [[ "$phase" == complete ]]; then
        [[ "$current" == "$new_id" && ( "$saved" == "$old_id" || "$saved" == absent ) ]] && validate_candidate "$dest" || return 1
        finish_stage "$work" "$stamp" "$old_id"
    elif [[ "$current" == "$old_id" && ( "$new_id" == staging || "$saved" == "$new_id" ) ]]; then
        # A new explicit install can retry an interrupted Quit of this same old app.
        # Its current record must still match the retained copy before a new Quit.
        if [[ "${3:-}" == retry ]] && exists "$work/pictures" && [[ "$(running_image)" == "$dest/Contents/MacOS/LiveWall" ]]; then
            quit_for_install "$dest" "$work" || return 1
        fi
        settle_pictures "$work" && discard_stage "$work" "$stamp"
    elif [[ "$current" == "$new_id" && "$saved" == "$old_id" ]]; then
        if [[ "$old_id" == absent ]] && validate_candidate "$dest"; then
            # First launch may need normal macOS approval. There is no older app to roll back.
            printf 'The verified app is installed at %s. Open it after macOS approval.\n' "$dest" >&2
            record_state "$work" "$old_id" "$new_id" complete && finish_stage "$work" "$stamp" "$old_id"
            return
        fi
        if ready_at "$dest" && validate_candidate "$dest"; then
            record_state "$work" "$old_id" "$new_id" complete || return 1
            finish_stage "$work" "$stamp" "$old_id"
            return
        fi
        running="$(running_image)" || return 1
        if [[ "$running" != stopped ]]; then quit_for_install "$dest" "$work" || return 1; fi
        [[ "$(running_image)" == stopped ]] || return 1
        [[ "$old_id" != absent ]] && validate_candidate "$work/LiveWall.app" && move_bundle swap "$work/LiveWall.app" "$dest" || return 1
        [[ "$(app_id_or_absent "$dest")" == "$old_id" && "$(file_id "$work/LiveWall.app")" == "$new_id" ]] || return 1
        discard_stage "$work" "$stamp"
    else
        return 1
    fi
}

install_bundle() (
    local source="$1" parent="$2" dest="$2/LiveWall.app" work="$2/.LiveWall.install.lock" source_id stamp old_id new_id
    local deadline published=0 was_running live_app seal test_root="${3:-}" test_parent_stamp="${4:-}" test_stamp="${5:-}"
    source="$(cd -P -- "${source%/*}" && pwd -P)/${source##*/}" || fail "Cannot resolve the source."
    [[ "${source##*/}" == LiveWall.app && "$source" != "$dest" ]] && ordinary_directory "$parent" \
        && validate_candidate "$source" && source_id="$(file_id "$source")" && seal="$(bundle_seal "$source")" || fail "The source or destination is invalid."
    check_download() {
        [[ -z "$test_root" ]] || verify_download_root "$test_root" "$test_parent_stamp" "${source%/*}" "$test_stamp"
    }
    check_download || fail "The download folder changed."
    exec 9<"$parent" || fail "Cannot open $parent."
    lock_parent || fail "Another installer is working in $parent. Wait and try again."
    drop_empty_stage "$work"
    if exists "$work"; then
        recover_stage "$work" "$dest" retry || fail "Cannot safely recover $work. Keep it and check the previous installation."
    fi
    old_id="$(app_id_or_absent "$dest")" || fail "The destination is not an ordinary application folder."
    if [[ "$old_id" != absent ]]; then is_livewall "$dest" || fail "$dest is not LiveWall. Move it away and try again."; fi
    (umask 077; /bin/mkdir "$work") && owned_stage "$work" && stamp="$(file_id "$work")" \
        && record_state "$work" "$old_id" staging || fail "Cannot create a private installation stage at $work."
    cleanup() {
        local code=$?
        trap - EXIT INT TERM
        if [[ "$code" != 0 ]] && exists "$work"; then
            if ! recover_stage "$work" "$dest"; then
                printf 'The previous LiveWall is kept in %s.\n' "$work" >&2
            elif [[ -n "$was_running" && "$was_running" != stopped && "${live_app:-}" != "" \
                && "$(app_id_or_absent "$dest")" == "$old_id" && "$(running_image)" == stopped ]] && validate_candidate "$live_app"; then
                start_app "$live_app" || printf 'Open the restored LiveWall yourself.\n' >&2
            fi
        fi
        exit "$code"
    }
    was_running=""
    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    stage_copy "$source" "$work/LiveWall.app" && validate_candidate "$work/LiveWall.app" \
        && [[ "$(bundle_seal "$work/LiveWall.app")" == "$seal" ]] && new_id="$(file_id "$work/LiveWall.app")" || fail "The new app could not be staged or verified."
    check_download && [[ "$(file_id "$source")" == "$source_id" && "$(app_id_or_absent "$dest")" == "$old_id" ]] \
        && record_state "$work" "$old_id" "$new_id" || fail "The installation changed while staging."
    was_running="$(running_image)" && live_app="$(target_to_quit "$parent" "$was_running")" || fail "Quit the other copy of LiveWall and try again."
    quit_for_install "$live_app" "$work" || fail "LiveWall did not quit, so it was not replaced. Run the command again."
    [[ "$(running_image)" == stopped && "$(app_id_or_absent "$dest")" == "$old_id" && "$(file_id "$work/LiveWall.app")" == "$new_id" ]] \
        && validate_candidate "$work/LiveWall.app" || fail "The installation changed before publication."
    if [[ "$old_id" == absent ]]; then
        move_bundle exclusive "$work/LiveWall.app" "$dest"
    else
        move_bundle swap "$work/LiveWall.app" "$dest"
    fi || fail "macOS did not let the installer put LiveWall into $parent. Allow the app you run this command in under System Settings > Privacy & Security > App Management and run it again."
    [[ "$(file_id "$dest")" == "$new_id" && "$(app_id_or_absent "$work/LiveWall.app")" == "$old_id" ]] \
        && validate_candidate "$dest" && [[ "$(bundle_seal "$dest")" == "$seal" ]] || fail "Cannot verify the published app."
    start_app "$dest" || fail "macOS could not start the new app."
    deadline=$((SECONDS+30))
    while ((SECONDS < deadline)); do
        if ready_at "$dest"; then published=1; break; fi
        /bin/sleep .25
    done
    [[ "$published" == 1 ]] || fail "The new LiveWall did not start within 30 seconds."
    record_state "$work" "$old_id" "$new_id" complete && finish_stage "$work" "$stamp" "$old_id" || fail "LiveWall started, but $work could not be removed."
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
    local parent parent_stamp tmp tmp_stamp tag expected apps
    apps="$(choose_parent)" || fail "Cannot select a writable Applications folder."
    preflight_install "$apps"
    umask 077
    parent="$(private_download_parent)" || fail "Cannot verify the account's private temporary directory."
    parent_stamp="$(private_dir_stamp "$parent")" || fail "Cannot identify private temporary directory."
    tmp="$(checked_tool mktemp -d "$parent/livewall-download.XXXXXXXXXXXX")" || fail "Cannot create a fresh private download root."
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
    [[ "$(checked_tool plutil -extract CFBundleShortVersionString raw -o - "$tmp/LiveWall.app/Contents/Info.plist")" == "${tag#v}" ]] || fail "The bundle version does not match the release."
    say "Installing LiveWall in $apps:"
    verify_download_root "$parent" "$parent_stamp" "$tmp" "$tmp_stamp" || fail "Download root changed."
    install_bundle "$tmp/LiveWall.app" "$apps" "$parent" "$parent_stamp" "$tmp_stamp"
    verify_download_root "$parent" "$parent_stamp" "$tmp" "$tmp_stamp" || fail "Download root changed; left in place."
    /bin/rm -rf -- "$tmp" || fail "Cannot remove the verified download folder."
    trap - EXIT
    say "LiveWall is open. Command line: $apps/LiveWall.app/Contents/MacOS/lwctl --help"
    if [[ "$apps" != /Applications ]] && exists /Applications/LiveWall.app; then
        say "Another copy of LiveWall is still in /Applications. Move it to the Trash."
    fi
)
# `curl | bash` has no BASH_SOURCE; sourcing from build.sh only defines helpers.
if [[ -z "${BASH_SOURCE[0]:-}" || "${BASH_SOURCE[0]}" == "$0" ]]; then
    main "$@"
fi
