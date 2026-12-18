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
are native libraries, not generated files. For the existing Kotlin JVM builds
use Gradle composite builds in `settings.gradle.kts`:

```kotlin
includeBuild("../whit/query/kotlin")
includeBuild("../whit/restore/kotlin")
```

Declare the needed dependencies in the app or library:

```kotlin
dependencies {
    implementation("dev.whit.query:whit-query:0.1.0-SNAPSHOT")
    implementation("dev.whit.restore:whit-restore:0.1.0-SNAPSHOT")
}
```

Use `api` in a library when its public bindings expose Query types. The
composite builds compile the JVM adapters with their own Kotlin compiler;
the host provides JNA, Compose and lifecycle dependencies.

If the app uses a different Gradle or Kotlin version from the standalone
adapter builds, it can compile the exact same sources directly using the
native Kotlin source-set API instead (see the [AGP 9 app check](tests/android-app/build.gradle.kts)).
Neither method copies sources into the project. Do not use both together.

See [Catalog](../../examples/catalog/mobile/android/core/build.gradle.kts)
for a complete library and its consumer. For revision alignment, use the
same pinned checkout for the Rust path dependencies, Gradle included
builds and `cliManifest` as described in [Whit Build](../README.md#native-build-ownership-and-revision-alignment).
