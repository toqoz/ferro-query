//! Apply a component's uniffi.toml the way UniFFI 0.33 does, and check that
//! the generated files still match the API UniFFI emits.
//!
//! | Swift setting | Whit |
//! | --- | --- |
//! | `omit_argument_labels` | Supported. Calls and conformances follow it. |
//! | `rename`, `exclude` | Rejected when they touch an item the generated files use. |
//! | `module_name`, `ffi_module_name`, `ffi_module_filename`, `generate_module_map`, `link_frameworks` | Unrelated. The files compile into the module of the bindings. |
//! | `omit_checksums`, `generate_immutable_records`, `mutable_records`, `omit_localized_error_conformance`, `generate_case_iterable_conformance`, `generate_codable_conformance`, `custom_types` | Unrelated. They change no name or call the files use. Custom types stay type aliases. |
//!
//! | Kotlin setting | Whit |
//! | --- | --- |
//! | `package_name` | Supported. The files use the component's package. |
//! | `external_packages` | Supported. Types from other crates are imported from their package. |
//! | `rename`, `exclude` | Rejected when they touch an item the generated files use. |
//! | `cdylib_name`, `omit_checksums`, `generate_immutable_records`, `mutable_records`, `custom_types`, `android`, `android_cleaner`, `kotlin_target_version`, `java_8_compatible` | Unrelated. They change no name or call the files use. |
//!
//! Any other key under `[bindings.swift]` or `[bindings.kotlin]` is an error,
//! so a setting from a newer UniFFI cannot silently change the API.
use crate::Language;
use anyhow::{Context, Result, bail};
use camino::Utf8Path;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use uniffi_bindgen::interface::{ComponentInterface, apply_exclusions, rename};
use uniffi_meta::{AsType, MetadataGroup, Type};

const SWIFT_KEYS: &[&str] = &[
    "omit_argument_labels",
    "rename",
    "exclude",
    "module_name",
    "ffi_module_name",
    "ffi_module_filename",
    "generate_module_map",
    "link_frameworks",
    "omit_checksums",
    "generate_immutable_records",
    "mutable_records",
    "omit_localized_error_conformance",
    "generate_case_iterable_conformance",
    "generate_codable_conformance",
    "custom_types",
];

const KOTLIN_KEYS: &[&str] = &[
    "package_name",
    "external_packages",
    "rename",
    "exclude",
    "cdylib_name",
    "omit_checksums",
    "generate_immutable_records",
    "mutable_records",
    "custom_types",
    "android",
    "android_cleaner",
    "kotlin_target_version",
    "java_8_compatible",
];

/// The settings of one language section.
#[derive(Clone, Default)]
pub(crate) struct Section {
    rename: toml::Table,
    exclude: Vec<String>,
    omit_labels: bool,
    package: Option<String>,
    external: HashMap<String, String>,
}

/// The parsed uniffi.toml of one crate.
#[derive(Clone, Default)]
pub(crate) struct Settings {
    swift: Section,
    kotlin: Section,
}

impl Settings {
    pub(crate) fn read(path: Option<&Utf8Path>) -> Result<Self> {
        let Some(path) = path.filter(|p| p.is_file()) else {
            return Ok(Self::default());
        };
        let text = fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
        Self::parse(&text).with_context(|| format!("reading {path}"))
    }

    pub(crate) fn parse(text: &str) -> Result<Self> {
        let table: toml::Table = text.parse()?;
        let section = |language: &str, keys: &[&str]| -> Result<Section> {
            let Some(value) = table.get("bindings").and_then(|b| b.get(language)) else {
                return Ok(Section::default());
            };
            let config = value
                .as_table()
                .with_context(|| format!("[bindings.{language}] must be a table"))?;
            if let Some(key) = config.keys().find(|k| !keys.contains(&k.as_str())) {
                bail!(
                    "Whit does not know the UniFFI setting bindings.{language}.{key}. It may change the generated API"
                );
            }
            let string = |key: &str| {
                config
                    .get(key)
                    .map(|v| v.as_str().map(str::to_owned))
                    .map(|v| v.with_context(|| format!("{key} must be a string")))
                    .transpose()
            };
            Ok(Section {
                rename: match config.get("rename") {
                    Some(v) => v.as_table().context("rename must be a table")?.clone(),
                    None => toml::Table::new(),
                },
                exclude: match config.get("exclude") {
                    Some(v) => v
                        .as_array()
                        .context("exclude must be a list")?
                        .iter()
                        .map(|e| {
                            e.as_str()
                                .map(str::to_owned)
                                .context("exclude must list names")
                        })
                        .collect::<Result<_>>()?,
                    None => Vec::new(),
                },
                omit_labels: match config.get("omit_argument_labels") {
                    Some(v) => v
                        .as_bool()
                        .context("omit_argument_labels must be a boolean")?,
                    None => false,
                },
                package: string("package_name")?,
                external: match config.get("external_packages") {
                    Some(v) => v
                        .as_table()
                        .context("external_packages must be a table")?
                        .iter()
                        .map(|(k, v)| {
                            Ok((
                                k.clone(),
                                v.as_str().context("packages must be strings")?.to_owned(),
                            ))
                        })
                        .collect::<Result<_>>()?,
                    None => HashMap::new(),
                },
            })
        };
        Ok(Self {
            swift: section("swift", SWIFT_KEYS)?,
            kotlin: section("kotlin", KOTLIN_KEYS)?,
        })
    }

    fn section(&self, language: Language) -> &Section {
        match language {
            Language::Swift => &self.swift,
            Language::Kotlin => &self.kotlin,
        }
    }

    pub(crate) fn omit_labels(&self) -> bool {
        self.swift.omit_labels
    }
}

/// Settings for every crate in the library, keyed by crate name.
pub(crate) struct Library<'a> {
    pub(crate) groups: &'a HashMap<String, MetadataGroup>,
    pub(crate) settings: HashMap<String, Settings>,
}

impl Library<'_> {
    pub(crate) fn of(&self, crate_name: &str) -> &Settings {
        static DEFAULT: std::sync::LazyLock<Settings> = std::sync::LazyLock::new(Settings::default);
        self.settings.get(crate_name).unwrap_or(&DEFAULT)
    }

    /// UniFFI's Kotlin package for a crate.
    pub(crate) fn package(&self, crate_name: &str) -> String {
        self.of(crate_name)
            .kotlin
            .package
            .clone()
            .unwrap_or_else(|| {
                let ns = self
                    .groups
                    .get(crate_name)
                    .map_or(crate_name, |g| &g.namespace.name);
                format!("uniffi.{ns}")
            })
    }

    /// Imports for types that a component uses from other crates, resolved
    /// like UniFFI's external_packages.
    pub(crate) fn kotlin_imports(&self, component: &str, types: &[&Type]) -> Vec<String> {
        let own = &self.of(component).kotlin.external;
        let mut imports = BTreeSet::new();
        for ty in types {
            named(ty, &mut |module_path, name| {
                let krate = module_path.split("::").next().unwrap_or(module_path);
                if krate != component {
                    let package = own
                        .get(krate)
                        .cloned()
                        .unwrap_or_else(|| self.package(krate));
                    imports.insert(format!("import {package}.{name}"));
                }
            });
        }
        imports.into_iter().collect()
    }

    /// Items the generated files use that the language's settings remove or
    /// rename, found by applying UniFFI's own exclusion and rename passes.
    /// `deep` types are used member by member. `shallow` types only by name.
    pub(crate) fn conflicts(
        &self,
        language: Language,
        deep: &BTreeSet<String>,
        shallow: &BTreeSet<String>,
        omit_labels: bool,
    ) -> Result<Vec<String>> {
        let renames: HashMap<String, toml::Table> = self
            .settings
            .iter()
            .filter(|(_, s)| !s.section(language).rename.is_empty())
            .map(|(k, s)| (k.clone(), s.section(language).rename.clone()))
            .collect();
        let labels = language == Language::Swift && !omit_labels;
        let mut found = Vec::new();
        for (crate_name, group) in self.groups {
            let original = interface(group)?;
            let mut changed = original.clone();
            apply_exclusions(&mut changed, &self.of(crate_name).section(language).exclude);
            rename(&mut changed, &renames);
            for name in deep {
                let before = describe(&original, name, labels);
                if before.is_empty() {
                    continue;
                }
                let after: BTreeSet<_> = describe(&changed, name, labels).into_iter().collect();
                found.extend(before.into_iter().filter(|item| !after.contains(item)));
            }
            for name in shallow {
                if defines(&original, name) && !defines(&changed, name) {
                    found.push(name.clone());
                }
            }
        }
        found.sort();
        found.dedup();
        Ok(found)
    }
}

fn defines(ci: &ComponentInterface, name: &str) -> bool {
    ci.get_object_definition(name).is_some()
        || ci.get_record_definition(name).is_some()
        || ci.get_enum_definition(name).is_some()
        || ci.get_callback_interface_definition(name).is_some()
}

/// Every name the generated files could call on a type. Argument names are
/// Swift labels unless labels are omitted. Kotlin passes arguments by position.
fn describe(ci: &ComponentInterface, name: &str, labels: bool) -> Vec<String> {
    let args = |names: Vec<&str>| {
        if labels {
            names.join(",")
        } else {
            names.len().to_string()
        }
    };
    let mut items = Vec::new();
    if let Some(object) = ci.get_object_definition(name) {
        items.push(name.to_owned());
        for c in object.constructors() {
            let a = args(c.arguments().iter().map(|a| a.name()).collect());
            items.push(format!("{name}.{}({a})", c.name()));
        }
        for m in object.methods() {
            let a = args(m.arguments().iter().map(|a| a.name()).collect());
            items.push(format!("{name}.{}({a})", m.name()));
        }
    } else if let Some(record) = ci.get_record_definition(name) {
        items.push(name.to_owned());
        items.extend(
            record
                .fields()
                .iter()
                .map(|f| format!("{name}.{}", f.name())),
        );
    } else if let Some(enum_) = ci.get_enum_definition(name) {
        items.push(name.to_owned());
        for v in enum_.variants() {
            let fields: Vec<_> = v.fields().iter().map(|f| f.name()).collect();
            items.push(format!("{name}.{}({})", v.name(), fields.join(",")));
        }
    } else if let Some(callback) = ci.get_callback_interface_definition(name) {
        items.push(name.to_owned());
        for m in callback.methods() {
            let a = args(m.arguments().iter().map(|a| a.name()).collect());
            items.push(format!("{name}.{}({a})", m.name()));
        }
    }
    items
}

/// Visit every named type inside a type.
pub(crate) fn named(ty: &Type, visit: &mut impl FnMut(&str, &str)) {
    match ty {
        Type::Object {
            module_path, name, ..
        }
        | Type::Record { module_path, name }
        | Type::Enum { module_path, name }
        | Type::CallbackInterface { module_path, name }
        | Type::Custom {
            module_path, name, ..
        } => visit(module_path, name),
        Type::Optional { inner_type }
        | Type::Sequence { inner_type }
        | Type::Set { inner_type } => named(inner_type, visit),
        Type::Box { inner_type } => named(inner_type, visit),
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

/// The Whit-generated types reachable from `roots`, through constructor,
/// method, field and variant types, stopping at the application's own types.
pub(crate) fn reachable(
    groups: &HashMap<String, MetadataGroup>,
    roots: &[String],
    user: &BTreeSet<String>,
) -> Result<BTreeSet<String>> {
    let cis = groups.values().map(interface).collect::<Result<Vec<_>>>()?;
    let mut seen = BTreeSet::new();
    let mut queue: Vec<String> = roots.to_vec();
    while let Some(name) = queue.pop() {
        if user.contains(&name) || !seen.insert(name.clone()) {
            continue;
        }
        let mut types: Vec<Type> = Vec::new();
        for ci in &cis {
            if let Some(o) = ci.get_object_definition(&name) {
                for c in o.constructors() {
                    types.extend(c.arguments().iter().map(|a| a.as_type()));
                }
                for m in o.methods() {
                    types.extend(m.arguments().iter().map(|a| a.as_type()));
                    types.extend(m.return_type().cloned());
                }
            } else if let Some(r) = ci.get_record_definition(&name) {
                types.extend(r.fields().iter().map(|f| f.as_type()));
            } else if let Some(e) = ci.get_enum_definition(&name) {
                for v in e.variants() {
                    types.extend(v.fields().iter().map(|f| f.as_type()));
                }
            } else if let Some(c) = ci.get_callback_interface_definition(&name) {
                for m in c.methods() {
                    types.extend(m.arguments().iter().map(|a| a.as_type()));
                    types.extend(m.return_type().cloned());
                }
            }
        }
        for ty in &types {
            named(ty, &mut |_, n| queue.push(n.to_owned()));
        }
    }
    Ok(seen)
}

fn interface(group: &MetadataGroup) -> Result<ComponentInterface> {
    ComponentInterface::from_metadata(MetadataGroup {
        namespace: group.namespace.clone(),
        namespace_docstring: group.namespace_docstring.clone(),
        items: group.items.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_or_malformed_settings_are_errors() {
        let error = Settings::parse("[bindings.kotlin]\nfuture = 1\n")
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("bindings.kotlin.future"),
            "{error}"
        );
        assert!(Settings::parse("[bindings.swift]\nomit_argument_labels = \"yes\"\n").is_err());
        // Other languages are not Whit's concern.
        assert!(Settings::parse("[bindings.python]\nanything = 1\n").is_ok());
    }

    #[test]
    fn kotlin_imports_follow_external_packages() {
        let group = |name: &str| MetadataGroup {
            namespace: uniffi_meta::NamespaceMetadata {
                crate_name: name.into(),
                name: format!("{name}_ns"),
            },
            namespace_docstring: None,
            items: Default::default(),
        };
        let groups: HashMap<_, _> = ["app", "shared", "other"]
            .into_iter()
            .map(|n| (n.to_owned(), group(n)))
            .collect();
        let mut settings = HashMap::new();
        settings.insert(
            "app".to_owned(),
            Settings::parse("[bindings.kotlin.external_packages]\nother = \"com.example.other\"\n")
                .unwrap(),
        );
        settings.insert(
            "shared".to_owned(),
            Settings::parse("[bindings.kotlin]\npackage_name = \"com.example.shared\"\n").unwrap(),
        );
        let library = Library {
            groups: &groups,
            settings,
        };
        let record = |module_path: &str, name: &str| Type::Record {
            module_path: module_path.into(),
            name: name.into(),
        };
        let list = Type::Sequence {
            inner_type: Box::new(record("shared::items", "Item")),
        };
        let types = [&list, &record("other", "Tag"), &record("app", "Own")];
        assert_eq!(
            library.kotlin_imports("app", &types),
            [
                "import com.example.other.Tag",
                "import com.example.shared.Item"
            ]
        );
        assert_eq!(library.package("other"), "uniffi.other_ns");
    }
}
