plugins {
    id("com.android.application") version "9.5.1"
    id("org.jetbrains.kotlin.plugin.compose") version "2.4.21"
    id("dev.whit.build")
}

val repository = layout.projectDirectory.dir("../../../..")
android {
    namespace = "dev.whit.direct"
    compileSdk = 36
    defaultConfig {
        applicationId = "dev.whit.direct"
        minSdk = 26
        targetSdk = 36
        ndk { abiFilters += "x86_64" }
    }
    buildFeatures { compose = true }
    // Compile the pinned runtime sources with the app's Kotlin/Compose toolchain.
    sourceSets.named("main") {
        kotlin.directories += listOf(
            repository.dir("query/kotlin/src/main/kotlin").asFile.absolutePath,
            repository.dir("query/kotlin/src/main/compose").asFile.absolutePath,
            repository.dir("restore/kotlin/src/main/kotlin").asFile.absolutePath,
        )
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}
kotlin {
    compilerOptions.jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17)
}
whit {
    manifestPath.set(repository.file("examples/catalog/Cargo.toml"))
    cliManifest.set(repository.file("Cargo.toml"))
    abis.set("x86_64")
    locked.set(true)
}
dependencies {
    implementation(platform("androidx.compose:compose-bom:2025.09.00"))
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.9.2")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.10.2")
    implementation("net.java.dev.jna:jna:5.18.1@aar")
}
