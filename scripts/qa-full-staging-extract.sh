#!/bin/bash
# Test-only extraction into one freshly created full-product staging fixture.
# Uses the existing pinned archive and distribution validators; no cache/fetch
# or cleanup path. Caller retains the fixture on any uncertainty.

staging_private_stamp() {
  local root="$1" dir="$2" owner metadata
  [[ $root =~ ^/private/tmp/livewall-updater-qa\.[0-9a-f]{32}$ ]] || return 1
  [[ "$dir" == "$root" || "$dir" == "$root/dist" || "$dir" == "$root/archive-proof" ]] || return 1
  [[ -d "$dir" && ! -L "$dir" && "$(cd "$dir" && pwd -P)" == "$dir" ]] || return 1
  owner="$(id -u)" || return 1
  metadata="$(stat -f '%u:%Op:%d:%i' "$dir")" || return 1
  [[ "$metadata" =~ ^[0-9]+:40700:[0-9]+:[0-9]+$ && "${metadata%%:*}" == "$owner" ]] || return 1
  printf '%s\n' "$metadata"
}

staging_distribution_empty() (
  shopt -s dotglob nullglob
  local entries=("$1"/*)
  [[ ${#entries[@]} == 0 ]]
)

staging_extract_pinned_distribution() {
  local root="$1" archive="$2" dist="$1/dist" rootstamp diststamp
  rootstamp="$(staging_private_stamp "$root" "$root")" &&
    diststamp="$(staging_private_stamp "$root" "$dist")" || {
      sparkle_error "staging extraction directory is not verified private"; return 1;
    }
  if ! staging_distribution_empty "$dist" ||
     ! sparkle_verify_archive "$archive" ||
     ! tar -tf "$archive" | awk '$0 ~ /^\// || $0 ~ /(^|\/)\.\.(\/|$)/ {bad=1} END{exit bad+0}' ||
     ! sparkle_verify_archive "$archive" ||
     [[ "$(staging_private_stamp "$root" "$root")" != "$rootstamp" ||
        "$(staging_private_stamp "$root" "$dist")" != "$diststamp" ]] ||
     ! staging_distribution_empty "$dist" ||
     ! (umask 022; tar -xf "$archive" -C "$dist") ||
     [[ "$(staging_private_stamp "$root" "$root")" != "$rootstamp" ||
        "$(staging_private_stamp "$root" "$dist")" != "$diststamp" ]] ||
     ! sparkle_verify_archive "$archive" ||
     ! sparkle_validate_distribution "$dist" ||
     [[ "$(staging_private_stamp "$root" "$root")" != "$rootstamp" ||
        "$(staging_private_stamp "$root" "$dist")" != "$diststamp" ]]; then
    # Retain this exact synthetic fixture, including a changed root. No cleanup
    # or chmod fallback, no caller umask change, and no active repo cache.
    sparkle_error "could not validate the extracted pinned staging distribution"; return 1
  fi
}

# ditto preserves the archive's symlinks under a distribution umask, not the
# fixture's more restrictive key/data umask. Keep the surrounding root private.
staging_proof_current() {
  local root="$1" rootstamp="$2" proofstamp="$3"
  [[ -n "$rootstamp" && -n "$proofstamp" &&
     "$(staging_private_stamp "$root" "$root")" == "$rootstamp" &&
     "$(staging_private_stamp "$root" "$root/archive-proof")" == "$proofstamp" &&
     "$(staging_private_stamp "$root" "$root")" == "$rootstamp" ]]
}

staging_proof_zip_stamp() {
  local root="$1" archive_sha="$2" zip="$1/feed/update.zip" owner metadata
  [[ $root =~ ^/private/tmp/livewall-updater-qa\.[0-9a-f]{32}$ &&
     $archive_sha =~ ^[0-9a-f]{64}$ && -f "$zip" && ! -L "$zip" &&
     "$(cd "$root/feed" && pwd -P)" == "$root/feed" ]] || return 1
  owner="$(id -u)" || return 1
  metadata="$(stat -f '%u:%Op:%d:%i:%l' "$zip")" || return 1
  [[ "$metadata" =~ ^[0-9]+:100600:[0-9]+:[0-9]+:1$ && "${metadata%%:*}" == "$owner" &&
     "$(shasum -a 256 "$zip" | awk '{print $1}')" == "$archive_sha" &&
     "$(stat -f '%u:%Op:%d:%i:%l' "$zip")" == "$metadata" ]] || return 1
  printf '%s\n' "$metadata"
}

staging_ditto_proof() {
  /usr/bin/ditto -x -k "$1" "$2"
}

staging_extract_archive_proof() {
  local root="$1" rootstamp="$2" proofstamp="$3" archive_sha="$4" zipstamp
  if ! staging_proof_current "$root" "$rootstamp" "$proofstamp" ||
     ! staging_distribution_empty "$root/archive-proof" ||
     ! zipstamp="$(staging_proof_zip_stamp "$root" "$archive_sha")" ||
     ! staging_proof_current "$root" "$rootstamp" "$proofstamp" ||
     ! staging_distribution_empty "$root/archive-proof" ||
     ! (umask 022; staging_ditto_proof "$root/feed/update.zip" "$root/archive-proof") ||
     [[ "$(staging_proof_zip_stamp "$root" "$archive_sha")" != "$zipstamp" ]] ||
     ! staging_proof_current "$root" "$rootstamp" "$proofstamp"; then
    # Retain exact evidence on failure; never chmod or remove a replaced path.
    sparkle_error "could not validate the extracted staging archive proof"; return 1
  fi
}

# The ephemeral key is test-only, but never remove an unverified pathname.
# Under umask 077 the successful generator must produce an owner0600 single
# regular file. Record its exact inode, not just that a file appeared.
staging_ephemeral_key_stamp() {
  local root="$1" key="$1/ephemeral-key" owner metadata
  [[ $root =~ ^/private/tmp/livewall-updater-qa\.[0-9a-f]{32}$ ]] || return 1
  [[ -f "$key" && ! -L "$key" && "$(cd "$root" && pwd -P)" == "$root" ]] || return 1
  owner="$(id -u)" || return 1
  metadata="$(stat -f '%u:%Op:%d:%i:%l' "$key")" || return 1
  [[ "$metadata" =~ ^[0-9]+:100600:[0-9]+:[0-9]+:1$ && "${metadata%%:*}" == "$owner" ]] || return 1
  printf '%s\n' "$metadata"
}

staging_remove_ephemeral_key() {
  local root="$1" rootstamp="$2" keystamp="$3" key="$1/ephemeral-key"
  [[ -n "$rootstamp" && -n "$keystamp" &&
     "$(staging_private_stamp "$root" "$root")" == "$rootstamp" &&
     "$(staging_ephemeral_key_stamp "$root")" == "$keystamp" &&
     "$(staging_private_stamp "$root" "$root")" == "$rootstamp" ]] || return 1
  rm -f -- "$key" || return 1
  [[ "$(staging_private_stamp "$root" "$root")" == "$rootstamp" &&
     ! -e "$key" && ! -L "$key" ]]
}
