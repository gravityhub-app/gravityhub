//! Thin runtime abstraction decoupling core backend modules from the Tauri GUI crate.
//!
//! When built with `--features gui` (desktop app), delegates directly to `tauri::async_runtime`
//! and `tauri::Emitter`. When built with `--no-default-features --features headless` (`gravityhubd`),
//! runs purely on `tokio::spawn` with zero GTK / WebKit / tray dependencies.

use crate::daemon::SharedState;
use serde::Serialize;
use std::future::Future;

#[cfg(feature = "gui")]
pub type AppHandle = tauri::AppHandle;

#[cfg(not(feature = "gui"))]
#[derive(Clone, Debug, Default)]
pub struct AppHandle;

#[cfg(feature = "gui")]
pub fn spawn<F>(future: F)
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let _ = tauri::async_runtime::spawn(future);
}

#[cfg(not(feature = "gui"))]
pub fn spawn<F>(future: F)
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let _ = tokio::spawn(future);
}

#[cfg(feature = "gui")]
pub fn emit_event<S: Serialize + Clone>(state: &SharedState, event: &str, payload: S) {
    use tauri::Emitter;
    if let Some(app) = state.app_handle.get() {
        let _ = app.emit(event, payload);
    }
}

#[cfg(not(feature = "gui"))]
pub fn emit_event<S: Serialize + Clone>(_state: &SharedState, _event: &str, _payload: S) {}

pub fn is_headless() -> bool {
    !cfg!(feature = "gui")
}
