plugins {
    id("com.android.library")
    id("dev.whit.build")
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

whit {
    manifestPath.set(catalog.file("Cargo.toml"))
    cliManifest.set(repository.file("Cargo.toml"))
    locked.set(true)
}

dependencies {
    api(platform("androidx.compose:compose-bom:2025.09.00"))
    api("androidx.compose.foundation:foundation")
    api("androidx.lifecycle:lifecycle-runtime-compose:2.9.2")
    api("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.10.2")
    api("net.java.dev.jna:jna:5.18.1@aar")
}
