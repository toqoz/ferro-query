#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
set --
if [[ "$(uname -s)" == Darwin ]]; then
    export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-14.0}"
elif command -v ld.lld >/dev/null; then
    # The Swift 6.2 Linux Observation runtime fails to link with GNU ld.
    set -- -use-ld=lld
fi
swiftc "$@" -swift-version 6 -parse-as-library Sources/RestoreLab/{Catalog,Restoration}.swift \
    Tests/Checks.swift -o "$out/checks"
"$out/checks"
