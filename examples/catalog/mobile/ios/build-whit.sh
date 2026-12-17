#!/usr/bin/env bash
set -euo pipefail
cd "${SRCROOT}/../.."

# Honor the caller's toolchain. Prepending Homebrew's bin directory can
# shadow the rustup proxies where the requested iOS targets were installed.
export PATH="$PATH:${CARGO_HOME:-$HOME/.cargo}/bin:/opt/homebrew/opt/rustup/bin:/usr/local/opt/rustup/bin:/opt/homebrew/bin:/usr/local/bin"
# The CLI and build scripts run on macOS. Let Rust select the SDK for each target.
unset SDKROOT CC CXX LD AR CFLAGS CXXFLAGS LDFLAGS MACOSX_DEPLOYMENT_TARGET
echo "Building with $(command -v cargo) and $(rustc --version)"
exec cargo run --locked --manifest-path ../../Cargo.toml -p whit-build -- \
    build xcode --locked --manifest-path "$PWD/Cargo.toml"
