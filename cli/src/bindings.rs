use crate::{Platform, cargo::Project};
use anyhow::{Context, Result, ensure};
use camino::{Utf8Path, Utf8PathBuf};
use std::{collections::HashMap, fs};
use uniffi_bindgen::{
    BindgenPaths, BindgenPathsLayer,
    bindings::{GenerateOptions, TargetLanguage, generate_with_bindgen_paths},
    macro_metadata::extract_from_library,
};

// Inputs are sorted. Compare as multisets so duplicate records are visible.
fn difference<T: Ord + std::fmt::Debug>(left: &[T], right: &[T]) -> String {
    let mut lines = Vec::new();
    let mut left = left.iter().peekable();
    let mut right = right.iter().peekable();
    while left.peek().is_some() || right.peek().is_some() {
        let (sign, item) = match (left.peek(), right.peek()) {
            (Some(a), Some(b)) if a == b => {
                left.next();
                right.next();
                continue;
            }
            (Some(a), Some(b)) if a < b => ("-", left.next()),
            (Some(_), None) => ("-", left.next()),
            _ => ("+", right.next()),
        };
        if lines.len() == 8 {
            lines.push("... more differences omitted".into());
            break;
        }
        lines.push(format!("{sign} {:?}", item.unwrap()));
    }
    lines.join("\n")
}

pub fn validate(paths: &[Utf8PathBuf]) -> Result<()> {
    let mut first: Option<Vec<_>> = None;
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
                "UniFFI interfaces differ between {} and {path}. Build each target separately or align the exported API\n{}",
                paths[0],
                difference(reference, &metadata)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_only_changed_records_with_multiplicity() {
        assert_eq!(difference(&[1, 1, 3], &[1, 2, 3]), "- 1\n+ 2");
        assert!(difference(&[0; 9], &[]).ends_with("more differences omitted"));
        assert!(difference(&[1, 2], &[1, 2]).is_empty());
    }
}
