//! Read compiled metadata without executing application code.
use anyhow::{Context, Result, bail, ensure};
use camino::{Utf8Path, Utf8PathBuf};
use config::View;
use heck::ToUpperCamelCase;
use std::collections::HashMap;
use std::fs;

mod config;
mod manifest;
use uniffi_meta::{Metadata, MetadataGroup, Type};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Language {
    Swift,
    Kotlin,
}

/// A type as UniFFI spells it in the language of `view`.
fn native(ty: &Type, view: &View) -> Result<String> {
    use Type::*;
    let swift = matches!(view.language, Language::Swift);
    let pair = |s: &str, k: &str| if swift { s.to_owned() } else { k.to_owned() };
    let nested = |t: &Type| native(t, view);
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
        Enum { module_path, name }
        | Record { module_path, name }
        | Object {
            module_path, name, ..
        }
        | CallbackInterface { module_path, name }
        | Custom {
            module_path, name, ..
        } => view.type_label(module_path, name),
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
    fn render(&self, view: &View, template: &str) -> Result<String> {
        let list = match self.value {
            Type::Sequence { inner_type } if !self.paged => Some(native(inner_type, view)?),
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
                    .map(|ty| native(ty, view))
                    .transpose()?
                    .unwrap_or_default(),
            )
            .replace("@ITEM_KEY@", &item_key)
            .replace("@PASS_KEY@", if list.is_some() { ", itemKey" } else { "" })
            .replace("@UPDATED@", reuse)
            .replace("@NAME@", &self.name.to_upper_camel_case())
            .replace("@KEY@", &native(self.key, view)?)
            .replace(
                "@PLACEHOLDER@",
                &format!("{}?", native(self.value, view)?.trim_end_matches('?')),
            )
            .replace("@VALUE@", &native(self.value, view)?)
            .replace("@ERROR@", &native(self.error, view)?))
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
    fn render(&self, view: &View, template: &str) -> Result<String> {
        let (capture, call) = match (view.language, self.traced) {
            (Language::Swift, false) => ("", "command.runCommand(⟨input: ⟩input)"),
            (Language::Swift, true) => (
                "let parent = WhitTracing.current\n        ",
                "parent.map { command.runCommandTraced(⟨input: ⟩input, ⟨parent: ⟩$0) } ?? command.runCommand(⟨input: ⟩input)",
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
            .replace("@INPUT@", &native(self.input, view)?)
            .replace("@ERROR@", &native(self.error, view)?)
            .replace(
                "@OUTPUT@",
                &self
                    .output
                    .map(|ty| native(ty, view))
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
/// `config` maps a crate name to its uniffi.toml, as UniFFI resolves it.
pub fn generate(
    library: &Utf8Path,
    out: &Utf8Path,
    component: Option<&str>,
    config: &dyn Fn(&str) -> Option<Utf8PathBuf>,
) -> Result<()> {
    let metadata = uniffi_bindgen::macro_metadata::extract_from_library(library)?;
    let files = render(
        metadata,
        component,
        &[Language::Swift, Language::Kotlin],
        config,
    )?;
    fs::create_dir_all(out)?;
    for (_, name, contents) in files {
        fs::write(out.join(name), contents)?;
    }
    Ok(())
}

/// Render only the requested clients, using the records already read by Whit Build.
/// `config` maps a crate name to its uniffi.toml, as UniFFI resolves it.
pub fn render(
    metadata: Vec<Metadata>,
    component: Option<&str>,
    languages: &[Language],
    config: &dyn Fn(&str) -> Option<Utf8PathBuf>,
) -> Result<Vec<(Language, &'static str, String)>> {
    let mut groups = uniffi_meta::create_metadata_groups(&metadata);
    uniffi_meta::group_metadata(&mut groups, metadata)?;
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
        } else if exports_whit_trace(group) {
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
    let trace = exports_whit_trace(group);
    if !trace && groups.values().any(exports_whit_trace) {
        eprintln!(
            "warning: whit_tracing::export!() is in another crate. Move it next to the models to generate the native tracing helpers"
        );
    }
    let settings = settings(&groups, config)?;
    let mut views = Vec::new();
    for &language in languages {
        let view = View::new(&groups, &settings, &group.namespace.crate_name, language)?;
        let problems = problems(&view, &found, &writes, trace)?;
        if !problems.is_empty() {
            bail!(
                "uniffi.toml does not fit the generated Whit files:\n  {}",
                problems.join("\n  ")
            );
        }
        views.push(view);
    }
    let files = sources(&views, &found, &writes, trace)?;
    println!(
        "Generated {} query models and {} actions for {ns}",
        found.len(),
        writes.len()
    );
    Ok(files)
}

/// Render only the native tracing helpers, for builds without query models.
/// Returns nothing unless exactly one selected component exports WhitTrace.
/// A language whose uniffi.toml changes what the helpers call is skipped
/// with a warning.
pub fn render_tracing(
    metadata: Vec<Metadata>,
    component: Option<&str>,
    languages: &[Language],
    config: &dyn Fn(&str) -> Option<Utf8PathBuf>,
) -> Result<Vec<(Language, &'static str, String)>> {
    let mut groups = uniffi_meta::create_metadata_groups(&metadata);
    uniffi_meta::group_metadata(&mut groups, metadata)?;
    let mut traced = groups
        .iter()
        .filter(|(name, group)| component.is_none_or(|n| n == *name) && exports_whit_trace(group));
    let (Some((_, group)), None) = (traced.next(), traced.next()) else {
        return Ok(Vec::new());
    };
    let settings = match settings(&groups, config) {
        Ok(settings) => settings,
        Err(error) => {
            eprintln!("warning: skipping the native tracing helpers: {error:#}");
            return Ok(Vec::new());
        }
    };
    let mut views = Vec::new();
    for &language in languages {
        let checked = View::new(&groups, &settings, &group.namespace.crate_name, language)
            .and_then(|view| Ok((problems(&view, &[], &[], true)?, view)));
        match checked {
            Ok((problems, view)) if problems.is_empty() => views.push(view),
            Ok((problems, _)) => eprintln!(
                "warning: skipping the {language:?} tracing helpers because uniffi.toml does not fit them:\n  {}",
                problems.join("\n  ")
            ),
            Err(error) => {
                eprintln!("warning: skipping the {language:?} tracing helpers: {error:#}")
            }
        }
    }
    sources(&views, &[], &[], true)
}

/// Read uniffi.toml for every crate in the library, as UniFFI finds it.
fn settings(
    groups: &HashMap<String, MetadataGroup>,
    config: &dyn Fn(&str) -> Option<Utf8PathBuf>,
) -> Result<HashMap<String, config::Settings>> {
    groups
        .keys()
        .map(|name| {
            Ok((
                name.clone(),
                config::Settings::read(config(name).as_deref())?,
            ))
        })
        .collect()
}

fn file_name(language: Language) -> &'static str {
    match language {
        Language::Swift => "WhitModels.swift",
        Language::Kotlin => "WhitModels.kt",
    }
}

/// Settings that would make the generated files fail to compile: keys
/// Whit does not know, and renames or exclusions of what the files use.
fn problems(
    view: &View,
    models: &[Model<'_>],
    actions: &[Action<'_>],
    trace: bool,
) -> Result<Vec<String>> {
    let file = file_name(view.language);
    let uses = manifest::uses(&view.component, view.language, models, actions, trace);
    config::ensure_present(view, &uses)?;
    let mut found: Vec<String> = view
        .unknown()
        .into_iter()
        .map(|key| {
            format!(
                "{key} is not a UniFFI 0.33 setting, so Whit cannot tell whether it changes what {file} calls. Remove it, or update Whit if a newer UniFFI added it"
            )
        })
        .collect();
    found.extend(view.conflicts(&uses, file));
    Ok(found)
}

/// Resolve the label markers in Swift templates. `⟨label: ⟩` is an
/// argument label at a call. `⟪_ ⟫` drops a parameter's label in a
/// conformance. UniFFI omits both with omit_argument_labels.
fn swift_labels(source: &str, omit: bool) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(i) = rest.find(['⟨', '⟪']) {
        out.push_str(&rest[..i]);
        let call = rest[i..].starts_with('⟨');
        let close = if call { '⟩' } else { '⟫' };
        let body = &rest[i + '⟨'.len_utf8()..];
        let end = body.find(close).expect("unclosed label marker");
        if call != omit {
            out.push_str(&body[..end]);
        }
        rest = &body[end + close.len_utf8()..];
    }
    out.push_str(rest);
    out
}

/// Match the bridge from whit_tracing::export!() by the shape the helpers
/// call, not by its name alone.
fn exports_whit_trace(group: &MetadataGroup) -> bool {
    let trace = |ty: &Type| matches!(ty, Type::Object { name, .. } if name == "WhitTrace");
    let mut object = false;
    let mut constructor = false;
    let mut event = false;
    let mut sink = false;
    for item in &group.items {
        match item {
            Metadata::Object(o) if o.name == "WhitTrace" => object = true,
            Metadata::Constructor(c) if c.self_name == "WhitTrace" && c.name == "new" => {
                constructor = matches!(c.inputs.as_slice(), [operation, parent]
                    if operation.ty == Type::String
                        && matches!(&parent.ty, Type::Optional { inner_type } if trace(inner_type)));
            }
            Metadata::Method(m) if m.self_name == "WhitTrace" && m.name == "event" => {
                event = matches!(m.inputs.as_slice(), [name] if name.ty == Type::String);
            }
            Metadata::TraitMethod(m) if m.trait_name == "WhitLogSink" && m.name == "write_line" => {
                sink = matches!(m.inputs.as_slice(), [line] if line.ty == Type::String);
            }
            _ => {}
        }
    }
    object && constructor && event && sink
}

fn sources(
    views: &[View],
    models: &[Model<'_>],
    actions: &[Action<'_>],
    trace: bool,
) -> Result<Vec<(Language, &'static str, String)>> {
    let mut files = Vec::new();
    let header = "// Generated by whit-query-bindgen. Regenerate after changing the Rust API.\n";
    // Without models or actions, skip the WhitQuery import and Compose file.
    let query = !models.is_empty() || !actions.is_empty();
    // The application's own types, which may live in other crates or be
    // custom types that need imports.
    let mut types: Vec<&Type> = Vec::new();
    for m in models {
        types.extend([m.key, m.value, m.error]);
        types.extend(m.anchor);
    }
    for a in actions {
        types.extend([a.input, a.error]);
        types.extend(a.output);
    }
    // Helpers depend only on WhitTrace, so custom exports can use them too.
    let trace = trace || actions.iter().any(|action| action.traced);
    for view in views {
        let language = view.language;
        let imports: String = view
            .imports(&types)
            .iter()
            .map(|i| format!("{i}\n"))
            .collect();
        match language {
            Language::Swift => {
                let mut swift = format!("{header}import Foundation\n{imports}");
                if query {
                    swift += "#if canImport(SwiftUI) || WHIT_OBSERVATION\nimport Observation\n#endif\n#if canImport(WhitQuery)\nimport WhitQuery\n#endif\n";
                }
                if trace {
                    swift += include_str!("trace.swift");
                }
                for model in models {
                    let template = if model.paged {
                        include_str!("pages.swift")
                    } else {
                        include_str!("query.swift")
                    };
                    swift += &model.render(view, template)?;
                }
                for action in actions {
                    swift += &action.render(view, include_str!("action.swift"))?;
                }
                let swift = swift_labels(&swift, view.omit_labels());
                files.push((language, file_name(language), swift));
            }
            Language::Kotlin => {
                let package = view.package(&view.component);
                let mut kotlin = format!(
                    "{header}package {package}\n\n{}import kotlinx.coroutines.*\nimport kotlinx.coroutines.flow.*\n{imports}",
                    if query { "import whit.query.*\n" } else { "" }
                );
                let mut compose = format!(
                    "{header}package {package}\n\nimport whit.query.*\nimport androidx.compose.runtime.*\nimport androidx.compose.foundation.lazy.LazyListState\nimport kotlinx.coroutines.flow.MutableStateFlow\n{imports}"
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
                    kotlin += &model.render(view, flow)?;
                    compose += &model.render(view, state)?;
                }
                for action in actions {
                    kotlin += &action.render(view, include_str!("action.kt"))?;
                    compose += &action.render(view, include_str!("remember.kt"))?;
                }
                files.push((language, file_name(language), kotlin));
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
            let views: Vec<_> = languages.iter().map(|&l| View::plain(l, "demo")).collect();
            sources(&views, std::slice::from_ref(&model), &[], false)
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

    fn param(name: &str, ty: Type) -> uniffi_meta::FnParamMetadata {
        uniffi_meta::FnParamMetadata {
            name: name.into(),
            ty,
            pass_by: uniffi_meta::PassBy::Value,
            optional: false,
            default: None,
        }
    }

    /// The records whit_tracing::export!() produces, or only the object.
    fn tracing_only(crate_name: &str, complete: bool) -> Vec<Metadata> {
        let object = Type::Object {
            module_path: crate_name.into(),
            name: "WhitTrace".into(),
            imp: uniffi_meta::ObjectImpl::Struct,
        };
        let mut items = vec![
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
        ];
        if complete {
            items.push(Metadata::Constructor(uniffi_meta::ConstructorMetadata {
                module_path: crate_name.into(),
                self_name: "WhitTrace".into(),
                name: "new".into(),
                orig_name: None,
                is_async: false,
                inputs: vec![
                    param("operation", Type::String),
                    param(
                        "parent",
                        Type::Optional {
                            inner_type: Box::new(object),
                        },
                    ),
                ],
                throws: None,
                checksum: None,
                docstring: None,
            }));
            items.push(Metadata::Method(uniffi_meta::MethodMetadata {
                module_path: crate_name.into(),
                self_name: "WhitTrace".into(),
                name: "event".into(),
                orig_name: None,
                is_async: false,
                inputs: vec![param("name", Type::String)],
                return_type: None,
                throws: None,
                takes_self_by_arc: false,
                checksum: None,
                docstring: None,
            }));
            items.push(Metadata::CallbackInterface(
                uniffi_meta::CallbackInterfaceMetadata {
                    module_path: crate_name.into(),
                    name: "WhitLogSink".into(),
                    docstring: None,
                },
            ));
            items.push(Metadata::TraitMethod(uniffi_meta::TraitMethodMetadata {
                module_path: crate_name.into(),
                trait_name: "WhitLogSink".into(),
                index: 0,
                name: "write_line".into(),
                orig_name: None,
                is_async: false,
                inputs: vec![param("line", Type::String)],
                return_type: None,
                throws: None,
                takes_self_by_arc: false,
                checksum: None,
                docstring: None,
            }));
        }
        items
    }

    fn no_config(_: &str) -> Option<Utf8PathBuf> {
        None
    }

    #[test]
    fn a_component_with_only_tracing_gets_helpers() {
        let both = [Language::Swift, Language::Kotlin];
        let files = render(tracing_only("app", true), None, &both, &no_config).unwrap();
        let names: Vec<_> = files.iter().map(|(_, name, _)| *name).collect();
        // No query models, so no Compose adapters or WhitQuery imports.
        assert_eq!(names, ["WhitModels.swift", "WhitModels.kt"]);
        assert!(files[0].2.contains("enum WhitTracing"));
        assert!(!files[0].2.contains("WhitQuery"));
        assert!(files[1].2.contains("package uniffi.app\n"));
        assert!(files[1].2.contains("fun currentWhitTrace"));
        assert!(!files[1].2.contains("import whit.query"));
        let named = render(
            tracing_only("app", true),
            Some("app"),
            &[Language::Swift],
            &no_config,
        );
        assert_eq!(named.unwrap().len(), 1);
        let plain = render_tracing(tracing_only("app", true), None, &both, &no_config).unwrap();
        assert_eq!(plain, files);
        let other = render_tracing(tracing_only("app", true), Some("other"), &both, &no_config);
        assert!(other.unwrap().is_empty());
    }

    #[test]
    fn a_type_named_whit_trace_is_not_the_bridge() {
        let both = [Language::Swift, Language::Kotlin];
        assert!(render(tracing_only("app", false), None, &both, &no_config).is_err());
        let plain = render_tracing(tracing_only("app", false), None, &both, &no_config);
        assert!(plain.unwrap().is_empty());
    }

    #[test]
    fn helpers_follow_the_uniffi_configuration() {
        let dir = std::env::temp_dir().join(format!("whit-bindgen-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.join("uniffi.toml")).unwrap();
        let config = |_: &str| Some(path.clone());
        let both = [Language::Swift, Language::Kotlin];

        fs::write(
            &path,
            "[bindings.kotlin]\npackage_name = \"com.example.editor\"\n",
        )
        .unwrap();
        let files = render_tracing(tracing_only("app", true), None, &both, &config).unwrap();
        assert!(
            files[1].2.starts_with("// Generated")
                && files[1].2.contains("\npackage com.example.editor\n")
        );

        // Renaming what the helpers call breaks them, so skip or refuse.
        fs::write(
            &path,
            "[bindings.kotlin.rename]\n\"WhitTrace.event\" = \"mark\"\n",
        )
        .unwrap();
        let files = render_tracing(tracing_only("app", true), None, &both, &config).unwrap();
        assert_eq!(
            files.iter().map(|f| f.1).collect::<Vec<_>>(),
            ["WhitModels.swift"]
        );
        let error = render(tracing_only("app", true), None, &both, &config).unwrap_err();
        assert!(error.to_string().contains("WhitTrace.event"), "{error}");

        fs::write(
            &path,
            "[bindings.swift]\nexclude = [\"install_whit_tracing\"]\n",
        )
        .unwrap();
        let files = render_tracing(tracing_only("app", true), None, &both, &config).unwrap();
        assert_eq!(
            files.iter().map(|f| f.1).collect::<Vec<_>>(),
            ["WhitModels.swift", "WhitModels.kt"]
        );

        // Unrelated renames keep working.
        fs::write(&path, "[bindings.swift.rename]\n\"Other\" = \"Renamed\"\n").unwrap();
        assert_eq!(
            render(tracing_only("app", true), None, &both, &config)
                .unwrap()
                .len(),
            2
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn swift_label_markers_follow_omit_argument_labels() {
        let source = "f(⟨key: ⟩key) func g(⟪_ ⟫line: String)";
        assert_eq!(
            swift_labels(source, false),
            "f(key: key) func g(line: String)"
        );
        assert_eq!(swift_labels(source, true), "f(key) func g(_ line: String)");
    }

    #[test]
    fn exported_trace_emits_helpers_without_traced_commands() {
        let helpers = |trace| {
            let views = [
                View::plain(Language::Swift, "demo"),
                View::plain(Language::Kotlin, "demo"),
            ];
            sources(&views, &[], &[], trace)
                .unwrap()
                .into_iter()
                .map(|(_, _, contents)| {
                    contents.contains("enum WhitTracing")
                        || contents.contains("fun currentWhitTrace")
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
        assert_eq!(
            native(&rows, &View::plain(Language::Swift, "demo")).unwrap(),
            "[UInt32?]"
        );
        assert_eq!(
            native(&rows, &View::plain(Language::Kotlin, "demo")).unwrap(),
            "List<UInt?>"
        );
        let map = Type::Map {
            key_type: Box::new(Type::String),
            value_type: Box::new(rows),
        };
        assert_eq!(
            native(&map, &View::plain(Language::Swift, "demo")).unwrap(),
            "[String: [UInt32?]]"
        );
        assert_eq!(
            native(&map, &View::plain(Language::Kotlin, "demo")).unwrap(),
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
                .render(
                    &View::plain(Language::Kotlin, "demo"),
                    include_str!("query.kt"),
                )
                .unwrap();
            let compose = model
                .render(
                    &View::plain(Language::Kotlin, "demo"),
                    include_str!("state.kt"),
                )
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
                .render(
                    &View::plain(Language::Swift, "demo"),
                    include_str!("pages.swift"),
                )
                .unwrap();
            let kotlin = model
                .render(
                    &View::plain(Language::Kotlin, "demo"),
                    include_str!("pages.kt"),
                )
                .unwrap();
            let compose = model
                .render(
                    &View::plain(Language::Kotlin, "demo"),
                    include_str!("lazy.kt"),
                )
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
