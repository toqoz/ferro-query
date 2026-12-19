//! Apply a component's uniffi.toml the way UniFFI 0.33 does, so the generated
//! files call the API that UniFFI emits. See query/README.md#uniffi-settings
//! for the user-facing table. Update `SWIFT_KEYS` and `KOTLIN_KEYS` together
//! with that table when UniFFI is upgraded. A test pins the UniFFI version.
use crate::Language;
use anyhow::{Context, Result, bail};
use camino::{Utf8Path, Utf8PathBuf};
use heck::ToUpperCamelCase;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use uniffi_bindgen::interface::{ComponentInterface, apply_exclusions, rename};
use uniffi_meta::{MetadataGroup, Type};

/// Every key of UniFFI 0.33's Swift configuration.
pub(crate) const SWIFT_KEYS: &[&str] = &[
    "custom_types",
    "exclude",
    "ffi_module_filename",
    "ffi_module_name",
    "generate_case_iterable_conformance",
    "generate_codable_conformance",
    "generate_immutable_records",
    "generate_module_map",
    "link_frameworks",
    "module_name",
    "mutable_records",
    "omit_argument_labels",
    "omit_checksums",
    "omit_localized_error_conformance",
    "rename",
];

/// Every key of UniFFI 0.33's Kotlin configuration.
pub(crate) const KOTLIN_KEYS: &[&str] = &[
    "android",
    "android_cleaner",
    "cdylib_name",
    "custom_types",
    "exclude",
    "external_packages",
    "generate_immutable_records",
    "java_8_compatible",
    "kotlin_target_version",
    "mutable_records",
    "omit_checksums",
    "package_name",
    "rename",
];

fn section_name(language: Language) -> &'static str {
    match language {
        Language::Swift => "swift",
        Language::Kotlin => "kotlin",
    }
}

/// One crate's uniffi.toml, read lazily per language so that a section for
/// a language Whit does not generate is never examined.
#[derive(Clone, Default)]
pub(crate) struct Settings {
    path: Option<Utf8PathBuf>,
    table: toml::Table,
}

/// The parts of one language section that change the generated files.
#[derive(Clone, Default)]
pub(crate) struct Section {
    path: String,
    unknown: Vec<String>,
    rename: toml::Table,
    exclude: Vec<String>,
    omit_labels: bool,
    package: Option<String>,
    external: HashMap<String, String>,
    custom_imports: HashMap<String, Vec<String>>,
}

impl Settings {
    pub(crate) fn read(path: Option<&Utf8Path>) -> Result<Self> {
        let Some(path) = path.filter(|p| p.is_file()) else {
            return Ok(Self::default());
        };
        let text = fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
        let table = text.parse().with_context(|| format!("reading {path}"))?;
        Ok(Self {
            path: Some(path.to_owned()),
            table,
        })
    }

    #[cfg(test)]
    pub(crate) fn parse(text: &str) -> Result<Self> {
        Ok(Self {
            path: None,
            table: text.parse()?,
        })
    }

    pub(crate) fn section(&self, language: Language) -> Result<Section> {
        let name = section_name(language);
        let path = self
            .path
            .as_ref()
            .map_or("uniffi.toml".into(), |p| p.to_string());
        let Some(value) = self.table.get("bindings").and_then(|b| b.get(name)) else {
            return Ok(Section {
                path,
                ..Section::default()
            });
        };
        let place = format!("{path}: [bindings.{name}]");
        let config = value
            .as_table()
            .with_context(|| format!("{place} must be a table"))?;
        let keys = match language {
            Language::Swift => SWIFT_KEYS,
            Language::Kotlin => KOTLIN_KEYS,
        };
        let strings = |key: &str| -> Result<Vec<String>> {
            match config.get(key) {
                None => Ok(Vec::new()),
                Some(v) => v
                    .as_array()
                    .with_context(|| format!("{place} {key} must be a list of strings"))?
                    .iter()
                    .map(|e| {
                        e.as_str()
                            .map(str::to_owned)
                            .with_context(|| format!("{place} {key} must be a list of strings"))
                    })
                    .collect(),
            }
        };
        let table = |key: &str| -> Result<toml::Table> {
            match config.get(key) {
                None => Ok(toml::Table::new()),
                Some(v) => v
                    .as_table()
                    .cloned()
                    .with_context(|| format!("{place} {key} must be a table")),
            }
        };
        let mut custom_imports = HashMap::new();
        for (ty, value) in table("custom_types")? {
            let imports = match value.get("imports") {
                None => Vec::new(),
                Some(v) => v
                    .as_array()
                    .and_then(|a| a.iter().map(|e| e.as_str().map(str::to_owned)).collect())
                    .with_context(|| {
                        format!("{place} custom_types.{ty}.imports must list strings")
                    })?,
            };
            custom_imports.insert(ty, imports);
        }
        Ok(Section {
            unknown: config
                .keys()
                .filter(|k| !keys.contains(&k.as_str()))
                .cloned()
                .collect(),
            rename: table("rename")?,
            exclude: strings("exclude")?,
            omit_labels: match config.get("omit_argument_labels") {
                None => false,
                Some(v) => v.as_bool().with_context(|| {
                    format!("{place} omit_argument_labels must be true or false")
                })?,
            },
            package: match config.get("package_name") {
                None => None,
                Some(v) => Some(
                    v.as_str()
                        .with_context(|| format!("{place} package_name must be a string"))?
                        .to_owned(),
                ),
            },
            external: table("external_packages")?
                .into_iter()
                .map(|(k, v)| {
                    let package = v.as_str().with_context(|| {
                        format!("{place} external_packages.{k} must be a string")
                    })?;
                    Ok((k, package.to_owned()))
                })
                .collect::<Result<_>>()?,
            custom_imports,
            path,
        })
    }
}

/// A member of a UniFFI type that a generated file uses.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Member {
    /// The type is named in the file.
    Name,
    /// A method or constructor called with these Swift labels.
    Call(String, Vec<String>),
    /// A record field read by name.
    Field(String),
    /// An enum variant matched by name, with fields read by name.
    Variant(String, Vec<String>),
}

/// One dependency of a generated file on the component's API.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Use {
    pub(crate) crate_name: String,
    pub(crate) type_name: String,
    pub(crate) member: Member,
}

impl Use {
    fn path(&self) -> String {
        match &self.member {
            Member::Name => self.type_name.clone(),
            Member::Call(name, _) | Member::Field(name) | Member::Variant(name, _) => {
                format!("{}.{name}", self.type_name)
            }
        }
    }
}

/// How one language addresses the component after UniFFI applies uniffi.toml.
pub(crate) struct View {
    pub(crate) language: Language,
    pub(crate) component: String,
    sections: HashMap<String, Section>,
    namespaces: HashMap<String, String>,
    renames: HashMap<String, toml::Table>,
    original: HashMap<String, ComponentInterface>,
    changed: HashMap<String, ComponentInterface>,
}

impl View {
    pub(crate) fn new(
        groups: &HashMap<String, MetadataGroup>,
        settings: &HashMap<String, Settings>,
        component: &str,
        language: Language,
    ) -> Result<Self> {
        let mut sections = HashMap::new();
        for name in groups.keys() {
            let section = match settings.get(name) {
                Some(s) => s.section(language)?,
                None => Section::default(),
            };
            sections.insert(name.clone(), section);
        }
        // UniFFI collects renames from every crate and applies them to all.
        let renames: HashMap<_, _> = sections
            .iter()
            .filter(|(_, s)| !s.rename.is_empty())
            .map(|(k, s)| (k.clone(), s.rename.clone()))
            .collect();
        let mut original = HashMap::new();
        let mut changed = HashMap::new();
        for (name, group) in groups {
            let ci = interface(group)?;
            let mut after = ci.clone();
            apply_exclusions(&mut after, &sections[name].exclude);
            rename(&mut after, &renames);
            original.insert(name.clone(), ci);
            changed.insert(name.clone(), after);
        }
        Ok(Self {
            language,
            component: component.to_owned(),
            namespaces: groups
                .iter()
                .map(|(k, g)| (k.clone(), g.namespace.name.clone()))
                .collect(),
            sections,
            renames,
            original,
            changed,
        })
    }

    fn section(&self, crate_name: &str) -> &Section {
        static EMPTY: std::sync::LazyLock<Section> = std::sync::LazyLock::new(Section::default);
        self.sections.get(crate_name).unwrap_or(&EMPTY)
    }

    pub(crate) fn omit_labels(&self) -> bool {
        self.language == Language::Swift && self.section(&self.component).omit_labels
    }

    /// Keys in the component's section that Whit does not know.
    pub(crate) fn unknown(&self) -> Vec<String> {
        let section = self.section(&self.component);
        let name = section_name(self.language);
        section
            .unknown
            .iter()
            .map(|k| format!("{}: [bindings.{name}] {k}", section.path))
            .collect()
    }

    /// UniFFI's Kotlin package for a crate.
    pub(crate) fn package(&self, crate_name: &str) -> String {
        self.section(crate_name).package.clone().unwrap_or_else(|| {
            let ns = self
                .namespaces
                .get(crate_name)
                .map_or(crate_name, String::as_str);
            format!("uniffi.{ns}")
        })
    }

    /// A type's name after the renames in every crate's uniffi.toml.
    fn renamed<'a>(&'a self, crate_name: &str, name: &'a str) -> &'a str {
        self.renames
            .get(crate_name)
            .and_then(|t| t.get(name))
            .and_then(|v| v.as_str())
            .unwrap_or(name)
    }

    /// The name a type has in the generated bindings, as UniFFI's
    /// `class_name` spells it: the rename, then upper camel case, then for
    /// Kotlin the `Exception` suffix on types thrown as errors.
    pub(crate) fn type_label(&self, module_path: &str, name: &str) -> String {
        let renamed = self.renamed(crate_of(module_path), name);
        let label = renamed.to_upper_camel_case();
        let thrown = || {
            self.changed
                .values()
                .any(|ci| ci.is_name_used_as_error(renamed))
        };
        match label.strip_suffix("Error") {
            Some(stem) if self.language == Language::Kotlin && thrown() => {
                format!("{stem}Exception")
            }
            _ => label,
        }
    }

    /// A view without settings, for tests.
    #[cfg(test)]
    pub(crate) fn plain(language: Language, component: &str) -> Self {
        Self {
            language,
            component: component.to_owned(),
            sections: HashMap::new(),
            namespaces: HashMap::new(),
            renames: HashMap::new(),
            original: HashMap::new(),
            changed: HashMap::new(),
        }
    }

    /// Imports the file needs for the application's types: Kotlin types
    /// from other crates, and custom type imports from uniffi.toml.
    pub(crate) fn imports(&self, types: &[&Type]) -> Vec<String> {
        let own = &self.section(&self.component).external;
        let mut imports = BTreeSet::new();
        for ty in types {
            named(ty, &mut |module_path, name, custom| {
                let krate = crate_of(module_path);
                if custom {
                    for import in self
                        .section(krate)
                        .custom_imports
                        .get(name)
                        .into_iter()
                        .flatten()
                    {
                        imports.insert(format!("import {import}"));
                    }
                }
                if self.language == Language::Kotlin && krate != self.component {
                    let package = own
                        .get(krate)
                        .cloned()
                        .unwrap_or_else(|| self.package(krate));
                    imports.insert(format!(
                        "import {package}.{}",
                        self.type_label(module_path, name)
                    ));
                }
            });
        }
        imports.into_iter().collect()
    }

    /// Uses that uniffi.toml removes or renames, each with the setting that
    /// did it and what to do.
    pub(crate) fn conflicts(&self, uses: &[Use], file: &str) -> Vec<String> {
        let mut found: Vec<_> = uses
            .iter()
            .filter(|item| !self.survives(item))
            .map(|item| self.explain(item, file))
            .collect();
        found.sort();
        found.dedup();
        found
    }

    fn survives(&self, item: &Use) -> bool {
        let (Some(before), Some(after)) = (
            self.original.get(&item.crate_name),
            self.changed.get(&item.crate_name),
        ) else {
            return true;
        };
        // Look members up under the type's new name: renaming a type the
        // file never spells is harmless, and a spelled one is a Name use.
        let name = self.renamed(&item.crate_name, &item.type_name);
        let labels = self.language == Language::Swift && !self.omit_labels();
        let args = |a: Vec<&uniffi_bindgen::interface::Argument>| {
            a.iter().map(|a| a.name().to_owned()).collect::<Vec<_>>()
        };
        match &item.member {
            Member::Name => defines(after, &item.type_name) || !defines(before, &item.type_name),
            Member::Call(method, want) => {
                let calls = |ci: &ComponentInterface| -> Option<Vec<Vec<String>>> {
                    if let Some(o) = ci.get_object_definition(name) {
                        let mut found: Vec<_> = o
                            .methods()
                            .into_iter()
                            .filter(|m| m.name() == method)
                            .map(|m| args(m.arguments()))
                            .collect();
                        found.extend(
                            o.constructors()
                                .into_iter()
                                .filter(|c| c.name() == method)
                                .map(|c| args(c.arguments())),
                        );
                        Some(found)
                    } else {
                        ci.get_callback_interface_definition(name).map(|c| {
                            c.methods()
                                .into_iter()
                                .filter(|m| m.name() == method)
                                .map(|m| args(m.arguments()))
                                .collect()
                        })
                    }
                };
                calls(after).is_some_and(|after| after.iter().any(|a| !labels || a == want))
            }
            Member::Field(field) => after
                .get_record_definition(name)
                .is_some_and(|r| r.fields().iter().any(|f| f.name() == field)),
            Member::Variant(variant, fields) => after.get_enum_definition(name).is_some_and(|e| {
                e.variants().iter().any(|v| {
                    v.name() == variant
                        && fields
                            .iter()
                            .all(|f| v.fields().iter().any(|x| x.name() == f))
                })
            }),
        }
    }

    fn explain(&self, item: &Use, file: &str) -> String {
        let path = item.path();
        let section = self.section(&item.crate_name);
        let name = section_name(self.language);
        // Settings whose key names this item, its type or one argument.
        let hits = |key: &str| {
            key == item.type_name || key == path || key.starts_with(&format!("{path}."))
        };
        let mut causes: Vec<String> = section
            .exclude
            .iter()
            .filter(|k| hits(k))
            .map(|k| format!("exclude \"{k}\""))
            .collect();
        if let Some(table) = self.renames.get(&item.crate_name) {
            causes.extend(
                table
                    .iter()
                    .filter(|(k, _)| hits(k))
                    .map(|(k, v)| format!("rename \"{k}\" = {v}")),
            );
        }
        if causes.is_empty() {
            causes.push("a rename or exclusion".into());
        }
        let what = match item.member {
            Member::Name => "names",
            Member::Call(..) => "calls",
            Member::Field(_) => "reads",
            Member::Variant(..) => "matches",
        };
        format!(
            "{}: [bindings.{name}] {} changes {path}, which Whit's {file} {what}. Remove that entry, or the generated {file} will not compile",
            section.path,
            causes.join(" and ")
        )
    }
}

fn crate_of(module_path: &str) -> &str {
    module_path.split("::").next().unwrap_or(module_path)
}

fn defines(ci: &ComponentInterface, name: &str) -> bool {
    ci.get_object_definition(name).is_some()
        || ci.get_record_definition(name).is_some()
        || ci.get_enum_definition(name).is_some()
        || ci.get_callback_interface_definition(name).is_some()
}

/// Visit every named type inside a type, with whether it is a custom type.
pub(crate) fn named(ty: &Type, visit: &mut impl FnMut(&str, &str, bool)) {
    match ty {
        Type::Object {
            module_path, name, ..
        }
        | Type::Record { module_path, name }
        | Type::Enum { module_path, name }
        | Type::CallbackInterface { module_path, name } => visit(module_path, name, false),
        Type::Custom {
            module_path, name, ..
        } => visit(module_path, name, true),
        Type::Optional { inner_type }
        | Type::Sequence { inner_type }
        | Type::Set { inner_type }
        | Type::Box { inner_type } => named(inner_type, visit),
        Type::Map {
            key_type,
            value_type,
        } => {
            named(key_type, visit);
            named(value_type, visit);
        }
        _ => {}
    }
}

pub(crate) fn interface(group: &MetadataGroup) -> Result<ComponentInterface> {
    ComponentInterface::from_metadata(MetadataGroup {
        namespace: group.namespace.clone(),
        namespace_docstring: group.namespace_docstring.clone(),
        items: group.items.clone(),
    })
}

/// Fail when the component lacks a use, which means the manifest and the
/// macros disagree. Checked before any setting is applied.
pub(crate) fn ensure_present(view: &View, uses: &[Use]) -> Result<()> {
    for item in uses {
        let Some(ci) = view.original.get(&item.crate_name) else {
            continue;
        };
        let probe = View {
            language: Language::Swift,
            component: item.crate_name.clone(),
            sections: HashMap::new(),
            namespaces: HashMap::new(),
            renames: HashMap::new(),
            original: HashMap::from([(item.crate_name.clone(), ci.clone())]),
            changed: HashMap::from([(item.crate_name.clone(), ci.clone())]),
        };
        if !probe.survives(item) {
            bail!("Whit expected {} in the component's API", item.path());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_are_read_per_language() {
        let settings = Settings::parse(
            "[bindings.kotlin]\nfuture = 1\n[bindings.swift]\nomit_argument_labels = \"yes\"\n[bindings.python]\nanything = 1\n",
        )
        .unwrap();
        let kotlin = settings.section(Language::Kotlin).unwrap();
        assert_eq!(kotlin.unknown, ["future"]);
        let error = settings.section(Language::Swift).err().unwrap();
        assert!(
            error.to_string().contains("omit_argument_labels"),
            "{error}"
        );
    }

    /// UniFFI ignores keys it does not know, so a new UniFFI setting would
    /// reach the generated files unnoticed. Recheck both key lists against
    /// UniFFI's Config structs when this version changes.
    #[test]
    fn settings_table_matches_the_pinned_uniffi() {
        let lock = include_str!("../../../../Cargo.lock");
        let version = lock
            .split("[[package]]")
            .find(|p| p.contains("name = \"uniffi_bindgen\""))
            .and_then(|p| p.lines().find_map(|l| l.strip_prefix("version = ")))
            .unwrap();
        assert_eq!(
            version, "\"0.33.0\"",
            "UniFFI changed. Update SWIFT_KEYS, KOTLIN_KEYS and query/README.md#uniffi-settings"
        );
    }
}
