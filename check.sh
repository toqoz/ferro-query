#!/usr/bin/env bash
# Run from any directory. Set HOST_CHECKS=both to include the native clients.
set -euo pipefail
cd "$(dirname "$0")"
python3 -B tools/test_migrations.py
python3 tools/migrations.py sqlite/examples/upgrade/migrations
cargo run --locked -p whit-sqlite --example upgrade
for manifest in Cargo.toml examples/catalog/Cargo.toml examples/otlp/Cargo.toml; do
    cargo fmt --manifest-path "$manifest" --all -- --check
    cargo clippy --manifest-path "$manifest" --locked --workspace --all-targets --all-features -- -D warnings
    cargo test --manifest-path "$manifest" --locked --workspace
done
cargo test --locked -p whit-tracing --features inspect,ureq
cargo test --locked -p whit-sync --features tracing
cargo run --locked -p whit-build -- doctor --locked --manifest-path examples/catalog/Cargo.toml
python3 tools/test_build.py
if [[ -n "${HOST_CHECKS:-}" ]]; then
    bash examples/catalog/check.sh "$HOST_CHECKS"
fi
