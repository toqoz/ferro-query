#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
runs="${CHECK_RUNS:-1}"
[[ "$runs" =~ ^[1-9][0-9]*$ ]] || { echo "Expected a positive CHECK_RUNS" >&2; exit 1; }
target="${CARGO_TARGET_DIR:-$PWD/target}"
[[ "$target" = /* ]] || target="$PWD/$target"
out="$target/debug"
gen="$(mktemp -d)"
trap 'rm -rf "$gen"' EXIT
case "$(uname -s)" in
  Linux) extension=so ;;
  Darwin) extension=dylib; export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-14.0}" ;;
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
    swiftc -swift-version 6 "$gen/ferro_catalog.swift" swift/*.swift ../../adapters/swift/*.swift \
        -Xcc "-fmodule-map-file=$gen/ferro_catalogFFI.modulemap" \
        -L "$out" -lferro_catalog -Xlinker -rpath -Xlinker "$out" -o "$gen/check"
    for ((i=0; i<runs; i++)); do "$gen/check"; done
fi

if [[ "${1:-both}" != swift ]]; then
    : "${JNA_JAR:?Set JNA_JAR to the path of your JNA jar}"
    extra=()
    if [[ -n "${COMPOSE_PLUGIN:-}" ]]; then
        : "${COMPOSE_CLASSPATH:?Set COMPOSE_CLASSPATH to the Compose JVM jars}"
        extra+=("-Xplugin=$COMPOSE_PLUGIN" compose/*.kt ../../adapters/compose/*.kt)
    fi
    kotlinc -jvm-target 17 "${extra[@]}" "$gen/uniffi/ferro_catalog/ferro_catalog.kt" kotlin/*.kt ../../adapters/kotlin/*.kt \
        -classpath "$JNA_JAR:${COROUTINES_JAR:?Set COROUTINES_JAR to kotlinx-coroutines-core-jvm}:${COMPOSE_CLASSPATH:-}" -include-runtime -d "$gen/check.jar"
    for ((i=0; i<runs; i++)); do
        java -Djna.library.path="$out" -cp "$gen/check.jar:$JNA_JAR:$COROUTINES_JAR" MainKt
    done
fi
