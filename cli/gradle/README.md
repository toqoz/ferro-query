# Whit for Android

Apply the plugin to an Android application or library module. The mobile
workflow covers the existing AGP 8.12.3/Kotlin Android library and a direct
AGP 9.5.1/built-in Kotlin application. In the Android project's
`settings.gradle.kts`, add the Whit checkout to `pluginManagement`.

```kotlin
pluginManagement {
    includeBuild("../whit/cli/gradle")
    repositories { google(); mavenCentral(); gradlePluginPortal() }
}
```

In the module's `build.gradle.kts` (AGP 9 with built-in Kotlin):

```kotlin
plugins {
    id("com.android.application")
    id("dev.whit.build")
}

whit {
    manifestPath.set(rootProject.layout.projectDirectory.file("../core/Cargo.toml"))
    cliManifest.set(rootProject.layout.projectDirectory.file("../whit/Cargo.toml"))
    locked.set(true)
}
```

For a library use `com.android.library` instead. On AGP 8 also apply the
Kotlin Android plugin. The default manifest is the module's `Cargo.toml`. Use `executable.set("/path/to/whit")`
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
Install the matching Rust targets. Then build or run the application
normally in Android Studio, or run `./gradlew assembleDebug`. Whit does not
wrap Gradle.

## Runtime dependencies

The plugin registers only generated Kotlin and JNI outputs. Query and Restore
are native adapter sources, not generated files. Until Android runtime
artifacts are published, compile the pinned Kotlin sources as part of the
module that uses them. This uses the app's Kotlin and Compose toolchain and
does not introduce a dependency on unpublished artifacts.

For AGP 9 with built-in Kotlin:

```kotlin
val whitRepository = rootProject.layout.projectDirectory.dir("../whit")

android.sourceSets.named("main") {
    kotlin.directories += listOf(
        whitRepository.dir("query/kotlin/src/main/kotlin").asFile.absolutePath,
        whitRepository.dir("query/kotlin/src/main/compose").asFile.absolutePath,
        whitRepository.dir("restore/kotlin/src/main/kotlin").asFile.absolutePath,
    )
}
```

On AGP 8 with the external Kotlin Android plugin, use
`kotlin.sourceSets.named("main") { kotlin.srcDirs(...) }` with the same
directories. Include only the adapters the module needs. Declare the
matching JNA, Compose, lifecycle and coroutine dependencies. If distributing
a raw AAR, compile the required adapters into the library module so
consumers do not need to resolve an unpublished Whit adapter artifact.

See [Catalog](../../examples/catalog/mobile/android/core/build.gradle.kts)
for library integration and [the AGP 9 application check](tests/android-app/build.gradle.kts)
for direct integration. Neither copies adapter sources into the project.
Use the same pinned checkout for Rust path dependencies, adapter sources,
the Gradle plugin and `cliManifest` as described in
[Whit Build](../README.md#native-build-ownership-and-revision-alignment).
