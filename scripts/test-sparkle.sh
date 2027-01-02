#!/bin/bash
# Test only the checked-out build and synthetic signed Sparkle fixtures.
set -euo pipefail
cd "$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec python3 scripts/test-sparkle.py "$@"
