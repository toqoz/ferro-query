//! Build each native slice first. Only publish bindings after all interfaces agree.
mod bindings;
mod cargo;
mod doctor;
mod output;
mod platform;
mod xcode;

use anyhow::{Context, Result, ensure};
use camino::Utf8PathBuf;
use clap::{Args, Parser, Subcommand, ValueEnum};
use output::Output;
use serde::Deserialize;

#[derive(Parser)]
#[command(name = "whit", version, about = "Build Rust libraries for native apps")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Build native libraries and generate matching bindings.
    Build(Build),
    /// Check the component and toolchain without compiling or publishing.
    Doctor(doctor::Options),
    /// Generate Whit Query models independently of the native build.
    #[command(subcommand)]
    Query(Query),
}

#[derive(Subcommand)]
enum Query {
    /// Read an unstripped UniFFI library and emit Swift and Kotlin models.
    Generate {
        library: Utf8PathBuf,
        /// Dedicated output directory.
        out_dir: Utf8PathBuf,
        /// Select a Rust crate when the library contains multiple Whit components.
        #[arg(long)]
        component: Option<String>,
    },
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Platform {
    #[default]
    Host,
    Ios,
    /// Build for the active Xcode iOS destination in a Run Script phase.
    Xcode,
    Android,
}

#[derive(Args, Default)]
struct Build {
    platform: Platform,
    /// Cargo manifest of the component or its workspace.
    #[arg(long, default_value = "Cargo.toml")]
    manifest_path: Utf8PathBuf,
    /// Select a workspace package by name.
    #[arg(short, long)]
    package: Option<String>,
    /// Dedicated directory. Defaults to target/whit/<crate>/<platform>/<profile>.
    #[arg(long)]
    out_dir: Option<Utf8PathBuf>,
    #[arg(long)]
    release: bool,
    /// Fail if Cargo would update the lock file.
    #[arg(long)]
    locked: bool,
    #[arg(
        short = 'F',
        long,
        value_delimiter = ',',
        conflicts_with = "all_features"
    )]
    features: Vec<String>,
    #[arg(long)]
    all_features: bool,
    #[arg(long, conflicts_with = "all_features")]
    no_default_features: bool,
    /// Generate Whit Query models alongside UniFFI bindings.
    #[arg(long, conflicts_with_all = ["no_query", "no_bindings"])]
    query: bool,
    /// Skip Whit Query models even when enabled in the manifest.
    #[arg(long)]
    no_query: bool,
    /// Only build native binaries, for a library without UniFFI.
    #[arg(long)]
    no_bindings: bool,
    /// Android ABIs, for example arm64-v8a,x86_64.
    #[arg(long, value_delimiter = ',')]
    abi: Vec<String>,
    /// Android API level (default 26).
    #[arg(long)]
    min_sdk: Option<u32>,
    /// Android NDK root. Defaults to ANDROID_NDK_HOME or ANDROID_NDK_ROOT.
    #[arg(long)]
    ndk: Option<Utf8PathBuf>,
    /// Apple triples, for example aarch64-apple-ios-sim.
    #[arg(long, value_delimiter = ',')]
    target: Vec<String>,
    /// Package iOS device and simulator slices with xcodebuild.
    #[arg(long)]
    xcframework: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
struct Settings {
    query: bool,
    component: Option<String>,
    android: Android,
    ios: Ios,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
struct Android {
    abis: Vec<String>,
    min_sdk: Option<u32>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Ios {
    targets: Vec<String>,
}

fn build(mut args: Build) -> Result<()> {
    if args.platform == Platform::Xcode {
        xcode::configure(&mut args, |key| std::env::var(key).ok())?;
    }
    let project = cargo::Project::read(&args)?;
    let config = &project.settings;
    let slices = platform::plan(&args, config)?;
    let target = args.out_dir.clone().unwrap_or_else(|| {
        project
            .target_dir
            .join("whit")
            .join(&project.name)
            .join(args.platform.to_possible_value().unwrap().get_name())
            .join(if args.release { "release" } else { "debug" })
    });
    let output = Output::new(&target)?;
    let root = output.workspace();
    let mut libraries = vec![];
    for slice in &slices {
        let path = project
            .compile(&args, slice, root)
            .with_context(|| format!("building {}", slice.label()))?;
        libraries.push(path);
    }
    if !args.no_bindings {
        let query = (config.query || args.query) && !args.no_query;
        bindings::generate(&project, args.platform, &libraries, output.dir(), query)?;
    }
    platform::package(&args, &slices, &libraries, output.dir(), root)?;
    output.publish()?;
    println!("Built {} in {target}", project.name);
    Ok(())
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Build(args) => build(args),
        Command::Doctor(args) => doctor::check(args),
        Command::Query(Query::Generate {
            library,
            out_dir,
            component,
        }) => {
            ensure!(library.is_file(), "library not found: {library}");
            let output = Output::new(&out_dir)?;
            // Apply uniffi.toml from the workspace in the current directory.
            let roots = cargo::workspace_roots();
            let config = |name: &str| roots.get(name).map(|root| root.join("uniffi.toml"));
            whit_query_bindgen::generate(&library, output.dir(), component.as_deref(), &config)?;
            output.publish()
        }
    }
}
