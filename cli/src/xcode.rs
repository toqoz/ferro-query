use crate::{Build, Platform};
use anyhow::{Context, Result, bail, ensure};
use camino::Utf8PathBuf;
use std::process::Command;

pub fn configure(args: &mut Build, get: impl Fn(&str) -> Option<String>) -> Result<()> {
    ensure!(
        args.target.is_empty() && !args.xcframework,
        "use 'whit build ios' for explicit targets or XCFrameworks"
    );
    let required = |key: &str| {
        get(key)
            .filter(|value| !value.trim().is_empty())
            .with_context(|| format!("missing {key} in Xcode build environment"))
    };
    let platform = required("PLATFORM_NAME")?;
    for arch in required("ARCHS")?.split_whitespace() {
        let target = match (platform.as_str(), arch) {
            ("iphoneos", "arm64") => "aarch64-apple-ios",
            ("iphonesimulator", "arm64") => "aarch64-apple-ios-sim",
            ("iphonesimulator", "x86_64") => "x86_64-apple-ios",
            _ => bail!("unsupported Xcode destination: {platform} {arch}"),
        };
        args.target.push(target.into());
    }
    args.release |= required("CONFIGURATION")? == "Release";
    if args.out_dir.is_none() {
        args.out_dir = Some(Utf8PathBuf::from(required("DERIVED_FILE_DIR")?).join("whit"));
    }
    args.platform = Platform::Ios;
    Ok(())
}

// Host build scripts need the macOS SDK even when Xcode targets a simulator.
pub fn clean_environment(command: &mut Command) {
    for key in [
        "SDKROOT",
        "CC",
        "CXX",
        "LD",
        "AR",
        "CFLAGS",
        "CXXFLAGS",
        "LDFLAGS",
        "MACOSX_DEPLOYMENT_TARGET",
    ] {
        command.env_remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command as Action};
    use clap::Parser;

    fn resolve(platform: &str, archs: &str, config: &str, flags: &[&str]) -> Result<Build> {
        let argv = ["whit", "build", "xcode"];
        let cli = Cli::parse_from(argv.into_iter().chain(flags.iter().copied()));
        let Action::Build(mut args) = cli.command else {
            unreachable!()
        };
        configure(&mut args, |key| {
            let value = match key {
                "PLATFORM_NAME" => platform,
                "ARCHS" => archs,
                "CONFIGURATION" => config,
                "DERIVED_FILE_DIR" => "Derived Files",
                _ => return None,
            };
            Some(value.to_owned())
        })?;
        Ok(args)
    }

    #[test]
    fn follows_active_destination() {
        let sim = resolve("iphonesimulator", "arm64  x86_64", "Debug", &[]).unwrap();
        assert_eq!(sim.platform, Platform::Ios);
        assert_eq!(sim.target, ["aarch64-apple-ios-sim", "x86_64-apple-ios"]);
        assert!(!sim.release);
        assert_eq!(sim.out_dir.unwrap(), "Derived Files/whit");
        let device = resolve("iphoneos", "arm64", "Release", &["--out-dir", "out"]).unwrap();
        assert_eq!(device.target, ["aarch64-apple-ios"]);
        assert!(device.release);
        assert_eq!(device.out_dir.unwrap(), "out");
    }

    #[test]
    fn rejects_missing_or_ambiguous_destinations() {
        assert!(resolve("iphoneos", " ", "Debug", &[]).is_err());
        assert!(resolve("iphoneos", "x86_64", "Debug", &[]).is_err());
        assert!(resolve("macosx", "arm64", "Debug", &[]).is_err());
        assert!(resolve("iphoneos", "arm64", "Debug", &["--xcframework"]).is_err());
    }
}
