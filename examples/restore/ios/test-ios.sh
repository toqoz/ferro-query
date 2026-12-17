#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

case "${1:-iphone}" in
    iphone) family=iPhone ;;
    ipad) family=iPad ;;
    *) echo "Usage: bash test-ios.sh [iphone|ipad]" >&2; exit 2 ;;
esac

# Use an installed device on the newest available iOS runtime.
device=$(xcrun simctl list devices available --json | python3 -c '
import json, re, sys

family = sys.argv[1]
choices = []
for runtime, devices in json.load(sys.stdin)["devices"].items():
    match = re.search(r"\.iOS-([0-9-]+)$", runtime)
    if not match:
        continue
    version = tuple(map(int, match[1].split("-")))
    for device in devices:
        if version >= (17,) and device["name"].startswith(family):
            choices.append((version, device["state"] == "Booted", device["udid"]))
if not choices:
    sys.exit(f"No available {family} simulator running iOS 17 or newer")
print(max(choices)[2])
' "$family")

# Boot before testing so the first test does not absorb the boot time.
xcrun simctl bootstatus "$device" -b

xcodegen generate
set -- -project RestoreLab.xcodeproj -scheme RestoreLab \
    -destination "platform=iOS Simulator,id=$device" -parallel-testing-enabled NO
if [[ -n "${RESULT_BUNDLE_PATH:-}" ]]; then
    set -- "$@" -resultBundlePath "$RESULT_BUNDLE_PATH"
fi
xcodebuild "$@" test
