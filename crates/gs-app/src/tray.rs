//! System tray: status colour, show/stop/quit menu, and the tray-is-optional
//! policy (GNOME hides tray icons by default, so the window is the primary
//! status surface and tray failures are logged, never fatal).

use std::sync::Mutex;

use gs_engine::{EngineCommand, EngineSnapshot, SessionState, StatusColor};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager};

use crate::state::AppState;

/// Id used for the tray icon and its menu events.
pub const TRAY_ID: &str = "main-tray";

/// Tray handle kept in managed state.
pub struct TrayHandle(pub Mutex<Option<tauri::tray::TrayIcon>>);

/// Creates the tray icon and its menu.
///
/// # Errors
///
/// Returns the Tauri error when the platform refuses to create the icon.
pub fn init(app: &AppHandle) -> tauri::Result<tauri::tray::TrayIcon> {
    let show = MenuItem::with_id(app, "show", "Show window", true, None::<&str>)?;
    let stop = MenuItem::with_id(app, "stop", "Stop session", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::new(app)?;
    menu.append(&show)?;
    menu.append(&stop)?;
    menu.append(&separator)?;
    menu.append(&quit)?;

    TrayIconBuilder::with_id(TRAY_ID)
        .icon(status_icon(StatusColor::Neutral))
        .tooltip("GoldSrc P2P - idle")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| match event.id.0.as_str() {
            "show" => show_window(app),
            "stop" => {
                if let Some(engine) = app.state::<AppState>().engine() {
                    let _ = engine.try_send(EngineCommand::Stop);
                }
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .build(app)
}

/// Brings the main window back from the tray.
pub fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Updates the tray icon colour and tooltip for a snapshot.
pub fn apply_status(app: &AppHandle, snapshot: &EngineSnapshot) {
    let Some(state) = app.try_state::<TrayHandle>() else {
        return;
    };
    let Ok(guard) = state.0.lock() else {
        return;
    };
    let Some(tray) = guard.as_ref() else {
        return;
    };
    let _ = tray.set_icon(Some(status_icon(snapshot.color)));
    let _ = tray.set_tooltip(Some(format!(
        "GoldSrc P2P - {}",
        state_label(snapshot.session)
    )));
}

fn state_label(state: SessionState) -> &'static str {
    match state {
        SessionState::Idle => "idle",
        SessionState::Preparing => "preparing",
        SessionState::Signaling => "waiting for players",
        SessionState::ConnectedViaRelay => "connected via relay",
        SessionState::UpgradingDirect => "upgrading to a direct path",
        SessionState::Active => "connected",
        SessionState::Degraded => "degraded",
        SessionState::Closed => "stopped",
    }
}

/// Builds a 32x32 status dot in the requested colour.
fn status_icon(color: StatusColor) -> Image<'static> {
    const SIZE: u32 = 32;
    const OUTER: f32 = 14.0;
    const INNER: f32 = 10.0;

    let [red, green, blue] = rgb(color);
    let mut rgba = vec![0_u8; (SIZE * SIZE * 4) as usize];
    let center = (SIZE as f32 - 1.0) / 2.0;

    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let distance = (dx * dx + dy * dy).sqrt();
            let offset = ((y * SIZE + x) * 4) as usize;
            if distance <= INNER {
                rgba[offset] = red;
                rgba[offset + 1] = green;
                rgba[offset + 2] = blue;
                rgba[offset + 3] = 255;
            } else if distance <= OUTER {
                // Anti-aliased rim so the dot does not look jagged.
                let alpha = ((OUTER - distance) / (OUTER - INNER) * 255.0) as u8;
                rgba[offset] = red;
                rgba[offset + 1] = green;
                rgba[offset + 2] = blue;
                rgba[offset + 3] = alpha;
            }
        }
    }

    Image::new_owned(rgba, SIZE, SIZE)
}

/// Parses `#rrggbb` into RGB; malformed input falls back to grey.
fn rgb(color: StatusColor) -> [u8; 3] {
    let hex = color.hex().as_bytes();
    if hex.len() != 7 || hex[0] != b'#' {
        return [0x8b, 0x94, 0x9e];
    }
    let channel = |index: usize| -> u8 {
        std::str::from_utf8(&hex[index..index + 2])
            .ok()
            .and_then(|text| u8::from_str_radix(text, 16).ok())
            .unwrap_or(0)
    };
    [channel(1), channel(3), channel(5)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_status_colour_parses_to_the_expected_rgb() {
        assert_eq!(rgb(StatusColor::Neutral), [0x8b, 0x94, 0x9e]);
        assert_eq!(rgb(StatusColor::Busy), [0x58, 0xa6, 0xff]);
        assert_eq!(rgb(StatusColor::Good), [0x3f, 0xb9, 0x50]);
        assert_eq!(rgb(StatusColor::Warning), [0xd2, 0x99, 0x22]);
        assert_eq!(rgb(StatusColor::Bad), [0xf8, 0x51, 0x49]);
    }

    #[test]
    fn status_icon_has_the_expected_size_and_opaque_center() {
        let icon = status_icon(StatusColor::Good);
        assert_eq!(icon.width(), 32);
        assert_eq!(icon.height(), 32);
        let rgba = icon.rgba();
        assert_eq!(rgba.len(), 32 * 32 * 4);
        let center = ((16 * 32 + 16) * 4) as usize;
        assert_eq!(rgba[center + 3], 255);
        assert_eq!(&rgba[center..center + 3], &[0x3f, 0xb9, 0x50]);
    }
}
