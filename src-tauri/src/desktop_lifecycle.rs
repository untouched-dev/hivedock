//! Headless server preferences replacing the former desktop window/tray lifecycle.
//!
//! Kept so existing settings views and API clients receive consistent responses
//! without any native window, WebView, or system tray dependencies.

use crate::web_runtime::AppHandle;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseBehavior {
    Ask,
    #[default]
    Background,
    Exit,
}

#[derive(Clone, Serialize)]
pub struct DesktopPreferences {
    close_behavior: CloseBehavior,
    close_pending: bool,
    tray_available: bool,
}

fn server_snapshot() -> DesktopPreferences {
    DesktopPreferences {
        close_behavior: CloseBehavior::Background,
        close_pending: false,
        tray_available: false,
    }
}

pub fn setup(_app: &AppHandle) {}

pub fn desktop_preferences_get(_app: AppHandle, _language: Option<String>) -> DesktopPreferences {
    server_snapshot()
}

pub fn desktop_preferences_set(
    _app: AppHandle,
    _close_behavior: CloseBehavior,
) -> Result<DesktopPreferences, String> {
    Ok(server_snapshot())
}

pub fn desktop_close_cancel(_app: AppHandle) {}

pub fn desktop_close_resolve(
    _app: AppHandle,
    _action: CloseBehavior,
) -> Result<DesktopPreferences, String> {
    Ok(server_snapshot())
}
