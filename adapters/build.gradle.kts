plugins {
    kotlin("jvm") version "2.2.21"
    kotlin("plugin.compose") version "2.2.21"
    `java-library`
    `maven-publish`
}

group = "dev.ferro.query"
version = "0.1.0-SNAPSHOT"
repositories { mavenCentral() }

kotlin {
    compilerOptions.jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17)
    sourceSets.main { kotlin.srcDirs("kotlin", "compose") }
}
java {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
    withSourcesJar()
}
dependencies {
    api("org.jetbrains.kotlinx:kotlinx-coroutines-core-jvm:1.10.2")
    // The host provides the matching Compose runtime and foundation.
    listOf("runtime:runtime", "runtime:runtime-saveable", "foundation:foundation",
           "foundation:foundation-layout", "ui:ui", "ui:ui-unit", "ui:ui-geometry").forEach {
        compileOnly("org.jetbrains.compose.$it-desktop:1.8.2") { isTransitive = false }
    }
}

publishing {
    publications {
        create<MavenPublication>("jvm") {
            from(components["java"])
        }
    }
}
