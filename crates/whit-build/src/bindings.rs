use crate::{Platform, cargo::Project};
use anyhow::{Context, Result, ensure};
use camino::{Utf8Path, Utf8PathBuf};
use std::{collections::HashMap, fs};
use uniffi_bindgen::{
    BindgenPaths, BindgenPathsLayer,
    bindings::{GenerateOptions, TargetLanguage, generate_with_bindgen_paths},
    macro_metadata::extract_from_library,
};

pub fn validate(paths: &[Utf8PathBuf]) -> Result<()> {
    let mut first = None;
    for path in paths {
        let mut metadata = extract_from_library(path)
            .with_context(|| format!("reading UniFFI metadata from {path}"))?;
        ensure!(
            !metadata.is_empty(),
            "no UniFFI metadata in {path}. Check for stripped symbols or use --no-bindings"
        );
        // Archive members and symbols can be returned in different orders.
        metadata.sort_unstable();
        if let Some(reference) = &first {
            ensure!(
                reference == &metadata,
                "UniFFI interfaces differ between {} and {path}. Build each target separately or align the exported API",
                paths[0]
            );
        } else {
            first = Some(metadata);
        }
    }
    Ok(())
}

struct Roots(HashMap<String, Utf8PathBuf>);

impl BindgenPathsLayer for Roots {
    fn get_crate_root(&self, crate_name: &str) -> Option<Utf8PathBuf> {
        self.0.get(crate_name).cloned()
    }
}

pub fn generate(
    project: &Project,
    platform: Platform,
    library: &Utf8Path,
    out: &Utf8Path,
    query: bool,
) -> Result<()> {
    let models = if query {
        let tmp = tempfile::tempdir()?;
        let dir = Utf8Path::from_path(tmp.path()).context("temporary path is not UTF-8")?;
        whit_query_bindgen::generate(library, dir, project.settings.component.as_deref())?;
        Some(tmp)
    } else {
        None
    };
    for (language, directory, files) in [
        (TargetLanguage::Swift, "swift", &["WhitModels.swift"][..]),
        (
            TargetLanguage::Kotlin,
            "kotlin",
            &["WhitModels.kt", "WhitCompose.kt"][..],
        ),
    ] {
        if matches!(
            (platform, language),
            (Platform::Ios, TargetLanguage::Kotlin) | (Platform::Android, TargetLanguage::Swift)
        ) {
            continue;
        }
        let mut paths = BindgenPaths::default();
        paths.add_layer(Roots(project.roots.clone()));
        let out_dir = out.join(directory);
        generate_with_bindgen_paths(
            GenerateOptions {
                source: library.to_owned(),
                languages: vec![language],
                out_dir: out_dir.clone(),
                ..Default::default()
            },
            paths,
        )?;
        if let Some(models) = &models {
            for file in files {
                let destination = out_dir.join(file);
                ensure!(
                    !destination.try_exists()?,
                    "UniFFI output conflicts with {file}"
                );
                fs::copy(models.path().join(file), destination)?;
            }
        }
    }
    Ok(())
}
