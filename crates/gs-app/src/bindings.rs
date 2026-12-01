//! Typed IPC bindings generated with tauri-specta.
//!
//! Bindings are exported on debug builds into the Svelte project so the
//! frontend imports the same command names and payload types the backend
//! expects. tauri-specta v2 is still a release candidate; the version is pinned
//! exactly in the workspace manifest.

use std::path::PathBuf;

use specta_typescript::Typescript;
use tauri_specta::Builder;

/// Registers every command exposed over IPC.
#[must_use]
pub fn builder() -> Builder<tauri::Wry> {
    crate::commands::builder()
}

/// Writes `ui/src/lib/bindings.ts`.
///
/// # Errors
///
/// Returns a message when the file cannot be written.
pub fn export(builder: &Builder<tauri::Wry>) -> Result<(), String> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("ui");
    path.push("src");
    path.push("lib");
    path.push("bindings.ts");
    builder
        .export(Typescript::default(), path)
        .map_err(|error| format!("{error:?}"))
}
