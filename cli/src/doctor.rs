use crate::{Build, Platform, cargo::Project, platform, platform::Slice};
use anyhow::{Context, Result, ensure};
use camino::Utf8PathBuf;
use clap::{Args, ValueEnum};
use std::{env, fs, process::Command};

#[derive(Clone, Copy, ValueEnum)]
enum Destination {
    Host,
    Ios,
    Android,
}

#[derive(Args)]
pub struct Options {
    #[arg(default_value = "host")]
    destination: Destination,
    #[arg(long, default_value = "Cargo.toml")]
    manifest_path: Utf8PathBuf,
    #[arg(short, long)]
    package: Option<String>,
    #[arg(long)]
    locked: bool,
    #[arg(long, value_delimiter = ',')]
    abi: Vec<String>,
    #[arg(long)]
    ndk: Option<Utf8PathBuf>,
    #[arg(long)]
    min_sdk: Option<u32>,
    #[arg(long, value_delimiter = ',')]
    target: Vec<String>,
    #[arg(long)]
    xcframework: bool,
    #[arg(long)]
    release: bool,
}

pub fn check(options: Options) -> Result<()> {
    let args = Build {
        platform: match options.destination {
            Destination::Host => Platform::Host,
            Destination::Ios => Platform::Ios,
            Destination::Android => Platform::Android,
        },
        manifest_path: options.manifest_path,
        package: options.package,
        locked: options.locked,
        abi: options.abi,
        ndk: options.ndk,
        min_sdk: options.min_sdk,
        target: options.target,
        xcframework: options.xcframework,
        release: options.release,
        ..Build::default()
    };
    let project = Project::read(&args)?;
    println!("Component: {}", project.name);
    let slices = platform::plan(&args, &project.settings)?;
    let dir = project.manifest.parent().unwrap();
    for slice in &slices {
        let mut rustc = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
        rustc.current_dir(dir).args(["--print", "target-libdir"]);
        let target = match slice {
            Slice::Host => None,
            Slice::Apple(triple) => {
                let sdk = if triple == "aarch64-apple-ios" {
                    "iphoneos"
                } else {
                    "iphonesimulator"
                };
                probe(Command::new("xcrun").args(["--sdk", sdk, "--show-sdk-path"]))?;
                Some(triple.as_str())
            }
            Slice::Android { target, tools, .. } => {
                if args.release {
                    let strip = tools.join(format!("llvm-strip{}", env::consts::EXE_SUFFIX));
                    probe(Command::new(strip).arg("--version"))?;
                }
                Some(*target)
            }
        };
        if let Some(triple) = target {
            rustc.args(["--target", triple]);
        }
        let path = probe(&mut rustc)?;
        let installed = fs::read_dir(&path).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with("libstd-") && name.ends_with(".rlib")
            })
        });
        let hint = target.map_or_else(
            || "check the host Rust installation".to_owned(),
            |triple| format!("try rustup target add {triple}"),
        );
        ensure!(installed, "missing Rust standard library in {path}, {hint}");
        println!("{}: {path}", slice.label());
    }
    if args.xcframework {
        probe(Command::new("xcodebuild").arg("-version"))?;
    }
    Ok(())
}

fn probe(command: &mut Command) -> Result<String> {
    let result = command
        .output()
        .with_context(|| format!("running {command:?}"))?;
    ensure!(
        result.status.success(),
        "{command:?} failed: {}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    Ok(String::from_utf8(result.stdout)?.trim().to_owned())
}
