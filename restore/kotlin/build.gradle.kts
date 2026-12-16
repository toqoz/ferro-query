plugins {
    kotlin("jvm") version "2.2.21"
    kotlin("plugin.compose") version "2.2.21"
    `java-library`
}

group = "dev.whit.restore"
version = "0.1.0-SNAPSHOT"
repositories { mavenCentral(); google() }

kotlin { compilerOptions.jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17) }
java {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
    withSourcesJar()
}
tasks.withType<Jar>().configureEach {
    metaInf { from("../../LICENSE-MIT", "../../LICENSE-APACHE") }
}

dependencies {
    // The host supplies Compose. Navigation 3 is only used by the integration check.
    compileOnly("org.jetbrains.compose.runtime:runtime-desktop:1.8.2") { isTransitive = false }
    compileOnly("org.jetbrains.compose.runtime:runtime-saveable-desktop:1.8.2") { isTransitive = false }
    testImplementation("junit:junit:4.13.2")
    testImplementation("androidx.navigation3:navigation3-runtime-desktop:1.0.0")
    testImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-core-jvm:1.10.2")
}
