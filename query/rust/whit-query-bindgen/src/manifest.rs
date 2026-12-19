//! What the templates call on the component's UniFFI API, per language.
//! Keep this in step with the templates: a test renders every template
//! against metadata from the macros and fails when an entry is missing.
use crate::config::{Member, Use};
use crate::{Action, Language, Model};

struct Uses<'a> {
    crate_name: &'a str,
    list: Vec<Use>,
}

impl Uses<'_> {
    fn add(&mut self, type_name: &str, member: Member) {
        self.list.push(Use {
            crate_name: self.crate_name.to_owned(),
            type_name: type_name.to_owned(),
            member,
        });
    }
    fn name(&mut self, ty: &str) {
        self.add(ty, Member::Name);
    }
    fn call(&mut self, ty: &str, method: &str, labels: &[&str]) {
        let labels = labels.iter().map(|l| (*l).to_owned()).collect();
        self.add(ty, Member::Call(method.to_owned(), labels));
    }
    fn fields(&mut self, ty: &str, fields: &[&str]) {
        for field in fields {
            self.add(ty, Member::Field((*field).to_owned()));
        }
    }
    fn variant(&mut self, ty: &str, variant: &str, fields: &[&str]) {
        let fields = fields.iter().map(|f| (*f).to_owned()).collect();
        self.add(ty, Member::Variant(variant.to_owned(), fields));
    }
}

/// Every type, member and Swift argument label that the generated files
/// spell. Application types (keys, values, errors) are named through
/// `View::type_label`, so their renames are followed and not listed here.
pub(crate) fn uses(
    crate_name: &str,
    language: Language,
    models: &[Model<'_>],
    actions: &[Action<'_>],
    trace: bool,
) -> Vec<Use> {
    let kotlin = language == Language::Kotlin;
    let mut u = Uses {
        crate_name,
        list: Vec::new(),
    };
    for m in models {
        let store = format!("{}Store", m.name);
        let wake = format!("{}Wake", m.name);
        let handle = m.name;
        let snapshot = format!("{}Snapshot", m.name);
        u.name(&store);
        u.name(&wake);
        u.call(&wake, "wake", &[]);
        for method in [
            "default_debounce_ms",
            "default_keep_previous",
            "default_loading_delay_ms",
            "run_one",
            "wake_after_ms",
            "take_changed",
            "discard",
            "refresh",
        ] {
            u.call(&store, method, &[]);
        }
        u.call(&store, "set_waker", &["callback"]);
        u.call(&store, "set_paused", &["paused"]);
        if kotlin {
            u.name(handle);
            u.call(&store, "clear_waker", &[]);
        }
        u.call(handle, "token", &[]);
        u.call(handle, "snapshot", &["applied"]);
        u.call(handle, "unsubscribe", &[]);
        u.fields(
            &snapshot,
            &["revision", "error", "previous", "reader_panicked"],
        );
        if m.paged {
            let rows = format!("{}Rows", m.name);
            u.call(&store, "observe_at", &["filter", "anchor"]);
            u.call(
                handle,
                "switch_filter",
                &["filter", "keep_previous", "debounce_ms"],
            );
            u.call(handle, "visible", &["revision", "start", "end"]);
            if m.position {
                u.call(&store, "position_anchor", &["filter", "token"]);
                u.call(handle, "position_at", &["revision", "index"]);
            }
            u.fields(&snapshot, &["updated", "loading"]);
            u.fields(
                &rows,
                &[
                    "items",
                    "has_before",
                    "has_after",
                    "anchor_index",
                    "anchor_exact",
                ],
            );
        } else {
            let payload = format!("{}Payload", m.name);
            let phase = format!("{}Phase", m.name);
            u.call(&store, "prefetch", &["key"]);
            u.call(&store, "invalidate", &["key"]);
            u.call(&store, "observe", &["key", "debounce_ms", "keep_previous"]);
            u.call(handle, "set_key", &["key"]);
            u.fields(&snapshot, &["payload", "phase"]);
            if kotlin {
                u.name(&payload);
                u.name(&phase);
            }
            u.variant(&payload, "Missing", &[]);
            u.variant(&payload, "Unchanged", &[]);
            // Swift binds the value by position, Kotlin reads the field.
            u.variant(&payload, "Updated", if kotlin { &["value"] } else { &[] });
            u.variant(&phase, "Queued", &[]);
            u.variant(&phase, "Fetching", &[]);
        }
    }
    for a in actions {
        let command = format!("{}Command", a.name);
        let outcome = format!("{}Outcome", a.name);
        u.name(&command);
        u.name(&outcome);
        u.call(&command, "rejects_overlap", &[]);
        u.call(&command, "run_command", &["input"]);
        if a.traced {
            u.call(&command, "run_command_traced", &["input", "parent"]);
        }
        u.variant(&outcome, "Busy", &[]);
        u.variant(&outcome, "Failed", if kotlin { &["reason"] } else { &[] });
        if !kotlin {
            u.variant(&outcome, "Success", &[]);
        }
    }
    if trace || actions.iter().any(|a| a.traced) {
        u.name("WhitTrace");
        u.call("WhitTrace", "new", &["operation", "parent"]);
        u.call("WhitTrace", "event", &["name"]);
        if !kotlin {
            u.name("WhitLogSink");
            u.call("WhitLogSink", "write_line", &["line"]);
        }
    }
    u.list.sort();
    u.list.dedup();
    u.list
}
