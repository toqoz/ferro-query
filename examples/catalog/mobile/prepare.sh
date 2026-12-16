#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
target="${CARGO_TARGET_DIR:-$PWD/target}"
[[ "$target" = /* ]] || target="$PWD/$target"
export CARGO_TARGET_DIR="$target"
generated="$PWD/mobile/generated/whit"
bash generate.sh "$generated" "$target/debug"
case "${1:-}" in
    ios)
        cargo rustc --locked --release --lib --target aarch64-apple-ios --crate-type staticlib
        cp "$target/aarch64-apple-ios/release/libwhit_catalog.a" "$generated/"
        (cd mobile/ios && xcodegen generate)
        ;;
    android)
        cp kotlin/ManualDirectory.kt "$generated/"
        cargo ndk -t arm64-v8a -p 26 -o "$generated/jniLibs" build --locked --release
        ;;
    *) echo "Usage: bash prepare.sh ios|android" >&2; exit 1 ;;
esac
