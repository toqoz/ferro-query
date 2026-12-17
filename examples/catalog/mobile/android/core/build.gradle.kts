plugins {
    id("com.android.library")
    kotlin("android")
    kotlin("plugin.compose")
}

val catalog = rootProject.layout.projectDirectory.dir("../..")
val repository = catalog.dir("../..")

// The manual comparison shares one Kotlin file with the JVM contract tests.
val manual by tasks.registering(Sync::class) {
    from(catalog.file("kotlin/ManualDirectory.kt"))
    into(layout.buildDirectory.dir("generated/manual"))
}
kotlin {
    compilerOptions.jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17)
    sourceSets.named("main") {
        kotlin.srcDirs(repository.dir("query/kotlin/src/main/kotlin/whit/query"), repository.dir("query/kotlin/src/main/compose/whit/query"), manual)
    }
}
android {
    namespace = "dev.whit.catalog.core"
    compileSdk = 36
    defaultConfig { minSdk = 26 }
    buildFeatures { compose = true }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

abstract class BuildWhit : Exec() {
    @get:OutputDirectory abstract val bindings: DirectoryProperty
    @get:OutputDirectory abstract val libraries: DirectoryProperty
}

val ndk = providers.environmentVariable("ANDROID_NDK_HOME")
    .orElse(androidComponents.sdkComponents.ndkDirectory.map { it.asFile.absolutePath })
val cargo = providers.environmentVariable("CARGO").orElse(
    file(System.getProperty("user.home") + "/.cargo/bin/cargo").takeIf { it.isFile }?.path ?: "cargo"
)
val abis = providers.gradleProperty("whitAbis")

androidComponents.onVariants { variant ->
    val output = layout.buildDirectory.dir("generated/whit/${variant.name}")
    val buildWhit = tasks.register<BuildWhit>("buildWhit${variant.name.replaceFirstChar { it.uppercase() }}") {
        // Cargo tracks dependencies, features, build scripts and incremental compilation.
        outputs.upToDateWhen { false }
        bindings.set(output.map { it.dir("kotlin") })
        libraries.set(output.map { it.dir("jniLibs") })
        workingDir(catalog)
        commandLine(cargo.get(), "run", "--locked", "--manifest-path", repository.file("Cargo.toml"),
            "-p", "whit-build", "--", "build", "android", "--locked", "--manifest-path", catalog.file("Cargo.toml"),
            "--out-dir", output.get().asFile, "--min-sdk", variant.minSdk.apiLevel, "--abi", abis.get())
        if (variant.buildType == "release") args("--release")
        argumentProviders.add(CommandLineArgumentProvider { listOf("--ndk", ndk.get()) })
    }
    // AGP 8 with the Kotlin Android plugin compiles Kotlin from generated Java roots.
    variant.sources.java!!.addGeneratedSourceDirectory(buildWhit, BuildWhit::bindings)
    variant.sources.jniLibs!!.addGeneratedSourceDirectory(buildWhit, BuildWhit::libraries)
}

dependencies {
    api(platform("androidx.compose:compose-bom:2025.09.00"))
    api("androidx.compose.foundation:foundation")
    api("androidx.lifecycle:lifecycle-runtime-compose:2.9.2")
    api("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.10.2")
    api("net.java.dev.jna:jna:5.18.1@aar")
}
