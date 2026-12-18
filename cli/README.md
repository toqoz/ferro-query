# Whit Build

Build a Rust library and its Swift or Kotlin bindings together. Use the
standalone `whit` binary with UniFFI 0.33, with or without Whit Query.

## First build

From the root of this checkout, install with Rust 1.91 or newer.

```sh
cargo install --locked --path cli
cd examples/catalog
whit build host --locked
```

The host command builds a dynamic library for the development machine. It
writes `lib/`, `swift/` and `kotlin/` under
`target/whit/whit-catalog/host/debug`. Cargo's target directory is respected.
The [Catalog checks](../examples/catalog/check.sh) compile native clients
and run them against that library.

Use `--manifest-path path/to/Cargo.toml` from another directory and
`-p package-name` for a virtual workspace. Pass `--release`, `--features`,
`--no-default-features`, `--all-features` or `--locked` as needed. The CLI
uses Cargo's reported artifact filenames, including custom `[lib].name`.

## Android

Install the Android NDK and set `ANDROID_NDK_HOME` or pass `--ndk`. For example,
to build for a phone and an x86 emulator from your library directory, run

```sh
rustup target add aarch64-linux-android x86_64-linux-android
whit build android --abi arm64-v8a,x86_64 --min-sdk 26 --release --out-dir build/whit
```

- Add `build/whit/kotlin` as a generated source root and `build/whit/jniLibs` as
  a JNI library root for that variant. Release libraries are stripped with
  the NDK after reading metadata. Sizes are reported per ABI.
- The defaults are `arm64-v8a` and API 26. `armeabi-v7a` and `x86` also have
  target mappings. Install each corresponding Rust target and NDK compiler.
- [Catalog's Gradle library](../examples/catalog/mobile/android/core/build.gradle.kts)
  runs the CLI for each variant and compiles the generated sources into an AAR.
  The host supplies JNA and compiles the pinned Kotlin adapter sources in
  the native module. See [the app setup](../examples/catalog/mobile) and the
  [direct application check](gradle/tests/android-app).

## iOS

Install the Apple targets and use Xcode on macOS for packaging.

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
whit build ios --release
whit build ios --target aarch64-apple-ios-sim --out-dir build/simulator
whit build ios --release --xcframework --out-dir build/distribution
```

The default target is an ARM64 device. A single-platform build writes a
static archive under `lib/` and bindings, headers and module maps under
`swift/`. The [Xcode build phase](../examples/catalog/mobile/ios/project.yml)
uses the active SDK, configuration and architectures. For a universal simulator
archive include both `aarch64-apple-ios-sim,x86_64-apple-ios`.

`--xcframework` packages the static device and simulator libraries and FFI
headers. It defaults to ARM64 on both. To include Intel simulators, install
`x86_64-apple-ios` and supply all three triples in one `--target` list.
Compile the generated Swift files beside the XCFramework in your app.
Xcode owns the app build, signing and distribution. Add the `WhitQuery`
and `WhitRestore` products of [Whit’s Swift package](../Package.swift) when
needed; generated Query models already import `WhitQuery` when available.

## Native build ownership and revision alignment

Use the native toolchain as the entry point for an app: Gradle/Android Studio
or Xcode. Whit Build owns Rust compilation, binding generation and native
artifacts; it does not invoke Gradle or Xcode to build the application. The
standalone CLI is also useful for host tests and distributing Rust artifacts.

To use the same unreleased Whit revision across languages, keep one pinned
checkout of Whit (for example a Git submodule at `vendor/whit`). Use ordinary
Cargo path dependencies from the component manifest, for example:

```toml
[dependencies]
whit-query = { path = "../vendor/whit/query/rust/whit-query" }
whit-query-uniffi = { path = "../vendor/whit/query/rust/whit-query-uniffi" }
```

Use that checkout for the [Gradle plugin and Kotlin adapter sources](gradle),
its `cliManifest`, and the local Swift package and Xcode build phase. With a
submodule the app repository pins Whit once, and `git submodule update --init` restores the
revision. Cargo still locks other Rust dependencies. This avoids discovering
Cargo's private checkout directories, copying adapter sources, or requiring a
second CLI version pin. The Gradle module or Xcode target declares adapter
sources or libraries and other native dependencies explicitly. The CLI does not manage
native package dependencies, signing, app build settings, or app-specific
checks.

For projects using Git dependencies rather than a shared checkout, install
or build the CLI and native adapters from the same revision explicitly. Whit
Build does not automatically select a CLI revision from `Cargo.lock`.

## Optional configuration

An ordinary UniFFI component needs no Whit metadata. Enable Query models
with `--query` or configure the component once in its Cargo manifest.

```toml
[package.metadata.whit]
query = true
# component = "inventory"  # Rust crate containing the Query declarations

[package.metadata.whit.android]
abis = ["arm64-v8a", "x86_64"]
min-sdk = 26

[package.metadata.whit.ios]
targets = ["aarch64-apple-ios-sim"]
```

CLI targets take precedence over these lists. In XCFramework mode a configured
target list must include a device and at least one simulator. Query generation
expects the default UniFFI package and type naming and one matching component.
Use `--no-query` for plain bindings or `--no-bindings` for a native library
without UniFFI. For an existing unstripped artifact, run
`whit query generate LIBRARY OUTPUT_DIRECTORY [--component CRATE]` to emit
only the Query models.

## Output contract

Use a **dedicated directory** for each concurrent build. By default each
package, platform and debug/release profile has a separate destination.
Different feature combinations in one profile share that destination unless
you pass separate `--out-dir` values.

Whit reads the compiled metadata of each requested target without loading
the library. A mismatch stops the build before replacing the last output.
Rebuild incompatible APIs into different directories. Generated files belong
to the CLI. Keep handwritten sources outside the directory. The hidden
`.whit-output.json` inventory identifies owned paths, and a sibling
`.<directory>.whit-lock` serializes access by rejecting concurrent writers.

Staging keeps compilation and generation failures out of IDE inputs.
Unchanged files retain their modification times. Stale generated files are
removed, and unknown files cause an error. Directory replacement uses two
renames with rollback. Consumers should wait for a successful command exit.
Reported sizes are library file sizes and deltas from the previous output.
They exclude the app, generated clients, packaging and download compression.
