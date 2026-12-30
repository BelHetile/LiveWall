#!/bin/bash
# Synthetic orchestration only: no real archive, fixture directory or signer.
set -euo pipefail
script_root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
source "$script_root/qa-full-staging-extract.sh"
scratch="$(mktemp -d)"
trap 'rm -f -- "$scratch/root-changed" "$scratch/dist-changed" "$scratch/archive-changed" "$scratch/mask" "$scratch/validated" "$scratch/key-missing" "$scratch/key-changed" "$scratch/removed" "$scratch/proof-changed" "$scratch/proof-zip-changed" "$scratch/proof-mask" "$scratch/proof-retained"; rmdir "$scratch"' EXIT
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
    "$root/archive-proof") [[ $scenario != invalid-proof ]] || return 1
      if [[ -e "$scratch/proof-changed" ]]; then echo 501:40700:1:97; else echo 501:40700:1:12; fi ;;
    *) return 1 ;;
  esac
}
staging_distribution_empty() {
  case "$1" in
    "$root/dist") [[ $scenario != nonempty ]] ;;
    "$root/archive-proof") [[ $scenario != proof-nonempty && ! -e "$scratch/proof-retained" ]] ;;
    *) return 1 ;;
  esac
}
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

# Exact archive-proof orchestration. The absolute ditto invocation is confined
# to staging_ditto_proof; replace only that operation and the raw ZIP observation.
proof_rootstamp=501:40700:1:10
proof_stamp=501:40700:1:12
archive_sha=1111111111111111111111111111111111111111111111111111111111111111
staging_proof_zip_stamp() {
  [[ "$1" == "$root" && "$2" == "$archive_sha" && $scenario != bad-proof-zip &&
     ! -e "$scratch/proof-zip-changed" ]] || return 1
  if [[ $scenario == proof-root-before ]]; then : > "$scratch/root-changed"; fi
  if [[ $scenario == proof-zip-identity-after && -e "$scratch/proof-retained" ]]; then echo 501:100600:1:91:1; else echo 501:100600:1:90:1; fi
}
staging_ditto_proof() {
  [[ $# == 2 && "$1" == "$root/feed/update.zip" && "$2" == "$root/archive-proof" ]] || return 1
  umask > "$scratch/proof-mask"
  : > "$scratch/proof-retained"
  case "$scenario" in
    proof-extract-failure) return 1 ;;
    proof-root-after) : > "$scratch/root-changed" ;;
    proof-dest-after) : > "$scratch/proof-changed" ;;
    proof-zip-after) : > "$scratch/proof-zip-changed" ;;
  esac
}
reset_proof() {
  reset_case
  rm -f -- "$scratch/proof-changed" "$scratch/proof-zip-changed" "$scratch/proof-mask" "$scratch/proof-retained"
}
proof_case() {
  reset_proof
  scenario="$1"
  umask "$2"
  local before="$(umask)"
  if [[ $3 == pass ]]; then
    staging_extract_archive_proof "$root" "$proof_rootstamp" "$proof_stamp" "$archive_sha"
  else
    if staging_extract_archive_proof "$root" "$proof_rootstamp" "$proof_stamp" "$archive_sha" >/dev/null 2>&1; then
      echo "Unexpected archive proof acceptance: $scenario" >&2; exit 1
    fi
  fi
  [[ "$(umask)" == "$before" ]]
  if [[ $3 == pre ]]; then
    [[ ! -e "$scratch/proof-mask" && ! -e "$scratch/proof-retained" ]]
  else
    [[ "$(cat "$scratch/proof-mask")" =~ ^0?022$ && -f "$scratch/proof-retained" ]]
  fi
}
proof_case ok 077 pass
proof_case ok 027 pass
for scenario in invalid-root invalid-proof proof-nonempty bad-proof-zip proof-root-before; do
  proof_case "$scenario" 077 pre
done
for scenario in proof-extract-failure proof-root-after proof-dest-after proof-zip-after proof-zip-identity-after; do
  proof_case "$scenario" 077 post
done
reset_proof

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
echo '16 synthetic staging extraction, 12 archive proof and 5 key-identity cleanup cases passed'
