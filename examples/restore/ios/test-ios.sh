#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

usage="Usage: bash test-ios.sh [iphone|ipad] [all|1|2]"
case "${1:-iphone}" in
    iphone) family=iPhone ;;
    ipad) family=iPad ;;
    *) echo "$usage" >&2; exit 2 ;;
esac

# Shard 1 runs these tests and shard 2 runs every other test, so a new test
# lands in shard 2 without editing this list.
suite=RestoreLabUITests/RestoreLabUITests
shard1=(
    testDuplicateProductHasSeparateEditsAndPopForgetsOnlyTheTopEntry
    testPostEditedBeforeRegistrationKeepsItsDraftThroughRelaunch
    testSceneSessionWindowRestoresAfterTerminationInBackground
)
selection=()
case "${2:-all}" in
    all) ;;
    1) for test in "${shard1[@]}"; do selection+=("-only-testing:$suite/$test"); done ;;
    2) for test in "${shard1[@]}"; do selection+=("-skip-testing:$suite/$test"); done ;;
    *) echo "$usage" >&2; exit 2 ;;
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

# Boot while building so neither waits for the other, and so the first test
# does not absorb the boot time.
boot_log="$(mktemp)"
xcrun simctl bootstatus "$device" -b >"$boot_log" 2>&1 &
boot_pid=$!

xcodegen generate
project=(-project RestoreLab.xcodeproj -scheme RestoreLab)
# A generic destination keeps the build from waiting on the booting
# simulator, and building only the host architecture halves the work.
xcodebuild "${project[@]}" -destination 'generic/platform=iOS Simulator' \
    ARCHS="$(uname -m)" ONLY_ACTIVE_ARCH=NO build-for-testing

if ! wait "$boot_pid"; then
    cat "$boot_log" >&2
    exit 1
fi
set -- "${project[@]}" -destination "platform=iOS Simulator,id=$device" \
    -parallel-testing-enabled NO ${selection[@]+"${selection[@]}"}
if [[ -n "${RESULT_BUNDLE_PATH:-}" ]]; then
    set -- "$@" -resultBundlePath "$RESULT_BUNDLE_PATH"
fi
xcodebuild "$@" test-without-building
