//! **What `check` and `list` print**: plain text, one fact per line, every meaning in words.
//! No color, no escape sequences, no table drawn with box characters, and no line that means
//! something only by its indentation: each line names what it is about.

use std::collections::BTreeSet;

use ikigai_runtime_wasmtime::ArtifactStore;

use crate::declaration::{verb_name, world_name, Declaration};
use crate::grants::{holds, ConfigGrants};
use crate::host::start_notes;

fn scopes(set: &BTreeSet<String>) -> String {
    if set.is_empty() {
        "nothing".to_string()
    } else {
        set.iter().cloned().collect::<Vec<_>>().join(", ")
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
        Err(_) => "not in the store: add it before serving".to_string(),
    }
}

/// `check`: what each app would hold, beside what it asks for and what it is granted. Runs
/// nothing, compiles nothing.
pub fn check(declaration: &Declaration, grants: &ConfigGrants, store: &ArtifactStore) -> String {
    let mut out = String::new();
    let count = declaration.apps.len();
    out += &format!(
        "The declaration is valid. It names {count} app{}.\n",
        if count == 1 { "" } else { "s" }
    );
    match &grants.source {
        Some(path) => out += &format!("Grants were read from {}.\n", path.display()),
        None => out += "The config home has no grants file, so no app is granted anything.\n",
    }
    for app in declaration.apps.values() {
        let granted = grants.of(&app.name);
        let held = holds(granted, &app.ceiling);
        let held: BTreeSet<String> = held.scopes().cloned().unwrap_or_default();
        out += &format!("\nApp {}\n", app.name);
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
                "  Import bound: {import} to {} {target}\n",
                verb_name(*verb)
            );
        }
        out += &format!("  Writes: {}\n", scopes(&app.writes));
        out += &format!("  Pure: {}\n", if app.pure { "yes" } else { "no" });
        out += &format!("  Declaration asks for at most: {}\n", scopes(&app.ceiling));
        match granted {
            Some(granted) => out += &format!("  Config home grants: {}\n", scopes(granted)),
            None => out += "  Config home grants: no grant, so it runs with none\n",
        }
        out += &format!("  Holds before any caller: {}\n", scopes(&held));
        let refused: BTreeSet<String> = app
            .ceiling
            .iter()
            .filter(|s| !held.contains(*s))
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
                .filter(|s| !held.contains(*s))
                .cloned()
                .collect();
            if !unasked.is_empty() {
                out += &format!(
                    "  Granted but not asked for, so not held: {}\n",
                    scopes(&unasked)
                );
            }
        }
        out += "  Each call holds at most this, narrowed again by the caller.\n";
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
            out += &format!("{}\n", capitalize(&note));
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
            app.name,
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

fn capitalize(line: &str) -> String {
    let mut chars = line.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}
