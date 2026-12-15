#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
target="${CARGO_TARGET_DIR:-$PWD/target}"
out="$target/debug"
gen="$(mktemp -d)"
trap 'rm -rf "$gen"' EXIT
case "$(uname -s)" in
  Linux) extension=so ;;
  Darwin) extension=dylib ;;
  *) echo "Expected Linux or macOS" >&2; exit 1 ;;
esac

cargo build --locked --features bindgen
"$out/bindgen" generate --library "$out/libferro_catalog.$extension" \
    --language swift --language kotlin --out-dir "$gen" --no-format

case "${1:-both}" in
  swift|kotlin|both) ;;
  *) echo "Usage: bash check.sh [swift|kotlin|both]" >&2; exit 1 ;;
esac
if [[ "${1:-both}" != kotlin ]]; then
    swiftc "$gen/ferro_catalog.swift" swift/main.swift \
        -Xcc "-fmodule-map-file=$gen/ferro_catalogFFI.modulemap" \
        -L "$out" -lferro_catalog -Xlinker -rpath -Xlinker "$out" -o "$gen/check"
    "$gen/check"
fi

if [[ "${1:-both}" != swift ]]; then
    : "${JNA_JAR:?Set JNA_JAR to the path of your JNA jar}"
    kotlinc "$gen/uniffi/ferro_catalog/ferro_catalog.kt" kotlin/Main.kt \
        -classpath "$JNA_JAR" -include-runtime -d "$gen/check.jar"
    java -Djna.library.path="$out" -cp "$gen/check.jar:$JNA_JAR" MainKt
fi
