# Check a build environment

From the component directory, run one of the following commands.

```sh
whit doctor
whit doctor android --abi arm64-v8a,x86_64 --release
whit doctor ios --xcframework
```

Use --manifest-path and -p as for build. Doctor resolves Cargo metadata and
the same target plan as build. It checks the Rust standard library for each
requested target, NDK compiler paths, the release strip tool on Android,
Apple SDKs and xcodebuild for XCFrameworks. The first failing check exits
nonzero. No component is compiled and no generated directory is opened.

The probe uses RUSTC or rustc on PATH from the component directory. Cargo
compiler overrides in config files can select a different toolchain.
Linkability and UniFFI metadata require an actual build. When targets export
different interfaces, build prints up to eight differing metadata records,
with minus for the first target and plus for the other target.
