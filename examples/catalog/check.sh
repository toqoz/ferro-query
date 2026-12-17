#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
runs="${CHECK_RUNS:-1}"
[[ "$runs" =~ ^[1-9][0-9]*$ ]] || { echo "Expected a positive CHECK_RUNS" >&2; exit 1; }
gen="$(mktemp -d)"
trap 'rm -rf "$gen"' EXIT
out="$gen/bindings/lib"
if [[ "$(uname -s)" == Darwin ]]; then
    export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-14.0}"
fi
bash generate.sh "$gen/bindings"

# The standalone reader and the build's validated records must agree byte for byte.
cargo run --quiet --locked --manifest-path ../../Cargo.toml -p whit-build -- \
    query generate "$out"/libwhit_catalog.* "$gen/models"
cmp "$gen/models/WhitModels.swift" "$gen/bindings/swift/WhitModels.swift"
for file in WhitModels.kt WhitCompose.kt; do
    cmp "$gen/models/$file" "$gen/bindings/kotlin/$file"
done

case "${1:-both}" in
  swift|kotlin|both) ;;
  *) echo "Usage: bash check.sh [swift|kotlin|both]" >&2; exit 1 ;;
esac
if [[ "${1:-both}" != kotlin ]]; then
    swift_flags=(-swift-version 6)
    if [[ "${WHIT_BENCH:-}" == 1 ]]; then swift_flags+=(-O); fi
    if [[ "${WHIT_OBSERVATION:-}" == 1 ]]; then
        swift_flags+=(-D WHIT_OBSERVATION)
    fi
    swiftc "${swift_flags[@]}" "$gen/bindings/swift/whit_catalog.swift" "$gen/bindings/swift/WhitModels.swift" swift/*.swift ../../query/swift/*.swift \
        -Xcc "-fmodule-map-file=$gen/bindings/swift/whit_catalogFFI.modulemap" \
        -L "$out" -lwhit_catalog -Xlinker -rpath -Xlinker "$out" -o "$gen/check"
    for ((i=0; i<runs; i++)); do "$gen/check"; done
fi

if [[ "${1:-both}" != swift ]]; then
    : "${JNA_JAR:?Set JNA_JAR to the path of your JNA jar}"
    extra=(-jvm-target 17)
    if [[ -n "${COMPOSE_PLUGIN:-}" ]]; then
        : "${COMPOSE_CLASSPATH:?Set COMPOSE_CLASSPATH to the Compose JVM jars}"
        extra+=("-Xplugin=$COMPOSE_PLUGIN" "$gen/bindings/kotlin/WhitCompose.kt" compose/*.kt ../../query/kotlin/src/main/compose/whit/query/*.kt)
    fi
    kotlinc "${extra[@]}" "$gen/bindings/kotlin/uniffi/whit_catalog/whit_catalog.kt" "$gen/bindings/kotlin/WhitModels.kt" kotlin/*.kt ../../query/kotlin/src/main/kotlin/whit/query/*.kt \
        -classpath "$JNA_JAR:${COROUTINES_JAR:?Set COROUTINES_JAR to kotlinx-coroutines-core-jvm}:${COMPOSE_CLASSPATH:-}" -include-runtime -d "$gen/check.jar"
    for ((i=0; i<runs; i++)); do
        java -Djna.library.path="$out" -cp "$gen/check.jar:$JNA_JAR:$COROUTINES_JAR:${COMPOSE_CLASSPATH:-}" MainKt
        if [[ -n "${COMPOSE_PLUGIN:-}" ]]; then
            java -Djava.awt.headless=true -Djna.library.path="$out" -cp "$gen/check.jar:$JNA_JAR:$COROUTINES_JAR:$COMPOSE_CLASSPATH" LifecycleCheckKt
        fi
    done
fi
