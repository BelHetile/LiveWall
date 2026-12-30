#!/bin/bash
# Synthetic call-order/refusal fixtures only. The real candidate helper and /Applications
# are never opened, inspected, executed or written by this test.
set -euo pipefail
cd "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source ./install.sh
root="$(mktemp -d)"
root="$(cd -P -- "$root" && pwd -P)"
trap 'rm -rf -- "$root"' EXIT
source_app="$root/LiveWall.app"
target=/Applications/LiveWall.app
mkdir -p "$source_app/Contents/MacOS"
touch "$source_app/Contents/Info.plist"
for name in LiveWall lwctl lwinstall-publish; do printf '#!/bin/bash\nexit 99\n' > "$source_app/Contents/MacOS/$name"; done
chmod +x "$source_app/Contents/MacOS/"{LiveWall,lwctl,lwinstall-publish}
MODE=good

unexpected() { touch "$root/unexpected-system-action"; return 99; }
sudo() { unexpected; }
open() { unexpected; }
pkill() { unexpected; }
killall() { unexpected; }
osascript() { unexpected; }
xattr() { unexpected; }
# The production shell stage path must not use these tools at all.
ditto() { unexpected; }
mv() { unexpected; }

checked_tool() {
    local name="$1"; shift
    case "$name" in
        pgrep)
            [[ "$#" == 2 && "$1" == -x && "$2" == LiveWall ]] || { unexpected; return 2; }
            case "$MODE" in
                running) return 0 ;;
                queryfail) return 2 ;;
                late_running) [[ -e "$root/preflight" ]] ;;
                *) return 1 ;;
            esac ;;
        stat)
            [[ "$#" == 3 && "$1" == -f && "$3" == "$source_app"* ]] || { unexpected; return 2; }
            [[ -e "$3" && ! -L "$3" ]] || return 1
            if [[ "$MODE" == identity_drift && -e "$root/validated" || "$MODE" == late_identity_drift && -e "$root/preflight" ]]; then
                printf 'changed\n'
            else
                printf 'synthetic-stamp\n'
            fi ;;
        plutil)
            if [[ "$1" == -lint ]]; then return 0; fi
            case "$2" in
                CFBundleIdentifier) if [[ "$MODE" == wrong_identity ]]; then echo wrong; else echo io.github.belhetile.livewall; fi ;;
                CFBundleExecutable) echo LiveWall ;;
                *) unexpected ;;
            esac ;;
        lipo)
            if [[ "$MODE" == wrong_arch && "$2" == */lwinstall-publish ]]; then echo x86_64; else echo arm64; fi ;;
        codesign)
            touch "$root/validated"
            [[ "$MODE" != invalid_signature ]]
            if [[ "$MODE" == late_signature && -e "$root/preflight" ]]; then return 1; fi
            [[ "$MODE" != invalid_signature ]] ;;
        *) unexpected ;;
    esac
}

invoke_candidate() {
    [[ -e "$root/validated" ]] || { unexpected; return 99; }
    case "$1" in
        "$source_app/Contents/MacOS/lwctl")
            [[ "$#" == 2 && "$2" == manual-install-state ]] || { unexpected; return 99; }
            touch "$root/preflight"
            case "$MODE" in
                prior) printf 'PRIOR_EVIDENCE_REQUIRES_REVIEW\n'; return 1 ;;
                unknown) printf 'UNKNOWN_REQUIRES_REVIEW\n'; return 1 ;;
                unknown_zero) printf 'UNKNOWN_REQUIRES_REVIEW\n'; return 0 ;;
                os_refuses) return 126 ;;
                positive_bad_status) printf 'NO_RECOGNIZED_LOCAL_EVIDENCE\n'; return 1 ;;
                extra_line) printf 'NO_RECOGNIZED_LOCAL_EVIDENCE\n\n'; return 0 ;;
                *) printf 'NO_RECOGNIZED_LOCAL_EVIDENCE\n' ;;
            esac ;;
        "$source_app/Contents/MacOS/lwinstall-publish")
            [[ "$#" == 1 && -e "$root/preflight" ]] || { unexpected; return 99; }
            touch "$root/publisher"
            case "$MODE" in
                refused_publication) return 1 ;;
                uncertain_success) printf 'FRESH_INSTALL_PUBLISHED\n'; return 1 ;;
                unexpected_publication) printf 'unexpected\n' ;;
                extra_published_line) printf 'FRESH_INSTALL_PUBLISHED\n\n' ;;
                *) printf 'FRESH_INSTALL_PUBLISHED\n' ;;
            esac ;;
        *) unexpected ;;
    esac
}

clear_markers() { rm -f -- "$root/validated" "$root/preflight" "$root/publisher"; }
expect_refusal() {
    clear_markers
    if install_bundle "$source_app" "$target"; then echo "Expected refusal ($MODE)" >&2; exit 1; fi
    [[ ! -e "$root/unexpected-system-action" ]]
}

for MODE in running queryfail wrong_identity wrong_arch invalid_signature identity_drift; do
    expect_refusal
    [[ ! -e "$root/preflight" && ! -e "$root/publisher" ]]
    printf 'PASS: %s refuses before candidate execution\n' "$MODE"
done
for MODE in prior unknown unknown_zero os_refuses positive_bad_status extra_line late_running late_signature late_identity_drift; do
    expect_refusal
    [[ -e "$root/preflight" && ! -e "$root/publisher" ]]
    printf 'PASS: %s refuses before publication helper\n' "$MODE"
done
for MODE in refused_publication uncertain_success unexpected_publication extra_published_line; do
    expect_refusal
    [[ -e "$root/preflight" && -e "$root/publisher" ]]
    printf 'PASS: %s no success or fallback\n' "$MODE"
done
MODE=good
clear_markers
install_bundle "$source_app" "$target"
[[ -e "$root/preflight" && -e "$root/publisher" ]]
echo 'PASS: fixed exact successful helper receipt (mock only)'

# Missing old-release helper cannot fall back to the former shell installer.
clear_markers
rm "$source_app/Contents/MacOS/lwinstall-publish"
expect_refusal
[[ ! -e "$root/preflight" ]]
printf '#!/bin/bash\nexit 99\n' > "$source_app/Contents/MacOS/lwinstall-publish"
chmod +x "$source_app/Contents/MacOS/lwinstall-publish"
echo 'PASS: missing exclusive helper refuses'

clear_markers
if install_bundle "$source_app" "$root/other.app"; then exit 1; fi
[[ ! -e "$root/preflight" ]]
echo 'PASS: nonfixed destination refuses without touching it'

clear_markers
export LIVEWALL_TEST_OVERRIDE=synthetic
if install_bundle "$source_app" "$target"; then exit 1; fi
unset LIVEWALL_TEST_OVERRIDE
[[ ! -e "$root/validated" && ! -e "$root/preflight" ]]
echo 'PASS: inherited profile override refuses before validation or execution'

[[ ! -e "$root/unexpected-system-action" ]]
echo '23 fresh-only installer fixture cases passed (native publisher not executed)'
