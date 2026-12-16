#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
out="${1:?Provide an output directory}"
set --
if [[ "${WHIT_BENCH:-}" == 1 ]]; then set -- --release; fi
exec cargo run --quiet --locked --manifest-path ../../Cargo.toml -p whit-build -- \
    build host --locked --manifest-path "$PWD/Cargo.toml" --out-dir "$out" "$@"
