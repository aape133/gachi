//! Recording the room, and the folder the files go to.

use super::*;

pub(super) fn recordings_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let docs = app
        .path()
        .document_dir()
        .map_err(|e| gachi_lang::tr!("app.cant_find_documents", e))?;
    let base = docs.join("gachi");
    // the folder is named in the user's language; one already there (an earlier
    // version's "녹음", or another language's) keeps being used
    let names = ["녹음", "Recordings", "録音"];
    let mine = gachi_lang::tr!("rec.folder");
    let found = std::iter::once(mine.as_str())
        .chain(names)
        .map(|n| base.join(n))
        .find(|d| d.is_dir());
    Ok(found.unwrap_or_else(|| base.join(mine)))
}

/// Recordings being written out off the async runtime (after their stop button, leaving
/// the room, a device reopening): closing the window, starting the app again and an
/// update's installer wait for them (see [`wait_saved`]). Ended under them, a file kept
/// what was written so far, with a header that did not say so.
static SAVING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// One recording being written out, while this is kept.
pub struct Saving(());

impl Saving {
    pub fn begin() -> Self {
        SAVING.fetch_add(1, Ordering::SeqCst);
        Self(())
    }
}

impl Drop for Saving {
    fn drop(&mut self) {
        SAVING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Waits (blocking) until no recording is being written out, or `at_most` has passed (a
/// disk that hangs does not keep the app from ending).
pub fn wait_saved(at_most: std::time::Duration) {
    let until = std::time::Instant::now() + at_most;
    if SAVING.load(Ordering::SeqCst) > 0 {
        tracing::info!("waiting for a recording to be written out");
    }
    while SAVING.load(Ordering::SeqCst) > 0 && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

pub fn recording_json(r: Result<gachi_engine::RecordingResult, String>) -> Value {
    match r {
        Ok(r) => json!({
            "recording": false,
            "dir": r.dir.display().to_string(),
            "files": r.files.len(),
            "seconds": r.seconds,
            "dropped": r.dropped_blocks,
        }),
        Err(e) => json!({ "recording": false, "error": e }),
    }
}

/// Starts/stops recording one WAV per person into Documents/gachi/녹음/<date time>/.
#[tauri::command]
pub async fn set_recording(app: AppHandle, on: bool) -> Result<Value, String> {
    let base = recordings_dir(&app)?;
    let state = app.state::<AppState>();
    let (format, mix) = {
        let g = state.settings.lock().unwrap();
        (g.rec_format(), g.rec_mix)
    };
    let mut guard = state.session.lock().await;
    let s = guard
        .as_mut()
        .ok_or_else(|| gachi_lang::tr!("app.join_room_record"))?;
    if on {
        let dir = s.start_recording(base, format, mix)?;
        Ok(json!({ "recording": true, "dir": dir.display().to_string() }))
    } else {
        // the files are written out with the session let go: until they were (seconds, for a
        // long recording), the meters stood still and nothing in the room could be done
        let stopped = s
            .stop_recording_begin()
            .unwrap_or_else(|| Err(gachi_lang::tr!("app.not_recording")));
        drop(guard);
        let r = match stopped {
            Ok(files) => {
                let saving = Saving::begin();
                tauri::async_runtime::spawn_blocking(move || {
                    let _saving = saving;
                    files.finish()
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
            }
            Err(e) => Err(e),
        };
        let v = recording_json(r);
        if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
            return Err(e.to_string());
        }
        Ok(v)
    }
}

/// Opens the recordings folder in Explorer/Finder.
#[tauri::command]
pub fn open_recordings(app: AppHandle) -> Result<(), String> {
    let dir = recordings_dir(&app)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let opener = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .arg(&dir)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}
