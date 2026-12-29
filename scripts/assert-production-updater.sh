#!/bin/bash
# Compile the same pure constant used by the runtime. No Cargo dependencies,
# app launch, installer or signing material; use the checkout-pinned Rust toolchain.
set -euo pipefail
cd "$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
for path in scripts/assert-production-updater.rs crates/app/src/updater/activation.rs; do
  [[ -f "$path" && ! -L "$path" ]] || { echo "Missing exact production activation assertion source." >&2; exit 1; }
done
umask 077
scratch="$(mktemp -d "${TMPDIR:-/tmp}/livewall-activation.XXXXXXXX")"
trap 'rm -f -- "$scratch/activation.rmeta"; rmdir -- "$scratch"' EXIT
rustc --edition 2024 --crate-name livewall_activation_assert --emit=metadata -D warnings \
  scripts/assert-production-updater.rs -o "$scratch/activation.rmeta"
echo "Verified the compiled production activation requirement."
