use crate::{Build, Platform, Settings, platform::Slice};
use anyhow::{Context, Result, ensure};
use camino::{Utf8Path, Utf8PathBuf};
use cargo_metadata::{Message, MetadataCommand, PackageId};
use std::{
    collections::HashMap,
    env, fs,
    process::{Command, Stdio},
};

pub(crate) struct Project {
    pub name: String,
    pub settings: Settings,
    pub target_dir: Utf8PathBuf,
    pub roots: HashMap<String, Utf8PathBuf>,
    pub(crate) manifest: Utf8PathBuf,
    id: PackageId,
}

/// Map each library crate name to its package directory.
fn library_roots(members: &[&cargo_metadata::Package]) -> HashMap<String, Utf8PathBuf> {
    let mut roots = HashMap::new();
    for member in members {
        for lib in &member.targets {
            if lib.is_lib() || lib.is_rlib() || lib.is_cdylib() || lib.is_staticlib() {
                roots.insert(
                    lib.name.replace('-', "_"),
                    member.manifest_path.parent().unwrap().to_owned(),
                );
            }
        }
    }
    roots
}

/// Library roots of the workspace in the current directory, if any.
pub(crate) fn workspace_roots() -> HashMap<String, Utf8PathBuf> {
    MetadataCommand::new()
        .no_deps()
        .exec()
        .map(|w| library_roots(&w.workspace_packages()))
        .unwrap_or_default()
}

impl Project {
    pub fn read(args: &Build) -> Result<Self> {
        let manifest = args
            .manifest_path
            .canonicalize_utf8()
            .with_context(|| format!("opening {}", args.manifest_path))?;
        let mut metadata = MetadataCommand::new();
        metadata
            .current_dir(manifest.parent().unwrap())
            .manifest_path(&manifest)
            .no_deps();
        if args.locked {
            metadata.other_options(vec!["--locked".into()]);
        }
        let workspace = metadata.exec().context("reading Cargo workspace")?;
        let members = workspace.workspace_packages();
        let package = if let Some(name) = &args.package {
            members
                .iter()
                .find(|p| p.name.as_str() == name)
                .copied()
                .with_context(|| format!("no workspace package named {name}"))?
        } else {
            members
                .iter()
                .find(|p| p.manifest_path == manifest)
                .copied()
                .or_else(|| (members.len() == 1).then(|| members[0]))
                .context("select a workspace package with -p NAME")?
        };
        let settings = package
            .metadata
            .get("whit")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .context("invalid [package.metadata.whit]")?
            .unwrap_or_default();
        let roots = library_roots(&members);
        Ok(Self {
            name: package.name.to_string(),
            id: package.id.clone(),
            manifest: package.manifest_path.clone(),
            settings,
            roots,
            target_dir: workspace.target_directory.clone(),
        })
    }

    pub fn compile(&self, args: &Build, slice: &Slice, scratch: &Utf8Path) -> Result<Utf8PathBuf> {
        let mut cargo = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        cargo
            .current_dir(self.manifest.parent().unwrap())
            .args([
                "rustc",
                "--lib",
                "--message-format=json-render-diagnostics",
                "--manifest-path",
            ])
            .arg(&self.manifest)
            .arg(if args.platform == Platform::Ios {
                "--crate-type=staticlib"
            } else {
                "--crate-type=cdylib"
            });
        if args.release {
            cargo.arg("--release");
        }
        if args.locked {
            cargo.arg("--locked");
        }
        if !args.features.is_empty() {
            cargo.arg("--features").arg(args.features.join(","));
        }
        if args.all_features {
            cargo.arg("--all-features");
        }
        if args.no_default_features {
            cargo.arg("--no-default-features");
        }
        if args.platform == Platform::Ios && env::var_os("XCODE_VERSION_ACTUAL").is_some() {
            crate::xcode::clean_environment(&mut cargo);
        }
        slice.configure(&mut cargo);
        // Metadata is read before any distributable Android binary is stripped.
        if !args.no_bindings || args.platform == Platform::Android {
            cargo.arg("--");
            if !args.no_bindings {
                cargo.arg("-Cstrip=none");
            }
            if args.platform == Platform::Android {
                cargo.arg("-Clink-arg=-Wl,-z,max-page-size=16384");
            }
        }
        let output = cargo
            .stderr(Stdio::inherit())
            .output()
            .context("launching cargo rustc")?;
        ensure!(
            output.status.success(),
            "cargo rustc failed ({})",
            output.status
        );
        let mut library = None;
        for message in Message::parse_stream(output.stdout.as_slice()) {
            if let Message::CompilerArtifact(artifact) = message?
                && artifact.package_id == self.id
                && (artifact.target.is_cdylib() || artifact.target.is_staticlib())
            {
                library = artifact
                    .filenames
                    .into_iter()
                    .find(|path| path.extension() == Some(slice.extension()));
            }
        }
        let path = library.context("Cargo did not report a matching native library")?;
        // Work on an immutable copy. Cargo may reuse its output path for a different feature set.
        let dir = scratch.join(slice.label());
        fs::create_dir(&dir)?;
        let copy = dir.join(path.file_name().context("missing library filename")?);
        fs::copy(&path, &copy).with_context(|| format!("staging {path}"))?;
        Ok(copy)
    }
}
