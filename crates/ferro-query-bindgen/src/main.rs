//! Read compiled metadata without executing application code.
use anyhow::{Context, Result, bail, ensure};
use camino::Utf8Path;
use heck::ToUpperCamelCase;
use std::{env, fs};
use uniffi_meta::{Metadata, MetadataGroup, Type};

#[derive(Clone, Copy)]
enum Language {
    Swift,
    Kotlin,
}

fn native(ty: &Type, lang: Language) -> Result<String> {
    use Type::*;
    let swift = matches!(lang, Language::Swift);
    let pair = |s: &str, k: &str| if swift { s.to_owned() } else { k.to_owned() };
    let nested = |t: &Type| native(t, lang);
    Ok(match ty {
        UInt8 => pair("UInt8", "UByte"),
        UInt16 => pair("UInt16", "UShort"),
        UInt32 => pair("UInt32", "UInt"),
        UInt64 => pair("UInt64", "ULong"),
        Int8 => pair("Int8", "Byte"),
        Int16 => pair("Int16", "Short"),
        Int32 => pair("Int32", "Int"),
        Int64 => pair("Int64", "Long"),
        Boolean => pair("Bool", "Boolean"),
        String => "String".into(),
        Float32 => "Float".into(),
        Float64 => "Double".into(),
        Bytes => pair("Data", "ByteArray"),
        Timestamp => pair("Date", "java.time.Instant"),
        Duration => pair("TimeInterval", "java.time.Duration"),
        Enum { name, .. } | Record { name, .. } | Object { name, .. } | Custom { name, .. } => {
            name.to_upper_camel_case()
        }
        Optional { inner_type } => format!("{}?", nested(inner_type)?),
        Box { inner_type } => nested(inner_type)?,
        Sequence { inner_type } => {
            let t = nested(inner_type)?;
            pair(&format!("[{t}]"), &format!("List<{t}>"))
        }
        Set { inner_type } => format!("Set<{}>", nested(inner_type)?),
        Map {
            key_type,
            value_type,
        } => {
            let (k, v) = (nested(key_type)?, nested(value_type)?);
            pair(&format!("[{k}: {v}]"), &format!("Map<{k}, {v}>"))
        }
        other => bail!("unsupported binding type {other:?}"),
    })
}

struct Model<'a> {
    name: &'a str,
    key: &'a Type,
    value: &'a Type,
    error: &'a Type,
    paged: bool,
    anchor: Option<&'a Type>,
}

fn models(group: &MetadataGroup) -> Result<Vec<Model<'_>>> {
    let mut result = vec![];
    for item in &group.items {
        let Metadata::Method(m) = item else { continue };
        let Some(name) = m.self_name.strip_suffix("Store") else {
            continue;
        };
        if m.name!="observe" || !group.items.iter().any(|i|matches!(i,Metadata::Method(f) if f.self_name==m.self_name && f.name=="take_changed")) {continue;}
        let key = &m.inputs.first().context("missing observer key")?.ty;
        let field = |record: &str, field: &str| {
            group
                .items
                .iter()
                .find_map(|i| match i {
                    Metadata::Record(r) if r.name == record => {
                        r.fields.iter().find(|f| f.name == field).map(|f| &f.ty)
                    }
                    _ => None,
                })
                .with_context(|| format!("missing {record}.{field}"))
        };
        let Type::Optional { inner_type: error } = field(&format!("{name}Snapshot"), "error")?
        else {
            bail!("expected optional error for {name}")
        };
        let paged = group
            .items
            .iter()
            .any(|i| matches!(i,Metadata::Method(f) if f.self_name==name && f.name=="visible"));
        let value = if paged {
            let Type::Sequence { inner_type } = field(&format!("{name}Rows"), "items")? else {
                bail!("expected row sequence for {name}")
            };
            inner_type.as_ref()
        } else {
            group
                .items
                .iter()
                .find_map(|i| match i {
                    Metadata::Enum(e) if e.name == format!("{name}Payload") => e
                        .variants
                        .iter()
                        .find(|v| v.name == "Updated")?
                        .fields
                        .first()
                        .map(|f| &f.ty),
                    _ => None,
                })
                .with_context(|| format!("missing {name}Payload.Updated"))?
        };
        let anchor = if paged {
            Some(
                group
                    .items
                    .iter()
                    .find_map(|i| match i {
                        Metadata::Method(f)
                            if f.self_name == m.self_name && f.name == "observe_at" =>
                        {
                            f.inputs.get(1).map(|p| &p.ty)
                        }
                        _ => None,
                    })
                    .context("missing observe_at anchor")?,
            )
        } else {
            None
        };
        result.push(Model {
            anchor,
            name,
            key,
            value,
            error,
            paged,
        });
    }
    result.sort_by_key(|m| m.name);
    Ok(result)
}

impl Model<'_> {
    fn render(&self, lang: Language, template: &str) -> Result<String> {
        let list = match self.value {
            Type::Sequence { inner_type } if !self.paged => Some(native(inner_type, lang)?),
            _ => None,
        };
        let item_key = list
            .as_ref()
            .map(|row| format!("itemKey: (({row}) -> Any)? = null,"))
            .unwrap_or_default();
        let reuse = if list.is_some() {
            "itemKey?.let { payload.value.reuseRows(old?.data, it) } ?: payload.value"
        } else {
            "payload.value"
        };
        Ok(template
            .replace(
                "@ANCHOR@",
                &self
                    .anchor
                    .map(|ty| native(ty, lang))
                    .transpose()?
                    .unwrap_or_default(),
            )
            .replace("@ITEM_KEY@", &item_key)
            .replace("@PASS_KEY@", if list.is_some() { ", itemKey" } else { "" })
            .replace("@UPDATED@", reuse)
            .replace("@NAME@", &self.name.to_upper_camel_case())
            .replace("@KEY@", &native(self.key, lang)?)
            .replace(
                "@PLACEHOLDER@",
                &format!("{}?", native(self.value, lang)?.trim_end_matches('?')),
            )
            .replace("@VALUE@", &native(self.value, lang)?)
            .replace("@ERROR@", &native(self.error, lang)?))
    }
}

struct Action<'a> {
    name: &'a str,
    input: &'a Type,
    output: Option<&'a Type>,
    error: &'a Type,
}

fn actions(group: &MetadataGroup) -> Result<Vec<Action<'_>>> {
    let mut actions = vec![];
    for item in &group.items {
        let Metadata::Method(m) = item else { continue };
        let Some(name) = m.self_name.strip_suffix("Command") else {
            continue;
        };
        if m.name != "run_command" {
            continue;
        }
        let Some(outcome) = group.items.iter().find_map(|i| match i {
            Metadata::Enum(e) if e.name == format!("{name}Outcome") => Some(e),
            _ => None,
        }) else {
            continue;
        };
        let variant = |v: &str| {
            outcome
                .variants
                .iter()
                .find(|x| x.name == v)
                .with_context(|| format!("missing {name}Outcome.{v}"))
        };
        actions.push(Action {
            name,
            input: &m.inputs.first().context("missing command input")?.ty,
            output: variant("Success")?.fields.first().map(|f| &f.ty),
            error: &variant("Failed")?
                .fields
                .first()
                .context("missing failure reason")?
                .ty,
        });
    }
    actions.sort_by_key(|a| a.name);
    Ok(actions)
}

impl Action<'_> {
    fn render(&self, lang: Language, template: &str) -> Result<String> {
        Ok(template
            .replace("@NAME@", &self.name.to_upper_camel_case())
            .replace("@INPUT@", &native(self.input, lang)?)
            .replace("@ERROR@", &native(self.error, lang)?)
            .replace(
                "@OUTPUT@",
                &self
                    .output
                    .map(|ty| native(ty, lang))
                    .transpose()?
                    .unwrap_or_else(|| "Void".into()),
            )
            .replace(
                "@SUCCESS@",
                if self.output.is_some() {
                    "case .success(let value): return value"
                } else {
                    "case .success: return ()"
                },
            ))
    }
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    ensure!(
        args.len() == 2 || args.len() == 3,
        "usage: ferro-query-bindgen LIBRARY OUTPUT_DIRECTORY [CRATE]"
    );
    let metadata = uniffi_bindgen::macro_metadata::extract_from_library(Utf8Path::new(&args[0]))?;
    let mut groups = uniffi_meta::create_metadata_groups(&metadata);
    uniffi_meta::group_metadata(&mut groups, metadata)?;
    let out = Utf8Path::new(&args[1]);
    let mut selected = vec![];
    for (name, group) in &groups {
        if args.get(2).is_some_and(|n| n != name) {
            continue;
        }
        let found = models(group)?;
        let writes = actions(group)?;
        if !found.is_empty() || !writes.is_empty() {
            selected.push((group, found, writes));
        }
    }
    ensure!(
        selected.len() == 1,
        "expected one Ferro component, found {}. Check the library or specify a crate name",
        selected.len()
    );
    let (group, found, writes) = selected.pop().unwrap();
    let ns = &group.namespace.name;
    let header = "// Generated by ferro-query-bindgen. Regenerate after changing the Rust API.\n";
    let mut swift = format!(
        "{header}import Foundation\n#if canImport(SwiftUI) || FERRO_OBSERVATION\nimport Observation\n#endif\n#if canImport(FerroQuery)\nimport FerroQuery\n#endif\n"
    );
    let mut kotlin = format!(
        "{header}package uniffi.{ns}\n\nimport ferro.query.*\nimport kotlinx.coroutines.*\nimport kotlinx.coroutines.flow.*\n"
    );
    let mut compose = format!(
        "{header}package uniffi.{ns}\n\nimport ferro.query.*\nimport androidx.compose.runtime.*\nimport androidx.compose.foundation.lazy.LazyListState\nimport kotlinx.coroutines.flow.MutableStateFlow\n"
    );
    for model in &found {
        let (s, k, c) = if model.paged {
            (
                include_str!("pages.swift"),
                include_str!("pages.kt"),
                include_str!("lazy.kt"),
            )
        } else {
            (
                include_str!("query.swift"),
                include_str!("query.kt"),
                include_str!("state.kt"),
            )
        };
        swift += &model.render(Language::Swift, s)?;
        kotlin += &model.render(Language::Kotlin, k)?;
        compose += &model.render(Language::Kotlin, c)?;
    }
    for action in &writes {
        swift += &action.render(Language::Swift, include_str!("action.swift"))?;
        kotlin += &action.render(Language::Kotlin, include_str!("action.kt"))?;
        compose += &action.render(Language::Kotlin, include_str!("remember.kt"))?;
    }
    fs::create_dir_all(out)?;
    fs::write(out.join("FerroModels.swift"), swift)?;
    fs::write(out.join("FerroModels.kt"), kotlin)?;
    fs::write(out.join("FerroCompose.kt"), compose)?;
    println!(
        "Generated {} query models and {} actions for {ns}",
        found.len(),
        writes.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn collections_get_language_specific_types() {
        let rows = Type::Sequence {
            inner_type: Box::new(Type::Optional {
                inner_type: Box::new(Type::UInt32),
            }),
        };
        assert_eq!(native(&rows, Language::Swift).unwrap(), "[UInt32?]");
        assert_eq!(native(&rows, Language::Kotlin).unwrap(), "List<UInt?>");
        let map = Type::Map {
            key_type: Box::new(Type::String),
            value_type: Box::new(rows),
        };
        assert_eq!(
            native(&map, Language::Swift).unwrap(),
            "[String: [UInt32?]]"
        );
        assert_eq!(
            native(&map, Language::Kotlin).unwrap(),
            "Map<String, List<UInt?>>"
        );
    }

    #[test]
    fn only_list_queries_offer_row_reconciliation() {
        let list = Type::Sequence {
            inner_type: Box::new(Type::String),
        };
        for value in [&Type::UInt32, &list] {
            let model = Model {
                name: "Find",
                key: &Type::String,
                value,
                error: &Type::String,
                paged: false,
                anchor: None,
            };
            let flow = model
                .render(Language::Kotlin, include_str!("query.kt"))
                .unwrap();
            let compose = model
                .render(Language::Kotlin, include_str!("state.kt"))
                .unwrap();
            let enabled = value == &list;
            assert_eq!(flow.contains("reuseRows"), enabled);
            assert_eq!(compose.contains("itemKey"), enabled);
            assert!(!flow.contains('@'));
            assert!(!compose.contains("@ITEM_KEY@"));
        }
    }
}
