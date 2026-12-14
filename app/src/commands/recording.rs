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

/// A recording that ended on its own (the device reopened, the disk full), said with its
/// room (`session`, as `RoomView::session`): one of a room left meanwhile is not the room's
/// on the screen by then.
pub fn recording_event(r: Result<gachi_engine::RecordingResult, String>, session: u64) -> Value {
    let mut v = recording_json(r);
    v["session"] = json!(session);
    v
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
/// ([`recordings_dir`]), in a folder of its own: <date time> <room>. `session`: only that
/// room (see `RoomView::session`), not one entered since.
#[tauri::command]
pub async fn set_recording(
    app: AppHandle,
    on: bool,
    session: Option<u64>,
) -> Result<Value, String> {
    let state = app.state::<AppState>();
    let (format, mix) = {
        let g = state.settings.lock().unwrap();
        (g.rec_format(), g.rec_mix)
    };
    if on {
        return start_recording(&app, session, format, mix).await;
    }
    let mut guard = state.session.lock().await;
    let s = guard
        .as_mut()
        .filter(|s| session.is_none_or(|id| id == s.id()))
        .ok_or_else(|| gachi_lang::tr!("app.join_room_record"))?;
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

/// Starts recording, in a folder made for it. The folder is made with the room let go:
/// on a network drive, or a disk spinning up, that is seconds, and the mute and leaving
/// waited for it (they take the room). The room is the same one after, or nothing starts.
async fn start_recording(
    app: &AppHandle,
    session: Option<u64>,
    format: gachi_engine::RecFormat,
    mix: bool,
) -> Result<Value, String> {
    let state = app.state::<AppState>();
    let (id, folder, prefix) = {
        let guard = state.session.lock().await;
        let s = guard
            .as_ref()
            .filter(|s| session.is_none_or(|id| id == s.id()))
            .ok_or_else(|| gachi_lang::tr!("app.join_room_record"))?;
        let (folder, prefix) = s.recording_names_now();
        (s.id(), folder, prefix)
    };
    // (looked up here only: a folder gone meanwhile keeps a recording from starting, not
    // one under way from being stopped)
    let a = app.clone();
    let dir = tauri::async_runtime::spawn_blocking(move || {
        let base = made_recordings_dir(&a)?;
        new_recording_folder(&base, &folder)
            .map_err(|e| gachi_lang::tr!("rec.cant_create_recording", e))
    })
    .await
    .map_err(|e| e.to_string())??;
    let started = match state.session.lock().await.as_mut() {
        Some(s) if s.id() == id => s.start_recording(dir.clone(), prefix, format, mix),
        // (the room was left meanwhile)
        _ => Err(gachi_lang::tr!("app.join_room_record")),
    };
    if let Err(e) = started {
        // (empty: made for nothing)
        let _ = std::fs::remove_dir(&dir);
        return Err(e);
    }
    remember_made(&dir);
    Ok(json!({ "recording": true, "dir": dir.display().to_string() }))
}

/// A recording's own folder in `base`, made new: `folder`, else `folder (2)`, `(3)`… A
/// folder there already is never recorded into: another PC in the room, recording into the
/// same shared folder in the same minute, made it a moment ago (and the files of the two
/// would have the same names: the mix's, written over). Made, not looked for and then
/// made: two at the same moment could both find it not there.
pub(crate) fn new_recording_folder(
    base: &std::path::Path,
    folder: &str,
) -> std::io::Result<std::path::PathBuf> {
    for n in 1..=999 {
        let dir = match n {
            1 => base.join(folder),
            _ => base.join(format!("{folder} ({n})")),
        };
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!("{folder} (999)"),
    ))
}

/// The recordings' folders made this run (the newest thousand: a day of recording, each
/// a short path): those the "saved" messages may open. The page says which by its path, but
/// no other path is opened: what Explorer is handed it opens, a program too.
static MADE: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());
const MADE_KEPT: usize = 1000;

fn remember_made(dir: &std::path::Path) {
    keep_newest(&mut MADE.lock().unwrap(), dir, MADE_KEPT);
}

/// `dir` the newest of `made`, which keeps the newest `kept`.
fn keep_newest(made: &mut Vec<std::path::PathBuf>, dir: &std::path::Path, kept: usize) {
    made.retain(|d| d != dir);
    made.push(dir.to_path_buf());
    if made.len() > kept {
        made.drain(..made.len() - kept);
    }
}

/// `dir` is a recording's folder made this run, and a folder still.
fn openable(dir: &std::path::Path) -> bool {
    MADE.lock().unwrap().iter().any(|d| d == dir) && dir.is_dir()
}

/// The settings' recordings folder: where they go now (`path`), whether it was picked
/// (`picked`; else it is the default, `defaultPath`), whether a picked one is not there
/// (`missing`: made when recording starts) and whether its drive is not either
/// (`driveMissing`: it cannot be). Looked at off the window's thread: a network folder
/// whose server is gone takes seconds to say so, and the window stood still that long.
#[tauri::command]
pub async fn recordings_folder(app: AppHandle) -> Value {
    let picked = picked_dir(&app);
    let default = default_recordings_dir(&app).ok();
    let shown = |p: &std::path::Path| p.display().to_string();
    let path = if picked.is_empty() {
        default.as_deref().map(shown)
    } else {
        Some(picked.clone())
    };
    let at = std::path::PathBuf::from(&picked);
    let looked = picked.is_empty().then_some((false, false));
    let (missing, drive_missing) = match looked {
        Some(l) => l,
        None => tauri::async_runtime::spawn_blocking(move || {
            let missing = !at.is_dir();
            (missing, missing && !drive_there(&at))
        })
        .await
        .unwrap_or((false, false)),
    };
    json!({
        "path": path,
        "picked": !picked.is_empty(),
        "missing": missing,
        "driveMissing": drive_missing,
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

/// Opens the recordings folder in Explorer/Finder; `dir`: a recording's own (as its
/// "saved" message says it), where it was saved, whatever the folder in the settings is now.
/// Looked at (and made) off the window's thread, as `recordings_folder`.
#[tauri::command]
pub async fn open_recordings(app: AppHandle, dir: Option<String>) -> Result<(), String> {
    let dir = tauri::async_runtime::spawn_blocking(move || match dir {
        Some(d) => {
            let d = std::path::PathBuf::from(d);
            if !openable(&d) {
                return Err(gachi_lang::tr!(
                    "rec.saved_folder_missing",
                    path = d.display()
                ));
            }
            Ok(d)
        }
        None => made_recordings_dir(&app),
    })
    .await
    .map_err(|e| e.to_string())??;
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

    /// Each recording gets a folder of its own, made new: the same name taken (by this
    /// PC, or another recording into the same shared folder) gives the next number, many
    /// at the same moment get one each, and a folder there already is never one of them.
    #[test]
    fn a_recording_folder_is_always_a_new_one() {
        let base = std::env::temp_dir().join(format!("gachi-new-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("r (3)")).unwrap();
        let name = |p: &std::path::Path| p.file_name().unwrap().to_string_lossy().into_owned();
        let first = new_recording_folder(&base, "r").unwrap();
        let second = new_recording_folder(&base, "r").unwrap();
        let third = new_recording_folder(&base, "r").unwrap();
        assert_eq!(
            (name(&first), name(&second), name(&third)),
            ("r".into(), "r (2)".into(), "r (4)".into())
        );
        // 16 at the same moment (two PCs, a shared folder: the same, faster)
        let gate = std::sync::Arc::new(std::sync::Barrier::new(16));
        let made: Vec<_> = (0..16)
            .map(|_| {
                let (base, gate) = (base.clone(), gate.clone());
                std::thread::spawn(move || {
                    gate.wait();
                    new_recording_folder(&base, "same").unwrap()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        let apart: std::collections::HashSet<_> = made.iter().collect();
        std::fs::remove_dir_all(&base).ok();
        assert_eq!(apart.len(), 16, "one each: {made:?}");
    }

    /// A "saved" message opens its recording's folder: one made this run, a folder still;
    /// no other path the page might name.
    #[test]
    fn only_recording_folders_made_this_run_are_opened() {
        let base = std::env::temp_dir().join(format!("gachi-openable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let dir = new_recording_folder(&base, "rec").unwrap();
        assert!(!openable(&dir), "not one a recording was started in");
        remember_made(&dir);
        assert!(openable(&dir));
        assert!(!openable(&base), "the folder it is in: not one made");
        assert!(!openable(std::path::Path::new(
            "C:\\Windows\\System32\\cmd.exe"
        )));
        std::fs::remove_dir_all(&base).ok();
        assert!(!openable(&dir), "gone since");
    }

    /// The folders kept to open are the newest: one made again goes to the newest end,
    /// and past `kept`, the oldest go.
    #[test]
    fn the_newest_folders_are_kept_to_open() {
        let p = |n: usize| std::path::PathBuf::from(format!("rec {n}"));
        let mut made = Vec::new();
        for n in 0..5 {
            keep_newest(&mut made, &p(n), 3);
        }
        assert_eq!(made, [p(2), p(3), p(4)]);
        keep_newest(&mut made, &p(3), 3);
        assert_eq!(made, [p(2), p(4), p(3)]);
    }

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
