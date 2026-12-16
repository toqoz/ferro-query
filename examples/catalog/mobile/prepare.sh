#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
case "${1:-}" in
    ios) cd ios && xcodegen generate ;;
    android) gradle -p android :core:assembleDebug ;;
    *) echo "Usage: bash prepare.sh ios|android" >&2; exit 1 ;;
esac
