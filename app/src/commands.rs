//! Tauri commands called from ui/backend.js (TauriBackend).

use crate::session::{self, Intent, Session};
use crate::settings::Settings;
use crate::view::{CreateOpts, PeerPatch, RoomView, SelfPatch};
use crate::AppState;
use gachi_engine::{list_devices as engine_devices, HostChoice, FADER_MAX_DB, FADER_MIN_DB};
use gachi_proto::code;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Emitter, Manager, State};

mod devices;
mod network;
mod recording;
mod room;
mod settings;

pub use devices::*;
pub use network::*;
pub use recording::*;
pub use room::*;
pub use settings::*;

/// How long the app waits, on its way out, for a recording being written out.
pub const SAVE_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Starts the app again (a setting that only applies at start, like GPU acceleration).
/// Leaves the room first, so the others hear we left rather than wait for us to go silent.
#[tauri::command]
pub async fn restart_app(app: AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    // a recording still being written out (stopped, or its room left, just before): not
    // under it. Not written by then, nothing happens, and the page says why
    let saved = tauri::async_runtime::spawn_blocking(|| wait_saved(Some(SAVE_WAIT)))
        .await
        .unwrap_or(false);
    if !saved {
        return Err(gachi_lang::tr!("rec.still_saving"));
    }
    let old = state.session.lock().await.take();
    // (letting go of the room finishes a recording's files, and the device waits on its
    // driver: off the async runtime. Once the room is let go the app starts again, after
    // whatever is being written out, however long that takes)
    let _ = tauri::async_runtime::spawn_blocking(move || {
        drop(old);
        wait_saved(None);
    })
    .await;
    drop(state.preview.lock().await.take());
    // let the goodbye packets go out
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    app.restart();
}

/// The page has drawn itself with the saved settings: show the window.
#[tauri::command]
pub fn window_ready(app: AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// The app's version, for the settings' "about" page.
#[tauri::command]
pub fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Where the source is (shown and opened from the settings' "about" page).
pub const REPOSITORY: &str = "https://github.com/aape133/gachi";

/// Opens the project's page in the browser (this one address only: the page cannot ask
/// for another).
#[tauri::command]
pub fn open_repo() -> Result<(), String> {
    std::process::Command::new("explorer")
        .arg(REPOSITORY)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Opens the feature guide in the browser: FEATURES.md on GitHub, in the app's language
/// (one of these addresses only: the page cannot ask for another).
#[tauri::command]
pub fn open_features() -> Result<(), String> {
    std::process::Command::new("explorer")
        .arg(features_url(gachi_lang::get()))
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// The feature guide in `lang` (a language code, "ko-KR"): FEATURES.md is Korean, the
/// others FEATURES_en.md, FEATURES_ja.md; English for any other.
fn features_url(lang: &str) -> String {
    let file = match lang.get(..2) {
        Some("ko") => "FEATURES.md",
        Some("ja") => "FEATURES_ja.md",
        _ => "FEATURES_en.md",
    };
    format!("{REPOSITORY}/blob/main/{file}")
}

/// Is a newer version out? (asks GitHub for the latest release; see `update`)
#[tauri::command]
pub async fn check_update() -> Result<Option<crate::update::Update>, String> {
    let r = crate::update::check().await;
    match &r {
        Ok(Some(u)) => tracing::info!(version = %u.version, "a newer version is out"),
        Ok(None) => tracing::info!("update check: this is the latest"),
        Err(e) => tracing::info!(error = %e, "update check failed"),
    }
    r
}

/// Installs the latest release: downloads its installer, checks its signature and starts
/// it (see `update`), then closes so that the installer can replace the app; the installer
/// starts the new version. Not from a room: the others would hear us go silent.
/// Progress: `update-progress` events, `{ done, total }` in bytes of the installer.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state.session.lock().await.is_some() || state.entering() {
        return Err(gachi_lang::tr!("update.leave_room_first"));
    }
    // no room is entered until this is over (the window may be closed meanwhile)
    struct Updating<'a>(&'a std::sync::atomic::AtomicBool);
    impl Drop for Updating<'_> {
        fn drop(&mut self) {
            self.0.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
    state
        .updating
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let _updating = Updating(&state.updating);
    let events = app.clone();
    let mut told = 0usize;
    let mut progress = move |done: usize, total: Option<usize>| {
        // (a few hundred events for the whole download, not one per read)
        if done < told || done - told >= 64 * 1024 || Some(done) == total {
            told = done;
            let _ = events.emit("update-progress", json!({ "done": done, "total": total }));
        }
    };
    let ready = crate::update::fetch(&mut progress).await.map_err(|e| {
        tracing::info!(error = %e, "update failed");
        e
    })?;
    // (one that had begun before the download did: kept, not closed under it)
    if state.session.lock().await.is_some() || state.entering() {
        return Err(gachi_lang::tr!("update.leave_room_first"));
    }
    // (a recording still being written out, from a room left just before: finished first.
    // Not by then, the installer does not run under it)
    let saved = tauri::async_runtime::spawn_blocking(|| wait_saved(Some(SAVE_WAIT)))
        .await
        .unwrap_or(false);
    if !saved {
        return Err(gachi_lang::tr!("update.wait_saving"));
    }
    ready.run()?;
    tracing::info!(version = %ready.version, "update: the installer runs, closing");
    drop(state.preview.lock().await.take());
    app.exit(0);
    Ok(())
}

/// Opens the latest release's page in the browser (this one address only).
#[tauri::command]
pub fn open_release() -> Result<(), String> {
    std::process::Command::new("explorer")
        .arg(format!("{REPOSITORY}/releases/latest"))
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Opens the folder with the log files (to send one along with a problem report).
#[tauri::command]
pub fn open_logs() -> Result<(), String> {
    let dir = crate::log_dir().ok_or_else(|| gachi_lang::tr!("app.cant_find_log"))?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::process::Command::new("explorer")
        .arg(&dir)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The feature guide opens in the app's language: Korean, Japanese, English for
    /// the rest; always on the project's own page.
    #[test]
    fn the_feature_guide_is_in_the_app_s_language() {
        let at = |f: &str| format!("https://github.com/aape133/gachi/blob/main/{f}");
        assert_eq!(features_url("ko-KR"), at("FEATURES.md"));
        assert_eq!(features_url("ja-JP"), at("FEATURES_ja.md"));
        assert_eq!(features_url("en-US"), at("FEATURES_en.md"));
        assert_eq!(features_url("de"), at("FEATURES_en.md"));
        assert_eq!(features_url(""), at("FEATURES_en.md"));
    }
}
