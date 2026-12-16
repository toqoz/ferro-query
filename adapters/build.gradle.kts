plugins {
    kotlin("jvm") version "2.2.21"
    kotlin("plugin.compose") version "2.2.21"
    `java-library`
    `maven-publish`
}

group = "dev.whit.query"
version = "0.1.0-SNAPSHOT"
repositories { mavenCentral(); google() }

kotlin {
    compilerOptions.jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17)
    sourceSets.main { kotlin.srcDirs("kotlin", "compose") }
}
java {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
    withSourcesJar()
}
tasks.withType<Jar>().configureEach {
    metaInf { from("../LICENSE-MIT", "../LICENSE-APACHE") }
}
dependencies {
    api("org.jetbrains.kotlinx:kotlinx-coroutines-core-jvm:1.10.2")
    compileOnly("androidx.lifecycle:lifecycle-common-jvm:2.9.2") { isTransitive = false }
    compileOnly("androidx.lifecycle:lifecycle-runtime-desktop:2.9.2") { isTransitive = false }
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
            pom {
                licenses {
                    listOf("MIT", "Apache-2.0").forEach { id ->
                        license {
                            name.set(id)
                            url.set("https://spdx.org/licenses/$id.html")
                            comments.set("MIT OR Apache-2.0, at your option.")
                        }
                    }
                }
            }
        }
    }
}

// Compile and run the examples against the public adapter API, including
// a headless Compose composition and real lifecycle state transitions.
val catalog = file("../examples/catalog")
val generated = layout.buildDirectory.dir("generated/whit_catalog")
val nativeDir = file(System.getenv("CARGO_TARGET_DIR") ?: "${catalog}/target").resolve("debug")
val generateCatalog by tasks.registering(Exec::class) {
    workingDir(catalog)
    commandLine("bash", "generate.sh", generated.get().asFile, nativeDir)
}
kotlin.sourceSets.test {
    kotlin.srcDirs(catalog.resolve("kotlin"), catalog.resolve("compose"), generated)
}
tasks.named("compileTestKotlin") { dependsOn(generateCatalog) }
configurations.testImplementation { extendsFrom(configurations.compileOnly.get()) }
dependencies {
    listOf(
        "org.jetbrains.androidx.lifecycle:lifecycle-runtime-compose-desktop:2.9.2",
        "androidx.collection:collection-jvm:1.5.0",
        "androidx.arch.core:core-common:2.2.0",
        "androidx.annotation:annotation-jvm:1.9.1",
        "org.jetbrains.kotlinx:atomicfu-jvm:0.27.0",
        "org.jetbrains.kotlinx:kotlinx-coroutines-swing:1.10.2",
        "net.java.dev.jna:jna:5.18.1"
    ).forEach { testImplementation(it) { isTransitive = false } }
}
listOf("MainKt", "LifecycleCheckKt").forEach { entry ->
    val runner = tasks.register<JavaExec>("run$entry") {
        dependsOn(tasks.testClasses)
        mainClass.set(entry)
        classpath = sourceSets.test.get().runtimeClasspath
        systemProperty("java.awt.headless", "true")
        systemProperty("jna.library.path", nativeDir.absolutePath)
    }
    tasks.check { dependsOn(runner) }
}
