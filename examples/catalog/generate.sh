#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
gen="${1:?Provide an output directory}"
out="${2:?Provide the Cargo debug directory}"
case "$(uname -s)" in
  Linux) extension=so ;;
  Darwin) extension=dylib ;;
  *) echo "Expected Linux or macOS" >&2; exit 1 ;;
esac
cargo build --locked --features bindgen
"$out/bindgen" generate --library "$out/libferro_catalog.$extension" \
    --language swift --language kotlin --out-dir "$gen" --no-format

cargo run --quiet --locked --manifest-path ../../Cargo.toml -p ferro-query-bindgen -- \
    "$out/libferro_catalog.$extension" "$gen"
