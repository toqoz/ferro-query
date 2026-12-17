package dev.whit

import com.android.build.api.variant.LibraryAndroidComponentsExtension
import org.gradle.api.Plugin
import org.gradle.api.Project
import org.gradle.api.file.DirectoryProperty
import org.gradle.api.file.RegularFileProperty
import org.gradle.api.provider.Property
import org.gradle.api.tasks.Exec
import org.gradle.api.tasks.OutputDirectory
import org.gradle.process.CommandLineArgumentProvider
import java.io.File

abstract class WhitExtension {
    abstract val manifestPath: RegularFileProperty
    abstract val abis: Property<String>
    abstract val locked: Property<Boolean>
    abstract val executable: Property<String>
    abstract val cliManifest: RegularFileProperty
}

abstract class BuildWhit : Exec() {
    @get:OutputDirectory abstract val bindings: DirectoryProperty
    @get:OutputDirectory abstract val libraries: DirectoryProperty
}

class WhitPlugin : Plugin<Project> {
    override fun apply(project: Project) {
        val options = project.extensions.create("whit", WhitExtension::class.java)
        val providers = project.providers
        // AGP's IDE_BUILD_TARGET_ABI is a comma-separated device preference list.
        val deviceAbis = providers.gradleProperty("android.injected.build.abi")
        options.manifestPath.convention(project.layout.projectDirectory.file("Cargo.toml"))
        options.abis.convention(providers.gradleProperty("whitAbis"))
        options.locked.convention(false)
        options.executable.convention("whit")

        project.pluginManager.withPlugin("com.android.library") {
            val components = project.extensions.getByType(LibraryAndroidComponentsExtension::class.java)
            val ndkPath = providers.environmentVariable("ANDROID_NDK_HOME")
                .orElse(providers.environmentVariable("ANDROID_NDK_ROOT"))
                .orElse(components.sdkComponents.ndkDirectory.map { it.asFile.absolutePath })
            val cargoPath = providers.environmentVariable("CARGO").orElse(
                File(System.getProperty("user.home"), ".cargo/bin/cargo").takeIf { it.isFile }?.path ?: "cargo"
            )
            components.onVariants(components.selector().all()) { variant ->
                val output = project.layout.buildDirectory.dir("generated/whit/${variant.name}")
                val name = "buildWhit" + variant.name.replaceFirstChar { it.uppercase() }
                val task = project.tasks.register(name, BuildWhit::class.java) {
                    // Cargo owns the dependency graph, including build scripts.
                    outputs.upToDateWhen { false }
                    bindings.set(output.map { it.dir("kotlin") })
                    libraries.set(output.map { it.dir("jniLibs") })
                    val manifest = options.manifestPath.get().asFile
                    workingDir(manifest.parentFile)
                    val cli = options.cliManifest.orNull
                    if (cli == null) {
                        commandLine(options.executable.get())
                    } else {
                        commandLine(cargoPath.get(), "run", "--locked", "--manifest-path",
                            cli.asFile, "-p", "whit-build", "--")
                    }
                    args("build", "android", "--manifest-path", manifest,
                        "--out-dir", output.get().asFile, "--min-sdk", variant.minSdk.apiLevel)
                    if (options.locked.get()) args("--locked")
                    options.abis.orNull?.let { configured ->
                        val requested = if (variant.buildType == "debug") deviceAbis.orNull else null
                        args("--abi", selectAbis(configured, requested))
                    }
                    if (variant.buildType == "release") args("--release")
                    argumentProviders.add(CommandLineArgumentProvider { listOf("--ndk", ndkPath.get()) })
                }
                // AGP 8 with Kotlin Android compiles Kotlin from generated Java roots.
                variant.sources.java!!.addGeneratedSourceDirectory(task, BuildWhit::bindings)
                variant.sources.jniLibs!!.addGeneratedSourceDirectory(task, BuildWhit::libraries)
            }
        }
    }
}

// Never add a target or guess the manifest's defaults. Keep all matching
// architectures when Studio supplies several, in the project's original order.
private fun selectAbis(configured: String, requested: String?): String {
    if (requested.isNullOrBlank()) return configured
    val targets = requested.split(',').map { it.trim() }
    val matches = configured.split(',').filter { it in targets }
    return if (matches.isEmpty()) configured else matches.joinToString(",")
}
