use crate::{Platform, cargo::Project};
use anyhow::{Context, Result, ensure};
use camino::{Utf8Path, Utf8PathBuf};
use std::{collections::HashMap, fs};
use uniffi_bindgen::{
    BindgenPaths, BindgenPathsLayer,
    bindings::{GenerateOptions, TargetLanguage, generate_with_bindgen_paths},
    macro_metadata::extract_from_library,
};
use whit_query_bindgen::Language;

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

fn validate(paths: &[Utf8PathBuf]) -> Result<Vec<uniffi_meta::Metadata>> {
    let mut first: Option<Vec<_>> = None;
    for path in paths {
        let mut metadata = extract_from_library(path)
            .with_context(|| format!("reading UniFFI metadata from {path}"))?;
        ensure!(
            !metadata.is_empty(),
            "no UniFFI metadata in {path}. Check for stripped symbols or use --no-bindings"
        );
        // Archive members and symbols can be returned in different orders.
        if paths.len() > 1 {
            metadata.sort_unstable();
        }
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
    first.context("missing native library")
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
    libraries: &[Utf8PathBuf],
    out: &Utf8Path,
    query: bool,
) -> Result<()> {
    let languages: &[Language] = match platform {
        Platform::Ios => &[Language::Swift],
        Platform::Android => &[Language::Kotlin],
        _ => &[Language::Swift, Language::Kotlin],
    };
    let single_plain = !query && libraries.len() == 1;
    // Resolve uniffi.toml exactly as the UniFFI generator below does.
    let mut config_paths = BindgenPaths::default();
    config_paths.add_layer(Roots(project.roots.clone()));
    let config = |name: &str| config_paths.get_config_path(name);
    let files = if query {
        let metadata = validate(libraries)?;
        whit_query_bindgen::render(
            metadata,
            project.settings.component.as_deref(),
            languages,
            &config,
        )?
    } else {
        // UniFFI rejects empty metadata itself. Only compare across slices here.
        let metadata = if single_plain {
            extract_from_library(&libraries[0]).unwrap_or_default()
        } else {
            validate(libraries)?
        };
        // whit_tracing::export!() gets its helpers even without query models.
        whit_query_bindgen::render_tracing(
            metadata,
            project.settings.component.as_deref(),
            languages,
            &config,
        )?
    };
    for &language in languages {
        let mut paths = BindgenPaths::default();
        paths.add_layer(Roots(project.roots.clone()));
        let target = match language {
            Language::Swift => TargetLanguage::Swift,
            Language::Kotlin => TargetLanguage::Kotlin,
        };
        if let Err(error) = generate_with_bindgen_paths(
            GenerateOptions {
                source: libraries[0].clone(),
                languages: vec![target],
                out_dir: out.join(directory(language)),
                ..Default::default()
            },
            paths,
        ) {
            // Preserve Whit's actionable diagnostic on invalid libraries only.
            if single_plain {
                validate(libraries)?;
            }
            return Err(error);
        }
    }
    for (language, name, contents) in files {
        let destination = out.join(directory(language)).join(name);
        ensure!(
            !destination.try_exists()?,
            "UniFFI output conflicts with {name}"
        );
        fs::write(destination, contents)?;
    }
    Ok(())
}

fn directory(language: Language) -> &'static str {
    match language {
        Language::Swift => "swift",
        Language::Kotlin => "kotlin",
    }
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
