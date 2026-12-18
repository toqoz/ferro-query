# Mobile catalog

The two app targets use the same Rust session with 10,000 in-memory records. They start near ID 100500, fetch windows of 250 rows and shift within 15 rows of an edge. Search, open a row, rename it, or simulate synchronization with **Sync +10**. Relaunching resets the fixture. These are device samples, separate from the desktop checks.

On a subsequent launch the apps can display up to 40 cached IDs from the initial public fixture while the session opens. Labels are reconstructed from the IDs. Search strings and edited names stay out of this cache. The sample uses a single demo account. Applications with multiple accounts must scope the cache and the model to their session.

## Build

Run these commands in this directory. Both IDEs run [Whit Build](../../../cli)
from the repository on every build. Cargo checks for Rust changes. The CLI generates
bindings from the requested target and updates changed files only. Debug and release
builds use separate output directories.

### iOS

Use a Mac with Xcode 16 or later and XcodeGen. Install the device target and the
simulator targets you intend to build. This example uses iOS 18 or later.

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
(cd ios && xcodegen generate)
open ios/Catalog.xcodeproj
```

Select a simulator or configure a signing team for a physical device, then press
Run. The [build phase](ios/project.yml) runs `whit build xcode --locked` from the
component directory. The `WHIT_CARGO` build setting defaults to `cargo` on
PATH. If Xcode was launched from Finder or Dock and Cargo is not on PATH,
the phase also checks `${CARGO_HOME:-$HOME/.cargo}/bin/cargo`. For a custom
installation, set `WHIT_CARGO` to the absolute path of the desired Cargo
executable. Whit reads `PLATFORM_NAME`, `ARCHS` and `CONFIGURATION`
and writes to `$DERIVED_FILE_DIR/whit` unless `--out-dir` is set. Release uses
Cargo release mode. For custom configurations, pass `--release` when appropriate.
The project uses the local `WhitQuery` and `WhitRestore` Swift package
products; no adapter source files are copied. Register generated Swift
sources, headers, module map and linker flags in the [project](ios/project.yml).
The sample disables script sandboxing for this target so Cargo can read the workspace and use its caches.
Rerun XcodeGen when the project specification or list of Swift sources changes.

For a simulator build from the command line after project generation:

```sh
xcodebuild -project ios/Catalog.xcodeproj -scheme Catalog -configuration Debug \
  -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' \
  ARCHS="$(uname -m)" CODE_SIGNING_ALLOWED=NO build
```

### Android

Use JDK 17 or 21, Gradle 8.14.3, Android SDK 36 and the NDK. Set
`ANDROID_NDK_HOME` to your NDK root or install the NDK selected by the Android
Gradle plugin. Open `android` in Android Studio and press Run after installing
the Rust targets. Gradle runs Whit Build without a separate preparation step.

```sh
rustup target add aarch64-linux-android x86_64-linux-android
gradle -p android :assembleDebug :core:assembleRelease
```

For a single ABI, add `-PwhitAbis=arm64-v8a` or `-PwhitAbis=x86_64`. The app
depends on [the core module](android/core/build.gradle.kts). Its release AAR
in `android/core/build/outputs/aar/core-release.aar` contains the matching native
libraries, compiled Kotlin bindings, Query models, Query adapters and manual
comparison. The application compiles Restore from the same checkout. Both
compile the adapter sources directly using their Kotlin and Compose toolchain;
no source copying or unpublished adapter dependency is required. Consumers
of the raw AAR must supply the module's declared external dependencies,
including the JNA Android AAR. The debug APK is for functional checks.
Profile an optimized build signed locally.

## Try Android restoration

The optional Android example uses [Whit Restore](../../../restore/kotlin)
with an ordinary Compose dialog. Launch a fresh task with the opt-in flag.

```sh
adb shell am start -S -n dev.whit.catalog/.MainActivity --ez restore true
```

Open an original product and edit its name without submitting. Press Home,
then run `adb shell am kill dev.whit.catalog`. Return via Recents. The saved
dialog can reopen once the Rust session connects, even when the list has not
loaded the product yet. Dismiss it and open it again to start a fresh edit.
Use sample text only. This mode saves the visit and the name using Android
saved instance state. A force stop or removing the task can clear that state.
Rows created by **Sync +10** disappear when the fixture resets.

Tap **New post**, type a message and repeat the same Home, kill and return
sequence. The unsent text should reappear. **Send & new** simulates a
successful send and opens a blank post in place. **Discard** closes the
editor. Opening **New post** again should also start empty. The demo sends
nothing over the network.

## Compare the list drivers

The default launch uses the generated directory query. Relaunch with the Xcode scheme argument `-manual` or an Android intent extra to compare the direct UniFFI implementation.

```sh
adb shell am start -S -n dev.whit.catalog/.MainActivity --ez manual true
```

The [Swift](../swift/ManualDirectory.swift) and [Kotlin](../kotlin/ManualDirectory.kt) baselines own their pagination and refresh decisions. They use the same native list, detail query, write commands and bounded Rust reader. Only the list path changes. Both implementations are linked in the sample, so compare binary size in separate builds if that matters.

## Device checklist

- On first display, scroll until a row is partly clipped. Record its ID and offset, sync ten rows, and compare both values after settling. Repeat while scrolling and at the head.
- Open a row and rename it. Verify the new label in the list. Search for the new name and clear the filter. Rapidly alternate filters and check for stale rows.
- Scroll forward and back through 10,000 rows. Repeat after backgrounding the app. Check observer counts after disposal and record the change in edge waits.
- Use Instruments or Perfetto to record cold launch, input-to-display, p95 and p99 frame durations, memory high-water mark and time spent crossing the native boundary. Use the same device and fixture across runs. Record device, OS and build profile.

The [host comparison](../README.md) compares direct and generated calls without a UI. It cannot measure layout, animation, device memory or binary size deltas between complete applications.
