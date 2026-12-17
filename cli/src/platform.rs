use crate::{Build, Platform, Settings};
use anyhow::{Context, Result, bail, ensure};
use camino::{Utf8Path, Utf8PathBuf};
use std::{collections::HashSet, env, fs, process::Command};

pub(crate) enum Slice {
    Host,
    Apple(String),
    Android {
        abi: String,
        target: &'static str,
        compiler: Utf8PathBuf,
        tools: Utf8PathBuf,
    },
}

impl Slice {
    pub fn label(&self) -> &str {
        match self {
            Self::Host => "host",
            Self::Apple(target) => target,
            Self::Android { abi, .. } => abi,
        }
    }

    pub fn extension(&self) -> &'static str {
        match self {
            Self::Host => env::consts::DLL_EXTENSION,
            Self::Apple(_) => "a",
            Self::Android { .. } => "so",
        }
    }

    pub fn configure(&self, cargo: &mut Command) {
        match self {
            Self::Host => {
                // Ignore project-level build.target and CARGO_BUILD_TARGET.
                cargo.args(["--target", "host-tuple"]);
            }
            Self::Apple(target) => {
                cargo.arg("--target").arg(target);
            }
            Self::Android {
                target,
                compiler,
                tools,
                ..
            } => {
                let suffix = target.replace('-', "_");
                let clang = compiler.with_extension(if cfg!(windows) { "cmd" } else { "" });
                let clangxx = format!("{compiler}++{}", if cfg!(windows) { ".cmd" } else { "" });
                cargo
                    .arg("--target")
                    .arg(target)
                    .env(
                        format!("CARGO_TARGET_{}_LINKER", suffix.to_uppercase()),
                        &clang,
                    )
                    .env(format!("CC_{suffix}"), &clang)
                    .env(format!("CXX_{suffix}"), clangxx)
                    .env(format!("AR_{suffix}"), tools.join(executable("llvm-ar")));
            }
        }
    }
}

fn executable(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}

fn ndk_tools(args: &Build) -> Result<Utf8PathBuf> {
    let root = args
        .ndk
        .clone()
        .or_else(|| env::var("ANDROID_NDK_HOME").ok().map(Into::into))
        .or_else(|| env::var("ANDROID_NDK_ROOT").ok().map(Into::into))
        .context("set ANDROID_NDK_HOME or pass --ndk /path/to/ndk")?;
    let host = match env::consts::OS {
        "linux" => "linux-x86_64",
        "macos" => "darwin-x86_64",
        "windows" => "windows-x86_64",
        other => bail!("unsupported NDK host {other}"),
    };
    let bin = root.join("toolchains/llvm/prebuilt").join(host).join("bin");
    bin.canonicalize_utf8()
        .with_context(|| format!("missing NDK tool directory {bin}"))
}

fn android(abi: &str) -> Result<(&'static str, &'static str)> {
    Ok(match abi {
        "arm64-v8a" => ("aarch64-linux-android", "aarch64-linux-android"),
        "armeabi-v7a" => ("armv7-linux-androideabi", "armv7a-linux-androideabi"),
        "x86" => ("i686-linux-android", "i686-linux-android"),
        "x86_64" => ("x86_64-linux-android", "x86_64-linux-android"),
        _ => bail!("unsupported Android ABI: {abi}"),
    })
}

const DEVICE: &str = "aarch64-apple-ios";
const SIM: &str = "aarch64-apple-ios-sim";
const INTEL_SIM: &str = "x86_64-apple-ios";

pub fn plan(args: &Build, config: &Settings) -> Result<Vec<Slice>> {
    ensure!(
        args.platform == Platform::Android
            || (args.abi.is_empty() && args.min_sdk.is_none() && args.ndk.is_none()),
        "--abi, --min-sdk and --ndk require 'whit build android'"
    );
    ensure!(
        args.platform == Platform::Ios || (args.target.is_empty() && !args.xcframework),
        "--target and --xcframework require 'whit build ios'"
    );
    let mut unique = HashSet::new();
    match args.platform {
        Platform::Host => Ok(vec![Slice::Host]),
        Platform::Xcode => unreachable!("Xcode resolves to iOS before planning"),
        Platform::Ios => {
            let mut targets = if args.target.is_empty() {
                config.ios.targets.clone()
            } else {
                args.target.clone()
            };
            if targets.is_empty() {
                targets.push(DEVICE.into());
                if args.xcframework {
                    targets.push(SIM.into());
                }
            }
            for target in &targets {
                ensure!(
                    matches!(target.as_str(), DEVICE | SIM | INTEL_SIM),
                    "unsupported iOS target: {target}"
                );
                ensure!(unique.insert(target.clone()), "duplicate target: {target}");
            }
            let device = targets.iter().any(|t| t == DEVICE);
            if args.xcframework {
                ensure!(
                    device && targets.len() > 1,
                    "--xcframework requires device and simulator targets"
                );
            } else {
                ensure!(
                    !device || targets.len() == 1,
                    "use --xcframework to combine iOS device and simulator libraries"
                );
            }
            Ok(targets.into_iter().map(Slice::Apple).collect())
        }
        Platform::Android => {
            let level = args.min_sdk.or(config.android.min_sdk).unwrap_or(26);
            let mut abis = if args.abi.is_empty() {
                config.android.abis.clone()
            } else {
                args.abi.clone()
            };
            if abis.is_empty() {
                abis.push("arm64-v8a".into());
            }
            let mut slices = vec![];
            for abi in abis {
                ensure!(unique.insert(abi.clone()), "duplicate ABI: {abi}");
                let (target, clang) = android(&abi)?;
                let tools = ndk_tools(args)?;
                let compiler = tools.join(format!("{clang}{level}-clang"));
                ensure!(
                    compiler
                        .with_extension(if cfg!(windows) { "cmd" } else { "" })
                        .is_file(),
                    "no NDK compiler for {abi} at API {level} in {tools}"
                );
                slices.push(Slice::Android {
                    abi,
                    target,
                    compiler,
                    tools,
                });
            }
            Ok(slices)
        }
    }
}

fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd.status().with_context(|| format!("launching {cmd:?}"))?;
    ensure!(status.success(), "{cmd:?} failed ({status})");
    Ok(())
}

fn framework_name(filename: &str) -> Result<&str> {
    filename
        .strip_prefix("lib")
        .and_then(|n| n.strip_suffix(".a"))
        .context("expected a static library named lib<crate>.a")
}

fn combine(inputs: &[&Utf8PathBuf], output: &Utf8Path) -> Result<()> {
    if inputs.len() == 1 {
        fs::rename(inputs[0], output)?;
    } else {
        run(Command::new("xcrun")
            .args(["lipo", "-create"])
            .args(inputs)
            .arg("-output")
            .arg(output))?;
    }
    Ok(())
}

pub fn package(
    args: &Build,
    slices: &[Slice],
    paths: &[Utf8PathBuf],
    out: &Utf8Path,
    scratch: &Utf8Path,
) -> Result<()> {
    let filename = paths[0].file_name().unwrap();
    if args.platform == Platform::Android {
        for (slice, path) in slices.iter().zip(paths) {
            let Slice::Android { abi, tools, .. } = slice else {
                unreachable!()
            };
            let dir = out.join("jniLibs").join(abi);
            fs::create_dir_all(&dir)?;
            let dest = dir.join(filename);
            fs::rename(path, &dest)?;
            if args.release {
                run(Command::new(tools.join(executable("llvm-strip")))
                    .arg("--strip-unneeded")
                    .arg(dest))?;
            }
        }
    } else if args.xcframework {
        let headers = scratch.join("headers");
        fs::create_dir(&headers)?;
        if !args.no_bindings {
            let mut modules = Vec::new();
            for file in out.join("swift").read_dir_utf8()? {
                let path = file?.into_path();
                match path.extension() {
                    Some("h") => {
                        fs::copy(&path, headers.join(path.file_name().unwrap()))?;
                    }
                    Some("modulemap") => modules.push(fs::read_to_string(path)?),
                    _ => {}
                }
            }
            modules.sort();
            if !modules.is_empty() {
                fs::write(headers.join("module.modulemap"), modules.join("\n"))?;
            }
        }
        let device = slices.iter().position(|s| s.label() == DEVICE).unwrap();
        let simulators: Vec<_> = paths
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != device)
            .map(|(_, p)| p)
            .collect();
        let sim = scratch.join(filename);
        combine(&simulators, &sim)?;
        let mut tool = Command::new("xcodebuild");
        tool.arg("-create-xcframework");
        for input in [&paths[device], &sim] {
            tool.arg("-library").arg(input);
            if !args.no_bindings {
                tool.arg("-headers").arg(&headers);
            }
        }
        let name = framework_name(filename)?;
        run(tool
            .arg("-output")
            .arg(out.join(format!("{name}.xcframework"))))?;
    } else {
        let dir = out.join("lib");
        fs::create_dir(&dir)?;
        combine(&paths.iter().collect::<Vec<_>>(), &dir.join(filename))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command as Action};
    use clap::Parser;

    #[test]
    fn single_slice_packaging_consumes_only_the_snapshot() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = Utf8Path::from_path(tmp.path()).unwrap();
        let source = dir.join("input.a");
        let dest = dir.join("output.a");
        fs::write(&source, b"archive")?;
        combine(&[&source], &dest)?;
        assert!(!source.exists());
        assert_eq!(fs::read(dest)?, b"archive");
        Ok(())
    }

    fn build(args: &[&str]) -> Build {
        let cli = Cli::parse_from(["whit", "build"].into_iter().chain(args.iter().copied()));
        let Action::Build(options) = cli.command else {
            unreachable!()
        };
        options
    }

    #[test]
    fn native_targets_and_flags_are_checked_before_building() {
        let config = Settings::default();
        for args in [
            &["host", "--min-sdk", "26"][..],
            &["ios", "--abi", "arm64-v8a"],
            &["android", "--target", DEVICE],
            &["android", "--abi", "arm64"],
            &["ios", "--target", "unknown"],
            &["ios", "--target", SIM, "--target", SIM],
            &["ios", "--target", SIM, "--target", DEVICE],
            &["ios", "--xcframework", "--target", DEVICE],
        ] {
            assert!(plan(&build(args), &config).is_err(), "{args:?}");
        }
        assert_eq!(
            android("armeabi-v7a").unwrap().1,
            "armv7a-linux-androideabi"
        );
    }

    #[test]
    fn explicit_targets_take_precedence_over_manifest_and_defaults() {
        let config: Settings =
            serde_json::from_str(r#"{"ios":{"targets":["x86_64-apple-ios"]}}"#).unwrap();
        assert_eq!(
            plan(&build(&["ios"]), &config).unwrap()[0].label(),
            INTEL_SIM
        );
        assert_eq!(
            plan(&build(&["ios", "--target", SIM]), &config).unwrap()[0].label(),
            SIM
        );
        let slices = plan(&build(&["ios", "--xcframework"]), &Settings::default()).unwrap();
        assert_eq!(
            slices.iter().map(Slice::label).collect::<Vec<_>>(),
            [DEVICE, SIM]
        );
        assert_eq!(framework_name("liblibrary.a").unwrap(), "library");
    }
}
