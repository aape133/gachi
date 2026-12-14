//! Recording the room, and the folder the files go to.

use super::*;

/// Where recordings go: the folder picked in the settings, or the default one (there or
/// not: see [`made_recordings_dir`]).
pub(super) fn recordings_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let picked = picked_dir(app);
    if picked.is_empty() {
        return default_recordings_dir(app);
    }
    Ok(std::path::PathBuf::from(&picked))
}

/// The recordings folder, made if it is not there (a picked one renamed or deleted is made
/// anew where it was, never put back to the default: the files would be where nobody looks
/// for them). Its drive not there (taken out): said, with the folder.
fn made_recordings_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = recordings_dir(app)?;
    std::fs::create_dir_all(&dir).map_err(|e| {
        tracing::warn!("recordings: the folder could not be made: {e}");
        gachi_lang::tr!("rec.folder_cant_make", path = dir.display())
    })?;
    Ok(dir)
}

/// Whether the drive `path` is on is there (a folder that is not can be made then).
fn drive_there(path: &std::path::Path) -> bool {
    use std::path::Component;
    let root: std::path::PathBuf = path
        .components()
        .take_while(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        .collect();
    root.as_os_str().is_empty() || root.is_dir()
}

/// The folder picked in the settings ("": none, the default).
fn picked_dir(app: &AppHandle) -> String {
    app.state::<AppState>()
        .settings
        .lock()
        .unwrap()
        .rec_dir
        .clone()
}

/// Documents\gachi\<the language's name>.
fn default_recordings_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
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

/// A recording could not be written out since the window was closed (see
/// [`close_after_saving`]): it stays open, to say so.
static SAVE_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The window was closed and waits for a recording to be written out (see
/// [`close_after_saving`]).
static CLOSING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// One recording being written out, while this is kept. Begun before the room's lock is
/// let go: in between, a restart or an update saw nothing being written and went ahead.
pub struct Saving(());

impl Saving {
    pub fn begin() -> Self {
        SAVING.fetch_add(1, Ordering::SeqCst);
        Self(())
    }

    /// What came of it, told by the task writing it out while this is still kept: one
    /// that could not be written is remembered for a closing window (see
    /// [`close_after_saving`]). Told by whoever waited for that task, after this was let
    /// go, a window waiting in between found nothing being written and nothing gone
    /// wrong, and closed as if the files were written.
    pub fn ended<T>(&self, r: &Result<T, String>) {
        saved_as(r);
    }
}

impl Drop for Saving {
    fn drop(&mut self) {
        // (the task writing it out came apart: not written, as far as anyone can tell)
        if std::thread::panicking() {
            SAVE_FAILED.store(true, Ordering::SeqCst);
        }
        SAVING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What came of writing a recording out: one that could not be is remembered for a
/// closing window (see [`close_after_saving`]).
fn saved_as<T>(r: &Result<T, String>) {
    if r.is_err() {
        SAVE_FAILED.store(true, Ordering::SeqCst);
    }
}

/// Waits (blocking) until no recording is being written out: `true`; `false` if one
/// still is after `at_most` (`None`: for as long as it takes). It used to say neither, and
/// whoever waited went ahead after it as if the files were written.
pub fn wait_saved(at_most: Option<std::time::Duration>) -> bool {
    let until = at_most.map(|d| std::time::Instant::now() + d);
    if SAVING.load(Ordering::SeqCst) > 0 {
        tracing::info!("waiting for a recording to be written out");
    }
    while SAVING.load(Ordering::SeqCst) > 0 {
        if until.is_some_and(|u| std::time::Instant::now() >= u) {
            tracing::warn!("a recording is still being written out");
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    true
}

/// The window is being closed: `true` keeps it (the caller stops the close), when a
/// recording is being written out or still running (leaving finishes it). The page is
/// told (`close-wait`): it leaves the room as its button does, waits for the files
/// (`wait_saving`) and closes the app (`close_app`), or keeps the window to say what went
/// wrong (`stay_open`). Closed again meanwhile, it goes at once (and the files are waited
/// for a while on the way out, as before). Hidden at once, as it was, the window gave
/// the disk 15 seconds and the process ended under a file still being written.
pub fn close_after_saving(app: &AppHandle) -> bool {
    if CLOSING.swap(false, Ordering::SeqCst) {
        return false;
    }
    let state = app.state::<AppState>();
    // (the room's lock, if it is free at once: held, it may be a recording being stopped)
    let recording = state.session.try_lock().map_or(true, |s| {
        s.as_ref()
            .and_then(|s| s.engine.as_ref())
            .is_some_and(|e| e.is_recording())
    });
    if !recording && SAVING.load(Ordering::SeqCst) == 0 {
        return false;
    }
    SAVE_FAILED.store(false, Ordering::SeqCst);
    CLOSING.store(true, Ordering::SeqCst);
    let _ = app.emit("close-wait", ());
    true
}

/// A closing window (see [`close_after_saving`]): waits for the recordings being written
/// out, however long that takes; `false` if one could not be written.
#[tauri::command]
pub async fn wait_saving() -> bool {
    tauri::async_runtime::spawn_blocking(|| wait_saved(None))
        .await
        .unwrap_or(false)
        && !SAVE_FAILED.load(Ordering::SeqCst)
}

/// A closing window whose recordings are written out: the app ends (see
/// [`close_after_saving`]).
#[tauri::command]
pub fn close_app(app: AppHandle) {
    if CLOSING.load(Ordering::SeqCst) {
        app.exit(0);
    }
}

/// A closing window stays, to say what went wrong with a recording (see
/// [`close_after_saving`]): closed again, it waits anew if there is reason to.
#[tauri::command]
pub fn stay_open() {
    CLOSING.store(false, Ordering::SeqCst);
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

/// Starts/stops recording one file per person into the recordings folder
/// ([`recordings_dir`]), in a folder of its own: <date time> <room>.
#[tauri::command]
pub async fn set_recording(app: AppHandle, on: bool) -> Result<Value, String> {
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
        // (looked up here only: a folder gone meanwhile keeps a recording from starting, not
        // one under way from being stopped)
        let base = made_recordings_dir(&app)?;
        let dir = s.start_recording(base, format, mix)?;
        Ok(json!({ "recording": true, "dir": dir.display().to_string() }))
    } else {
        // the files are written out with the session let go: until they were (seconds, for a
        // long recording), the meters stood still and nothing in the room could be done
        let stopped = s
            .stop_recording_begin()
            .unwrap_or_else(|| Err(gachi_lang::tr!("app.not_recording")));
        let stopped = stopped.map(|files| (files, Saving::begin()));
        drop(guard);
        let r = match stopped {
            Ok((files, saving)) => tauri::async_runtime::spawn_blocking(move || {
                let r = files.finish();
                saving.ended(&r);
                r
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string())),
            Err(e) => Err(e),
        };
        // (one that could not be stopped)
        saved_as(&r);
        let v = recording_json(r);
        if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
            return Err(e.to_string());
        }
        Ok(v)
    }
}

/// The settings' recordings folder: where they go now (`path`), whether it was picked
/// (`picked`; else it is the default, `defaultPath`), whether a picked one is not there
/// (`missing`: made when recording starts) and whether its drive is not either
/// (`driveMissing`: it cannot be).
#[tauri::command]
pub fn recordings_folder(app: AppHandle) -> Value {
    let picked = picked_dir(&app);
    let default = default_recordings_dir(&app).ok();
    let shown = |p: &std::path::Path| p.display().to_string();
    let at = std::path::Path::new(&picked);
    let missing = !picked.is_empty() && !at.is_dir();
    json!({
        "path": if picked.is_empty() { default.as_deref().map(shown) } else { Some(picked.clone()) },
        "picked": !picked.is_empty(),
        "missing": missing,
        "driveMissing": missing && !drive_there(at),
        "defaultPath": default.as_deref().map(shown),
    })
}

/// The settings' "Change…": Windows' own folder picker, over the app's window. The folder
/// picked is kept (and the settings sent to the page); cancelled: `null`.
#[tauri::command]
pub async fn pick_recordings_folder(app: AppHandle) -> Result<Option<String>, String> {
    let start = recordings_dir(&app).ok();
    let title = gachi_lang::tr!("settings.rec_folder_pick");
    // (the window's handle as a number: the picker runs on a thread of its own)
    #[cfg(windows)]
    let owner = app
        .get_webview_window("main")
        .and_then(|w| w.hwnd().ok())
        .map(|h| h.0 as isize);
    #[cfg(not(windows))]
    let owner = None;
    let picked = tauri::async_runtime::spawn_blocking(move || {
        crate::folder_pick::pick(owner, start.as_deref(), &title)
    })
    .await
    .map_err(|e| e.to_string())??;
    let Some(dir) = picked else {
        return Ok(None);
    };
    let dir = dir.display().to_string();
    let state = app.state::<AppState>();
    let s = {
        let mut g = state.settings.lock().unwrap();
        g.rec_dir = dir.clone();
        g.clone()
    };
    state.save_settings();
    let _ = app.emit("settings", &s);
    tracing::info!("recordings: a folder of the user's own");
    Ok(Some(dir))
}

/// Opens the recordings folder in Explorer/Finder.
#[tauri::command]
pub fn open_recordings(app: AppHandle) -> Result<(), String> {
    let dir = made_recordings_dir(&app)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A folder's drive: there (made then, if the folder is not), or not (taken out).
    #[test]
    fn a_folder_s_drive_is_told() {
        let here = std::env::temp_dir().join(format!("gachi-no-such-{}", std::process::id()));
        assert!(!here.exists());
        assert!(drive_there(&here), "a folder not there, on a drive that is");
        // (a drive letter nobody has, if one is free)
        let gone = (b'B'..=b'Z')
            .rev()
            .map(|d| std::path::PathBuf::from(format!("{}:\\", d as char)))
            .find(|p| !p.exists());
        if let Some(gone) = gone {
            assert!(
                !drive_there(&gone.join("녹음")),
                "{} is not there",
                gone.display()
            );
        }
    }

    /// Waiting tells the files written from a wait that ran out: a restart or an update
    /// went ahead after it either way. (One test: the count is the process's.)
    #[test]
    fn waiting_tells_written_from_still_writing() {
        assert!(wait_saved(Some(Duration::ZERO)), "nothing is being written");
        let saving = Saving::begin();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(saving);
        });
        let t = Instant::now();
        assert!(
            !wait_saved(Some(Duration::from_millis(100))),
            "still being written"
        );
        assert!(t.elapsed() < Duration::from_millis(300));
        assert!(wait_saved(None), "written, however long it took");
        assert!(t.elapsed() >= Duration::from_millis(350));
        writer.join().unwrap();

        // one that could not be written is remembered for a closing window
        SAVE_FAILED.store(false, Ordering::SeqCst);
        saved_as(&Ok::<(), String>(()));
        assert!(!SAVE_FAILED.load(Ordering::SeqCst));
        saved_as(&Err::<(), String>("the disk is full".into()));
        assert!(SAVE_FAILED.load(Ordering::SeqCst));

        // the last file not written, a while on: a closing window waiting for it is told
        // (`wait_saving`, which the page asks before it closes the app)
        SAVE_FAILED.store(false, Ordering::SeqCst);
        let saving = Saving::begin();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            saving.ended(&Err::<(), String>("the disk is full".into()));
            drop(saving);
            // (whoever waited for this task hears of it later still)
            std::thread::sleep(Duration::from_millis(300));
        });
        assert!(
            !tauri::async_runtime::block_on(wait_saving()),
            "not written"
        );
        writer.join().unwrap();
        // ...and written, it closes
        SAVE_FAILED.store(false, Ordering::SeqCst);
        let saving = Saving::begin();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            saving.ended(&Ok::<(), String>(()));
        });
        assert!(tauri::async_runtime::block_on(wait_saving()), "written");
        writer.join().unwrap();

        // the task writing it out came apart: not written
        SAVE_FAILED.store(false, Ordering::SeqCst);
        let saving = Saving::begin();
        let writer = std::thread::spawn(move || {
            let _saving = saving;
            panic!("(a test: the task writing a recording out comes apart)");
        });
        assert!(writer.join().is_err());
        assert!(!tauri::async_runtime::block_on(wait_saving()), "came apart");
        SAVE_FAILED.store(false, Ordering::SeqCst);
    }
}
