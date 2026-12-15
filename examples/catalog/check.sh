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
if [[ "$(uname -s)" == Darwin ]]; then
    export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-14.0}"
fi
bash generate.sh "$gen" "$out"

if [[ "${FERRO_BENCH:-}" == 1 ]]; then
    cargo build --release --locked
    out="$target/release"
fi

case "${1:-both}" in
  swift|kotlin|both) ;;
  *) echo "Usage: bash check.sh [swift|kotlin|both]" >&2; exit 1 ;;
esac
if [[ "${1:-both}" != kotlin ]]; then
    swift_flags=(-swift-version 6)
    if [[ "${FERRO_BENCH:-}" == 1 ]]; then swift_flags+=(-O); fi
    if [[ "${FERRO_OBSERVATION:-}" == 1 ]]; then
        swift_flags+=(-D FERRO_OBSERVATION)
    fi
    swiftc "${swift_flags[@]}" "$gen/ferro_catalog.swift" "$gen/FerroModels.swift" swift/*.swift ../../adapters/swift/*.swift \
        -Xcc "-fmodule-map-file=$gen/ferro_catalogFFI.modulemap" \
        -L "$out" -lferro_catalog -Xlinker -rpath -Xlinker "$out" -o "$gen/check"
    for ((i=0; i<runs; i++)); do "$gen/check"; done
fi

if [[ "${1:-both}" != swift ]]; then
    : "${JNA_JAR:?Set JNA_JAR to the path of your JNA jar}"
    extra=(-jvm-target 17)
    if [[ -n "${COMPOSE_PLUGIN:-}" ]]; then
        : "${COMPOSE_CLASSPATH:?Set COMPOSE_CLASSPATH to the Compose JVM jars}"
        extra+=("-Xplugin=$COMPOSE_PLUGIN" "$gen/FerroCompose.kt" compose/*.kt ../../adapters/compose/*.kt)
    fi
    kotlinc "${extra[@]}" "$gen/uniffi/ferro_catalog/ferro_catalog.kt" "$gen/FerroModels.kt" kotlin/*.kt ../../adapters/kotlin/*.kt \
        -classpath "$JNA_JAR:${COROUTINES_JAR:?Set COROUTINES_JAR to kotlinx-coroutines-core-jvm}:${COMPOSE_CLASSPATH:-}" -include-runtime -d "$gen/check.jar"
    for ((i=0; i<runs; i++)); do
        java -Djna.library.path="$out" -cp "$gen/check.jar:$JNA_JAR:$COROUTINES_JAR:${COMPOSE_CLASSPATH:-}" MainKt
        if [[ -n "${COMPOSE_PLUGIN:-}" ]]; then
            java -Djava.awt.headless=true -Djna.library.path="$out" -cp "$gen/check.jar:$JNA_JAR:$COROUTINES_JAR:$COMPOSE_CLASSPATH" LifecycleCheckKt
        fi
    done
fi
