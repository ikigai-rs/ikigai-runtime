//! **What `check` and `list` print**: plain text, one fact per line, every meaning in words.
//! No color, no escape sequences, no table drawn with box characters, and no line that means
//! something only by its indentation: each line names what it is about.

use std::collections::BTreeSet;

use ikigai_runtime_wasmtime::ArtifactStore;

use crate::declaration::{escape, verb_name, world_name, Declaration};
use crate::grants::{holds, unusable, ConfigGrants};
use crate::host::start_notes;

fn scopes(set: &BTreeSet<String>) -> String {
    if set.is_empty() {
        "nothing".to_string()
    } else {
        set.iter().map(|s| escape(s)).collect::<Vec<_>>().join(", ")
    }
}

fn store_state(store: &ArtifactStore, digest: &ikigai_runtime::ArtifactDigest) -> String {
    match store.meta(digest) {
        Ok(held) => match held.kind() {
            Some(kind) => format!(
                "held in the store, {} bytes, a {}",
                held.size,
                kind.as_str()
            ),
            None => "held in the store, but damaged: add it again".to_string(),
        },
        Err(ikigai_core::Error::NotFound(_)) => {
            "not in the store: add it before serving".to_string()
        }
        Err(e) => {
            let why = escape(&crate::declaration::plain_error(&e));
            if why.contains("add it again") {
                format!("in the store but unreadable or damaged: {why}")
            } else {
                format!("in the store but unreadable or damaged: {why}; add it again")
            }
        }
    }
}

/// `check`: what each app would hold, beside what it asks for and what it is granted. This
/// function only prints; the binary's `check` prepares the declaration as `serve` would first,
/// which compiles each component and runs the `describe()` of one that exports
/// `ikigai:runtime/endpoint-api`, with no authority and under the fuel limit.
///
/// `served` is what preparing the declaration as `serve` would said: `Err` with the reason when
/// it cannot be served (an artifact missing or damaged, a write or binding naming nothing, a
/// route over an endpoint no app has).
pub fn check(
    declaration: &Declaration,
    grants: &ConfigGrants,
    store: &ArtifactStore,
    served: &Result<(), String>,
) -> String {
    let mut out = String::new();
    let count = declaration.apps.len();
    let apps = format!("{count} app{}", if count == 1 { "" } else { "s" });
    match served {
        Ok(()) => out += &format!("The declaration is valid and can be served. It names {apps}.\n"),
        Err(why) => {
            out += &format!(
                "The declaration is well formed but cannot be served. It names {apps}.\n\
                 Why it cannot be served: {}\n",
                escape(why)
            )
        }
    }
    match &grants.source {
        Some(path) => {
            out += &format!(
                "Grants were read from {}.\n",
                escape(&path.display().to_string())
            )
        }
        None => out += "The config home has no grants file, so no app is granted anything.\n",
    }
    for app in declaration.apps.values() {
        let granted = grants.of(&app.name);
        let held = holds(granted, &app.ceiling);
        let held: BTreeSet<String> = held.scopes().cloned().unwrap_or_default();
        out += &format!("\nApp {}\n", escape(&app.name));
        out += &format!(
            "  Artifact: {} ({})\n",
            app.artifact,
            store_state(store, &app.artifact)
        );
        out += &format!("  World: {}\n", world_name(app.world));
        if app.imports.is_empty() {
            out += "  Imports bound: none\n";
        }
        for (import, verb, target) in &app.imports {
            out += &format!(
                "  Import bound: {} to {} {}\n",
                escape(import),
                verb_name(*verb),
                escape(target)
            );
        }
        out += &format!("  Writes: {}\n", scopes(&app.writes));
        out += &format!("  Pure: {}\n", if app.pure { "yes" } else { "no" });
        out += &format!("  Declaration asks for at most: {}\n", scopes(&app.ceiling));
        match granted {
            Some(granted) => out += &format!("  Config home grants: {}\n", scopes(granted)),
            None => out += "  Config home grants: no grant, so it runs with none\n",
        }
        let usable: BTreeSet<String> = held
            .iter()
            .filter(|s| unusable(s, app.world).is_none())
            .cloned()
            .collect();
        out += &format!("  Holds before any caller: {}\n", scopes(&usable));
        // The artifact store's scopes are never held, whatever is granted or asked for: said once,
        // and left out of the two lines below, which would each be false about them.
        let stripped: BTreeSet<String> = app
            .ceiling
            .iter()
            .chain(granted.into_iter().flatten())
            .filter(|s| artifact_scope(s))
            .cloned()
            .collect();
        if !stripped.is_empty() {
            out += &format!(
                "  Stripped by the runtime from every app, so not held: {}\n",
                scopes(&stripped)
            );
        }
        let refused: BTreeSet<String> = app
            .ceiling
            .iter()
            .filter(|s| !held.contains(*s) && !artifact_scope(s))
            .cloned()
            .collect();
        if !refused.is_empty() {
            out += &format!(
                "  Asked for but not granted, so not held: {}\n",
                scopes(&refused)
            );
        }
        if let Some(granted) = granted {
            let unasked: BTreeSet<String> = granted
                .iter()
                .filter(|s| !held.contains(*s) && !artifact_scope(s))
                .cloned()
                .collect();
            if !unasked.is_empty() {
                out += &format!(
                    "  Granted but not asked for, so not held: {}\n",
                    scopes(&unasked)
                );
            }
        }
        let unserved: Vec<String> = held
            .iter()
            .filter_map(|s| unusable(s, app.world).map(|why| format!("{} ({why})", escape(s))))
            .collect();
        if !unserved.is_empty() {
            out += &format!(
                "  Held but not usable on this host: {}\n",
                unserved.join("; ")
            );
        }
        out += "  Each call holds at most this, narrowed again by the caller.\n";
        out += "  Purity is declared per app: rt:pure covers every export of the app.\n";
    }
    match &declaration.arrangement {
        Some(_) => {
            out += "\nRoutes: declared. They are built over the apps' endpoints when served.\n"
        }
        None => out += "\nRoutes: none declared. Each app answers under urn:runtime:app:{name}:.\n",
    }
    let notes = start_notes(grants, declaration);
    if !notes.is_empty() {
        out += "\n";
        for note in notes {
            out += &format!("{}\n", escape(&capitalize(&note)));
        }
    }
    out
}

/// `list`: one line per declared app.
pub fn list(declaration: &Declaration, store: &ArtifactStore) -> String {
    if declaration.apps.is_empty() {
        return "The declaration names no apps.\n".to_string();
    }
    let mut out = String::new();
    for app in declaration.apps.values() {
        out += &format!(
            "{}: {}, world {}, {}.\n",
            escape(&app.name),
            app.artifact,
            match app.world {
                ikigai_runtime_wasmtime::component::World::Endpoint => "endpoint",
                ikigai_runtime_wasmtime::component::World::App => "app",
            },
            store_state(store, &app.artifact)
        );
    }
    out
}

fn artifact_scope(scope: &str) -> bool {
    scope == ikigai_runtime_wasmtime::ARTIFACT_READ
        || scope == ikigai_runtime_wasmtime::ARTIFACT_WRITE
}

fn capitalize(line: &str) -> String {
    let mut chars = line.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}
