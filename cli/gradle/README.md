# Whit for Android library modules

Use Gradle 8.14.3, AGP 8.12.3, Kotlin Android and an installed Whit CLI.
In the Android project's settings.gradle.kts, add the checkout to pluginManagement.

```kotlin
pluginManagement {
    includeBuild("../whit/cli/gradle")
    repositories { google(); mavenCentral(); gradlePluginPortal() }
}
```

In the library module's build.gradle.kts:

```kotlin
plugins {
    id("com.android.library")
    kotlin("android")
    id("dev.whit.build")
}

whit {
    manifestPath.set(layout.projectDirectory.file("../core/Cargo.toml"))
}
```

The default manifest is the module's Cargo.toml. Use `executable.set("/path/to/whit")`
if Android Studio has a different PATH. To build the CLI from source, set
`cliManifest` to the Whit workspace manifest as in Catalog. Set `locked.set(true)`
to require an up-to-date component lockfile.

Each variant passes its minSdk, uses a separate generated directory and registers
Kotlin and JNI roots. The release build type adds --release. Set `abis.set("arm64-v8a,x86_64")`
or -PwhitAbis=arm64-v8a,x86_64 to override Cargo metadata. Keep app ABI filters
in sync.

For the `debug` build type, when Android Studio supplies target ABIs via
`android.injected.build.abi`, Whit builds the intersection with the Gradle
ABI list. With no matching ABI, no device hint or no Gradle list, normal
selection applies. A device-specific debug build can omit other architectures.
Run a regular Gradle build without the hint to restore all configured ABIs.
Release and custom build types ignore the hint.

NDK lookup checks ANDROID_NDK_HOME, ANDROID_NDK_ROOT, then AGP.
Install the matching Rust targets. The host supplies JNA and any Query adapters
and Compose dependencies. See [Catalog](../../examples/catalog/mobile/android/core/build.gradle.kts)
for a complete library built by the mobile workflow.
