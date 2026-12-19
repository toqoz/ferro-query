//! Read compiled metadata without executing application code.
use anyhow::{Context, Result, bail, ensure};
use camino::Utf8Path;
use heck::ToUpperCamelCase;
use std::fs;
use uniffi_meta::{Metadata, MetadataGroup, Type};

#[derive(Clone, Copy)]
pub enum Language {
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
    position: bool,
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
        let position = group.items.iter().any(
            |i| matches!(i, Metadata::Method(f) if f.self_name == name && f.name == "position_at"),
        );
        result.push(Model {
            anchor,
            position,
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

// Keep the seekable and ordinary pager factories in the same templates.
fn position_blocks(mut template: &str, enabled: bool) -> String {
    let mut result = String::new();
    while let Some((before, rest)) = template.split_once("@IF_POSITION@\n") {
        result.push_str(before);
        let (block, after) = rest
            .split_once("@END_POSITION@\n")
            .expect("position template end");
        let (yes, no) = block
            .split_once("@ELSE_POSITION@\n")
            .expect("position template alternative");
        result.push_str(if enabled { yes } else { no });
        template = after;
    }
    result.push_str(template);
    result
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
        Ok(position_blocks(template, self.position)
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
    traced: bool,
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
            traced: group.items.iter().any(|item| {
                matches!(item, Metadata::Method(method)
                if method.self_name == m.self_name && method.name == "run_command_traced")
            }),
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
        let (capture, call) = match (lang, self.traced) {
            (Language::Swift, false) => ("", "command.runCommand(input: input)"),
            (Language::Swift, true) => (
                "let parent = WhitTracing.current\n        ",
                "parent.map { command.runCommandTraced(input: input, parent: $0) } ?? command.runCommand(input: input)",
            ),
            (Language::Kotlin, false) => ("", "command.runCommand(input)"),
            (Language::Kotlin, true) => (
                "val parent = currentCoroutineContext()[WhitTraceElement]?.span\n                ",
                "if (parent == null) command.runCommand(input) else command.runCommandTraced(input, parent)",
            ),
        };
        Ok(template
            .replace("@CAPTURE@", capture)
            .replace("@CALL@", call)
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

/// Generate the model layer for a single component from its compiled metadata.
/// The caller chooses a fresh directory when publishing a new set of bindings.
pub fn generate(library: &Utf8Path, out: &Utf8Path, component: Option<&str>) -> Result<()> {
    let metadata = uniffi_bindgen::macro_metadata::extract_from_library(library)?;
    let files = render(metadata, component, &[Language::Swift, Language::Kotlin])?;
    fs::create_dir_all(out)?;
    for (_, name, contents) in files {
        fs::write(out.join(name), contents)?;
    }
    Ok(())
}

/// Render only the requested clients, using the records already read by Whit Build.
pub fn render(
    metadata: Vec<Metadata>,
    component: Option<&str>,
    languages: &[Language],
) -> Result<Vec<(Language, &'static str, String)>> {
    let mut groups = uniffi_meta::create_metadata_groups(&metadata);
    uniffi_meta::group_metadata(&mut groups, metadata)?;
    let traces = |group: &MetadataGroup| {
        group
            .items
            .iter()
            .any(|i| matches!(i, Metadata::Object(o) if o.name == "WhitTrace"))
    };
    let mut selected = vec![];
    let mut tracing_only = vec![];
    for (name, group) in &groups {
        if component.is_some_and(|n| n != name) {
            continue;
        }
        let found = models(group)?;
        let writes = actions(group)?;
        if !found.is_empty() || !writes.is_empty() {
            selected.push((group, found, writes));
        } else if traces(group) {
            tracing_only.push((group, found, writes));
        }
    }
    // A component with only whit_tracing::export!() still gets the helpers.
    if selected.is_empty() {
        selected = tracing_only;
    }
    ensure!(
        selected.len() == 1,
        "expected one Whit component, found {}. Check the library or specify a crate name",
        selected.len()
    );
    let (group, found, writes) = selected.pop().unwrap();
    let ns = &group.namespace.name;
    let trace = traces(group);
    if !trace && groups.values().any(traces) {
        eprintln!(
            "warning: whit_tracing::export!() is in another crate. Move it next to the models to generate the native tracing helpers"
        );
    }
    let files = sources(ns, &found, &writes, trace, languages)?;
    println!(
        "Generated {} query models and {} actions for {ns}",
        found.len(),
        writes.len()
    );
    Ok(files)
}

/// Render only the native tracing helpers, for builds without query models.
/// Returns nothing unless exactly one selected component exports WhitTrace.
pub fn render_tracing(
    metadata: Vec<Metadata>,
    component: Option<&str>,
    languages: &[Language],
) -> Result<Vec<(Language, &'static str, String)>> {
    let mut groups = uniffi_meta::create_metadata_groups(&metadata);
    uniffi_meta::group_metadata(&mut groups, metadata)?;
    let mut traced = groups.iter().filter(|(name, group)| {
        component.is_none_or(|n| n == *name)
            && group
                .items
                .iter()
                .any(|i| matches!(i, Metadata::Object(o) if o.name == "WhitTrace"))
    });
    match (traced.next(), traced.next()) {
        (Some((_, group)), None) => sources(&group.namespace.name, &[], &[], true, languages),
        _ => Ok(Vec::new()),
    }
}

fn sources(
    ns: &str,
    models: &[Model<'_>],
    actions: &[Action<'_>],
    trace: bool,
    languages: &[Language],
) -> Result<Vec<(Language, &'static str, String)>> {
    let mut files = Vec::new();
    let header = "// Generated by whit-query-bindgen. Regenerate after changing the Rust API.\n";
    // Without models or actions, skip the WhitQuery import and Compose file.
    let query = !models.is_empty() || !actions.is_empty();
    // Helpers depend only on WhitTrace, so custom exports can use them too.
    let trace = trace || actions.iter().any(|action| action.traced);
    for &language in languages {
        match language {
            Language::Swift => {
                let mut swift = format!(
                    "{header}import Foundation\n#if canImport(SwiftUI) || WHIT_OBSERVATION\nimport Observation\n#endif\n#if canImport(WhitQuery)\nimport WhitQuery\n#endif\n"
                );
                if trace {
                    swift += include_str!("trace.swift");
                }
                for model in models {
                    let template = if model.paged {
                        include_str!("pages.swift")
                    } else {
                        include_str!("query.swift")
                    };
                    swift += &model.render(language, template)?;
                }
                for action in actions {
                    swift += &action.render(language, include_str!("action.swift"))?;
                }
                files.push((language, "WhitModels.swift", swift));
            }
            Language::Kotlin => {
                let mut kotlin = format!(
                    "{header}package uniffi.{ns}\n\n{}import kotlinx.coroutines.*\nimport kotlinx.coroutines.flow.*\n",
                    if query { "import whit.query.*\n" } else { "" }
                );
                let mut compose = format!(
                    "{header}package uniffi.{ns}\n\nimport whit.query.*\nimport androidx.compose.runtime.*\nimport androidx.compose.foundation.lazy.LazyListState\nimport kotlinx.coroutines.flow.MutableStateFlow\n"
                );
                if trace {
                    kotlin += include_str!("trace.kt");
                }
                for model in models {
                    let (flow, state) = if model.paged {
                        (include_str!("pages.kt"), include_str!("lazy.kt"))
                    } else {
                        (include_str!("query.kt"), include_str!("state.kt"))
                    };
                    kotlin += &model.render(language, flow)?;
                    compose += &model.render(language, state)?;
                }
                for action in actions {
                    kotlin += &action.render(language, include_str!("action.kt"))?;
                    compose += &action.render(language, include_str!("remember.kt"))?;
                }
                files.push((language, "WhitModels.kt", kotlin));
                if query {
                    files.push((language, "WhitCompose.kt", compose));
                }
            }
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn single_language_output_matches_the_combined_build() {
        let model = Model {
            name: "Find",
            key: &Type::String,
            value: &Type::UInt32,
            error: &Type::String,
            paged: false,
            anchor: None,
            position: false,
        };
        let render = |languages: &[Language]| {
            sources("demo", std::slice::from_ref(&model), &[], false, languages)
                .unwrap()
                .into_iter()
                .map(|(_, name, contents)| (name, contents))
                .collect::<Vec<_>>()
        };
        let mut files = render(&[Language::Swift]);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, "WhitModels.swift");
        let kotlin = render(&[Language::Kotlin]);
        assert_eq!(kotlin.len(), 2);
        assert_eq!(kotlin[0].0, "WhitModels.kt");
        assert_eq!(kotlin[1].0, "WhitCompose.kt");
        files.extend(kotlin);
        assert_eq!(files, render(&[Language::Swift, Language::Kotlin]));
    }

    fn tracing_only(crate_name: &str) -> Vec<Metadata> {
        vec![
            Metadata::Namespace(uniffi_meta::NamespaceMetadata {
                crate_name: crate_name.into(),
                name: crate_name.into(),
            }),
            Metadata::Object(uniffi_meta::ObjectMetadata {
                module_path: crate_name.into(),
                name: "WhitTrace".into(),
                orig_name: None,
                remote: false,
                imp: uniffi_meta::ObjectImpl::Struct,
                docstring: None,
            }),
        ]
    }

    #[test]
    fn a_component_with_only_tracing_gets_helpers() {
        let files = render(
            tracing_only("app"),
            None,
            &[Language::Swift, Language::Kotlin],
        )
        .unwrap();
        let names: Vec<_> = files.iter().map(|(_, name, _)| *name).collect();
        // No query models, so no Compose adapters or WhitQuery imports.
        assert_eq!(names, ["WhitModels.swift", "WhitModels.kt"]);
        assert!(files[0].2.contains("enum WhitTracing"));
        assert!(files[1].2.contains("fun currentWhitTrace"));
        assert!(!files[1].2.contains("import whit.query"));
        let named = render(tracing_only("app"), Some("app"), &[Language::Swift]).unwrap();
        assert_eq!(named.len(), 1);
        let plain = render_tracing(tracing_only("app"), None, &[Language::Kotlin]).unwrap();
        assert_eq!(plain[0].2, files[1].2);
        assert!(
            render_tracing(tracing_only("app"), Some("other"), &[Language::Kotlin])
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn exported_trace_emits_helpers_without_traced_commands() {
        let helpers = |trace| {
            sources(
                "demo",
                &[],
                &[],
                trace,
                &[Language::Swift, Language::Kotlin],
            )
            .unwrap()
            .into_iter()
            .map(|(_, _, contents)| {
                contents.contains("enum WhitTracing") || contents.contains("fun currentWhitTrace")
            })
            .collect::<Vec<_>>()
        };
        assert_eq!(helpers(true), [true, true]);
        assert_eq!(helpers(false), [false, false]);
    }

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
                position: false,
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
    #[test]
    fn position_factories_are_generated_only_for_opted_in_pagers() {
        let anchor = Type::Optional {
            inner_type: Box::new(Type::UInt32),
        };
        for position in [false, true] {
            let model = Model {
                name: "Feed",
                key: &Type::String,
                value: &Type::UInt32,
                error: &Type::String,
                paged: true,
                anchor: Some(&anchor),
                position,
            };
            let swift = model
                .render(Language::Swift, include_str!("pages.swift"))
                .unwrap();
            let kotlin = model
                .render(Language::Kotlin, include_str!("pages.kt"))
                .unwrap();
            let compose = model
                .render(Language::Kotlin, include_str!("lazy.kt"))
                .unwrap();
            assert_eq!(swift.contains("store.positionAnchor"), position);
            assert_eq!(kotlin.contains("store.positionAnchor"), position);
            assert_eq!(compose.contains("FeedPositionSaver"), position);
            for output in [swift, kotlin, compose] {
                assert!(!output.contains("@IF_POSITION@"));
                assert!(!output.contains("@END_POSITION@"));
            }
        }
    }
}
