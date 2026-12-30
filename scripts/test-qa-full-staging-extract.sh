#!/bin/bash
# Synthetic orchestration only: no real archive, fixture directory or signer.
set -euo pipefail
script_root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "$script_root/qa-full-staging-extract.sh"
scratch="$(mktemp -d)"
trap 'rm -f -- "$scratch/root-changed" "$scratch/dist-changed" "$scratch/archive-changed" "$scratch/mask" "$scratch/validated" "$scratch/key-missing" "$scratch/key-changed" "$scratch/removed"; rmdir "$scratch"' EXIT
root=/private/tmp/livewall-updater-qa.00000000000000000000000000000001
archive=/not-a-real-archive
scenario=ok

# The real canonical root predicate refuses unrelated paths before stat/tar.
if staging_private_stamp /tmp /tmp >/dev/null; then
  echo 'Unexpected unrestricted root' >&2; exit 1
fi

# The production helper has no mock or override switch; these local shell
# functions stand in for OS observations only in this test process.
staging_private_stamp() {
  [[ "$1" == "$root" ]] || return 1
  case "$2" in
    "$root") [[ $scenario != invalid-root ]] || return 1
      if [[ -e "$scratch/root-changed" ]]; then echo 501:40700:1:99; else echo 501:40700:1:10; fi ;;
    "$root/dist") [[ $scenario != invalid-dist ]] || return 1
      if [[ -e "$scratch/dist-changed" ]]; then echo 501:40700:1:98; else echo 501:40700:1:11; fi ;;
    *) return 1 ;;
  esac
}
staging_distribution_empty() { [[ "$1" == "$root/dist" && $scenario != nonempty ]]; }
sparkle_verify_archive() { [[ "$1" == "$archive" && $scenario != invalid-pin && ! -e "$scratch/archive-changed" ]]; }
sparkle_validate_distribution() {
  [[ "$1" == "$root/dist" && $scenario != invalid-vendor ]] || return 1
  : > "$scratch/validated"
  if [[ $scenario == changed-after-validation ]]; then : > "$scratch/dist-changed"; fi
}
sparkle_error() { echo "$*" >&2; return 1; }
tar() {
  [[ "$2" == "$archive" ]] || return 1
  case "$1" in
    -tf)
      case "$scenario" in
        traversal) printf '%s\n' 'Sparkle.framework/../unexpected' ;;
        absolute) printf '%s\n' '/unexpected' ;;
        listing-failure) return 1 ;;
        changed-before) : > "$scratch/root-changed"; printf '%s\n' 'Sparkle.framework/Sparkle' ;;
        changed-pin-before) : > "$scratch/archive-changed"; printf '%s\n' 'Sparkle.framework/Sparkle' ;;
        *) printf '%s\n' 'Sparkle.framework/Sparkle' ;;
      esac ;;
    -xf)
      [[ $# == 4 && "$3" == "-C" && "$4" == "$root/dist" ]] || return 1
      umask > "$scratch/mask"
      case "$scenario" in
        extraction-failure) return 1 ;;
        changed-after) : > "$scratch/dist-changed" ;;
        changed-pin-after) : > "$scratch/archive-changed" ;;
      esac ;;
    *) return 1 ;;
  esac
}
reset_case() {
  rm -f -- "$scratch/root-changed" "$scratch/dist-changed" "$scratch/archive-changed" "$scratch/mask" "$scratch/validated"
}
pass_case() {
  reset_case
  scenario=ok
  umask "$1"
  local before="$(umask)"
  staging_extract_pinned_distribution "$root" "$archive"
  [[ "$(umask)" == "$before" && "$(cat "$scratch/mask")" =~ ^0?022$ && -f "$scratch/validated" ]]
}
refuse_case() {
  reset_case
  scenario="$1"
  umask 077
  local before="$(umask)"
  if staging_extract_pinned_distribution "$root" "$archive" >/dev/null 2>&1; then
    echo "Unexpected acceptance: $scenario" >&2; exit 1
  fi
  [[ "$(umask)" == "$before" ]]
  if [[ $2 == pre ]]; then [[ ! -e "$scratch/mask" && ! -e "$scratch/validated" ]]; fi
}
pass_case 077
pass_case 027
for scenario in invalid-root invalid-dist nonempty invalid-pin traversal absolute listing-failure changed-before changed-pin-before; do
  refuse_case "$scenario" pre
done
for scenario in extraction-failure changed-after changed-pin-after invalid-vendor changed-after-validation; do
  refuse_case "$scenario" post
done

# Mock only the fixed key leaf and its observations; never touch a real key.
staging_ephemeral_key_stamp() {
  [[ "$1" == "$root" && ! -e "$scratch/key-missing" ]] || return 1
  if [[ -e "$scratch/key-changed" ]]; then echo 501:100600:1:101:1; else echo 501:100600:1:100:1; fi
}
rm() {
  if [[ $# == 3 && "$1" == "-f" && "$2" == "--" && "$3" == "$root/ephemeral-key" ]]; then
    : > "$scratch/removed"
    return 0
  fi
  command rm "$@"
}
scenario=ok
rootstamp=501:40700:1:10
keystamp=501:100600:1:100:1
key_refuse() {
  if staging_remove_ephemeral_key "$root" "$1" "$2"; then
    echo 'Unexpected key cleanup' >&2; exit 1
  fi
  [[ ! -e "$scratch/removed" ]]
}
reset_case
key_refuse "$rootstamp" ""
: > "$scratch/root-changed"
key_refuse "$rootstamp" "$keystamp"
rm -f -- "$scratch/root-changed"
: > "$scratch/key-changed"
key_refuse "$rootstamp" "$keystamp"
rm -f -- "$scratch/key-changed"
: > "$scratch/key-missing"
key_refuse "$rootstamp" "$keystamp"
rm -f -- "$scratch/key-missing"
staging_remove_ephemeral_key "$root" "$rootstamp" "$keystamp"
[[ -f "$scratch/removed" ]]
echo '16 synthetic staging extraction and 5 key-identity cleanup cases passed'
