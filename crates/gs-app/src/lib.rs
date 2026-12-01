//! Tauri shell for the GoldSrc P2P launcher.
//!
//! The window, tray, and IPC layer are thin: all session logic lives in
//! `gs-engine`. Every command only enqueues work, so a stalled network or a
//! slow router can never freeze the UI.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod bindings;
mod commands;
mod state;
mod telemetry;
mod tray;
mod updater;

use gs_engine::SessionState;
use tauri::{Manager, WindowEvent};
use tracing_subscriber::EnvFilter;

use crate::state::AppState;

/// Writes the TypeScript bindings and returns.
///
/// Used by `cargo run -p gs-app -- --export-bindings` so the frontend can be
/// built without launching a window.
///
/// # Errors
///
/// Returns a message when the file cannot be written.
pub fn export_bindings() -> Result<(), String> {
    bindings::export(&bindings::builder())
}

/// Builds and runs the desktop app.
pub fn run() {
    init_tracing();

    let builder = bindings::builder();
    #[cfg(debug_assertions)]
    if let Err(error) = bindings::export(&builder) {
        tracing::warn!(%error, "could not export the TypeScript bindings");
    }

    let outcome = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_window(app);
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(AppState::new())
        .invoke_handler(builder.invoke_handler())
        .setup(move |app| {
            tracing::info!(
                target: "gs_app",
                version = env!("CARGO_PKG_VERSION"),
                // Without `devUrl` every build serves the bundled `ui/dist`, so a
                // missing UI shows up as a blank window, not a dead dev server.
                frontend = "bundled",
                "window ready"
            );
            // Telemetry is off unless the user opted in on a previous run; the
            // preference lives in the app config directory.
            let config_dir = app.path().app_config_dir().ok();
            let stored = telemetry::load(config_dir.as_deref());
            telemetry::configure(stored.into());
            tracing::info!(
                target: "gs_app",
                enabled = telemetry::is_enabled(),
                endpoint_configured = telemetry::ENDPOINT.is_some(),
                "telemetry preference loaded"
            );
            // The tray is a convenience, not the only status surface: on GNOME
            // it is hidden by default, and on any platform it may fail without
            // taking the window down.
            match tray::init(app.handle()) {
                Ok(tray) => {
                    app.manage(tray::TrayHandle(std::sync::Mutex::new(Some(tray))));
                }
                Err(error) => {
                    tracing::warn!(%error, "tray icon unavailable; the window is the status surface");
                    app.manage(tray::TrayHandle(std::sync::Mutex::new(None)));
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let session = window.state::<AppState>().snapshot().session;
                if !matches!(session, SessionState::Idle | SessionState::Closed) {
                    // Keep the session alive in the tray.
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .run(tauri::generate_context!());

    if let Err(error) = outcome {
        tracing::error!(%error, "the application window could not start");
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .try_init();
}
