#!/usr/bin/env bash
set -euo pipefail
cd "${SRCROOT}/../.."

targets=()
for arch in $ARCHS; do
    case "$PLATFORM_NAME-$arch" in
        iphoneos-arm64) targets+=(aarch64-apple-ios) ;;
        iphonesimulator-arm64) targets+=(aarch64-apple-ios-sim) ;;
        iphonesimulator-x86_64) targets+=(x86_64-apple-ios) ;;
        *) echo "Unsupported iOS build: $PLATFORM_NAME $arch" >&2; exit 1 ;;
    esac
done
args=(--target "$(IFS=,; echo "${targets[*]}")" --out-dir "$DERIVED_FILE_DIR/whit")
if [[ "$CONFIGURATION" == Release ]]; then args+=(--release); fi

# Honor the caller's toolchain. Prepending Homebrew's bin directory can
# shadow the rustup proxies where the requested iOS targets were installed.
export PATH="$PATH:${CARGO_HOME:-$HOME/.cargo}/bin:/opt/homebrew/opt/rustup/bin:/usr/local/opt/rustup/bin:/opt/homebrew/bin:/usr/local/bin"
# The CLI and build scripts run on macOS. Let Rust select the SDK for each target.
unset SDKROOT CC CXX LD AR CFLAGS CXXFLAGS LDFLAGS MACOSX_DEPLOYMENT_TARGET
echo "Building with $(command -v cargo) and $(rustc --version)"
exec cargo run --locked --manifest-path ../../Cargo.toml -p whit-build -- \
    build ios --locked --manifest-path "$PWD/Cargo.toml" "${args[@]}"
