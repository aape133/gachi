//! The log file: one per launch in `%APPDATA%\app.gachi.desktop\logs`, on this PC only
//! (nothing is ever sent anywhere).
//!
//! - **Written on a thread of its own.** A line is handed over and the code that logged it
//!   goes on: the room's tick, the network and the DAW's thread never wait for the disk (a
//!   slow drive, or a virus scanner looking at the file). Lines are written in batches, at
//!   least once a second; warnings and errors at once, so the last of them is there when
//!   the app goes down.
//! - **Room for what matters.** The figures (`gachi::stats`) have a share of their own:
//!   once it is used up they stop, and what happens goes on being written. When the file
//!   is full, warnings and errors still get a little more room.
//! - **Short lines.** `14:03:05.123 INFO  net: peer connected id=2`: the time on the local
//!   clock to the millisecond (the date is a line of its own, at the start and when it
//!   changes), the level and the part of the app.
//! - **Kept by size.** The newest files are kept, up to [`KEEP_FILES`] and [`KEEP_BYTES`]
//!   together: a few short launches do not push out a long evening's log.

use crate::clock;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tracing::{Level, Metadata, Subscriber};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields, MakeWriter};
use tracing_subscriber::registry::LookupSpan;

/// A file holds this much at most of everything (a room left open for days, or a fault
/// that repeats, must not fill the disk) …
const LOG_MAX: usize = 3 * 1024 * 1024;
/// … of which the figures take this much at most …
const STATS_MAX: usize = 1024 * 1024;
/// … and past it, warnings and errors have this much more.
const URGENT_MORE: usize = 512 * 1024;
/// Files kept, the new one included …
const KEEP_FILES: usize = 10;
/// … and how much the older ones may take together.
const KEEP_BYTES: u64 = 6 * 1024 * 1024;
/// Lines waiting to be written; one that finds no room is counted and dropped (the log
/// never holds up the app).
const QUEUE: usize = 4096;
/// Lines are on the disk this long after they were logged at most.
const FLUSH_EVERY: Duration = Duration::from_secs(1);

/// What a line is, for the room it gets in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// the figures (`gachi::stats`)
    Stats,
    Plain,
    /// warnings and errors: written at once
    Urgent,
}

enum Msg {
    Line(Kind, Vec<u8>),
    /// write out what is waiting, then say so
    Flush(SyncSender<()>),
}

static SENDER: OnceLock<SyncSender<Msg>> = OnceLock::new();
/// lines dropped because the queue was full, not told in the file yet
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// Begins this launch's file in `dir`, after taking away the files that are no longer
/// kept. None: no file (the folder cannot be made or written).
pub fn open(dir: &Path) -> Option<File> {
    std::fs::create_dir_all(dir).ok()?;
    let mut old: Vec<(PathBuf, u64)> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "log"))
        .map(|e| (e.path(), e.metadata().map_or(0, |m| m.len())))
        .collect();
    // (the names begin with the time they were made: by name is oldest first)
    old.sort();
    for p in to_delete(&old) {
        let _ = std::fs::remove_file(p);
    }
    let name = format!("gachi-{}.log", clock::LocalTime::now().stamp());
    File::create(dir.join(name)).ok()
}

/// Of the files there (oldest first, with their sizes), those not kept: the newest are,
/// at most `KEEP_FILES - 1` of them (the new one makes it `KEEP_FILES`) and `KEEP_BYTES`
/// together. Once one is not kept, none older is.
fn to_delete(files: &[(PathBuf, u64)]) -> Vec<PathBuf> {
    let (mut kept, mut bytes, mut full) = (0, 0u64, false);
    let mut gone = Vec::new();
    for (p, len) in files.iter().rev() {
        if !full && kept < KEEP_FILES - 1 && bytes + len <= KEEP_BYTES {
            kept += 1;
            bytes += len;
        } else {
            full = true;
            gone.push(p.clone());
        }
    }
    gone
}

/// From now on the lines go into `file`, written by a thread of its own.
pub fn start(file: File) {
    let (tx, rx) = mpsc::sync_channel(QUEUE);
    if SENDER.set(tx).is_ok() {
        let _ = std::thread::Builder::new()
            .name("log".into())
            .spawn(move || write_out(rx, file));
    }
}

/// Writes out what is waiting, and waits for it up to `wait` (before the app ends, or
/// after a panic).
pub fn flush(wait: Duration) {
    let Some(tx) = SENDER.get() else { return };
    let (ack, done) = mpsc::sync_channel(1);
    if tx.try_send(Msg::Flush(ack)).is_ok() {
        let _ = done.recv_timeout(wait);
    }
}

/// The log thread: lines into the file as their share allows, in batches.
fn write_out(rx: Receiver<Msg>, file: File) {
    let mut out = BufWriter::with_capacity(64 * 1024, file);
    let mut budget = Budget::new();
    let mut flushed = Instant::now();
    let mut waiting = false;
    loop {
        match rx.recv_timeout(FLUSH_EVERY) {
            Ok(Msg::Line(kind, line)) => {
                let lost = DROPPED.swap(0, Ordering::Relaxed);
                if lost > 0 {
                    let _ = writeln!(
                        out,
                        "(log: {lost} lines dropped: more came than could be written)"
                    );
                }
                let admit = budget.admit(kind, line.len());
                if let Some(note) = admit.note {
                    let _ = writeln!(out, "{note}");
                }
                if admit.write {
                    let _ = out.write_all(&line);
                    waiting = true;
                }
                if kind == Kind::Urgent || flushed.elapsed() >= FLUSH_EVERY {
                    let _ = out.flush();
                    (flushed, waiting) = (Instant::now(), false);
                }
            }
            Ok(Msg::Flush(ack)) => {
                let _ = out.flush();
                (flushed, waiting) = (Instant::now(), false);
                let _ = ack.send(());
            }
            Err(RecvTimeoutError::Timeout) => {
                if waiting {
                    let _ = out.flush();
                    (flushed, waiting) = (Instant::now(), false);
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = out.flush();
                return;
            }
        }
    }
}

/// How much more of each kind a file takes.
#[derive(Debug)]
struct Budget {
    all: usize,
    stats: usize,
    urgent: usize,
    told_stats: bool,
    told_full: bool,
    told_end: bool,
}

/// What becomes of one line: written or not, and a note to write before it (once each).
#[derive(Debug, PartialEq, Eq)]
struct Admit {
    write: bool,
    note: Option<&'static str>,
}

impl Budget {
    fn new() -> Self {
        Self {
            all: LOG_MAX,
            stats: STATS_MAX,
            urgent: URGENT_MORE,
            told_stats: false,
            told_full: false,
            told_end: false,
        }
    }

    fn admit(&mut self, kind: Kind, len: usize) -> Admit {
        let once =
            |told: &mut bool, note: &'static str| (!std::mem::replace(told, true)).then_some(note);
        if len <= self.all && (kind != Kind::Stats || len <= self.stats) {
            self.all -= len;
            if kind == Kind::Stats {
                self.stats -= len;
            }
            return Admit {
                write: true,
                note: None,
            };
        }
        match kind {
            Kind::Stats if len <= self.all => Admit {
                write: false,
                note: once(
                    &mut self.told_stats,
                    "(log: the figures have used up their share of this file: no more of them in it)",
                ),
            },
            Kind::Urgent if len <= self.urgent => {
                self.urgent -= len;
                Admit {
                    write: true,
                    note: once(
                        &mut self.told_full,
                        "(log: this file is full: from here on, warnings and errors only)",
                    ),
                }
            }
            Kind::Urgent => Admit {
                write: false,
                note: once(&mut self.told_end, "(log: this file is full: nothing more is written to it)"),
            },
            _ => Admit {
                write: false,
                note: once(
                    &mut self.told_full,
                    "(log: this file is full: from here on, warnings and errors only)",
                ),
            },
        }
    }
}

fn kind_of(meta: &Metadata<'_>) -> Kind {
    if *meta.level() <= Level::WARN {
        Kind::Urgent
    } else if meta.target() == "gachi::stats" {
        Kind::Stats
    } else {
        Kind::Plain
    }
}

/// Where the log's lines go (for `tracing_subscriber`): to the log thread. In a debug
/// build to the console too.
#[derive(Clone, Copy, Default)]
pub struct ToFile;

/// One line as it is put together; handed over when done.
pub struct Pending {
    kind: Kind,
    line: Vec<u8>,
}

impl<'a> MakeWriter<'a> for ToFile {
    type Writer = Pending;

    fn make_writer(&'a self) -> Pending {
        Pending {
            kind: Kind::Plain,
            line: Vec::new(),
        }
    }

    fn make_writer_for(&'a self, meta: &Metadata<'_>) -> Pending {
        Pending {
            kind: kind_of(meta),
            line: Vec::with_capacity(160),
        }
    }
}

impl Write for Pending {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.line.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if self.line.is_empty() {
            return;
        }
        #[cfg(debug_assertions)]
        let _ = std::io::stderr().write_all(&self.line);
        if let Some(tx) = SENDER.get() {
            let line = std::mem::take(&mut self.line);
            if let Err(TrySendError::Full(_)) = tx.try_send(Msg::Line(self.kind, line)) {
                DROPPED.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// The lines' shape: `14:03:05.123 INFO  net: peer connected id=2`, and a `--- 2026-12-18 ---`
/// line first and whenever the date changes.
#[derive(Default)]
pub struct Lines {
    /// the date of the last line (yyyymmdd)
    day: AtomicU32,
}

impl<S, N> FormatEvent<S, N> for Lines
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut w: Writer<'_>,
        event: &tracing::Event<'_>,
    ) -> std::fmt::Result {
        let (t, ms) = clock::LocalTime::now_ms();
        let day = t.year as u32 * 10_000 + t.month as u32 * 100 + t.day as u32;
        if self.day.swap(day, Ordering::Relaxed) != day {
            writeln!(w, "--- {} ---", t.date())?;
        }
        let meta = event.metadata();
        write!(
            w,
            "{:02}:{:02}:{:02}.{:03} {:<5} {}: ",
            t.hour,
            t.minute,
            t.second,
            ms,
            meta.level().as_str(),
            area(meta.target())
        )?;
        ctx.field_format().format_fields(w.by_ref(), event)?;
        writeln!(w)
    }
}

/// The part of the app a line comes from, in a word.
fn area(target: &str) -> &str {
    match target {
        "gachi::stats" | "gachi::summary" => "stats",
        t if t.starts_with("gachi_net") => "net",
        t if t.starts_with("gachi_engine") => "audio",
        t if t.starts_with("gachi_bridge") => "daw",
        t if t.starts_with("gachi") => "app",
        t => t.split("::").next().unwrap_or(t),
    }
}

/// A panic goes into the log (what it said, where, on which thread) and the log is written
/// out, before what happened without this. (A crash that is not a panic: see `crashlog`.)
pub fn catch_panics() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let what = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "?".into());
        let at = info
            .location()
            .map_or_else(|| "?".into(), |l| format!("{}:{}", l.file(), l.line()));
        let current = std::thread::current();
        let thread = current.name().unwrap_or("unnamed");
        tracing::error!(thread, at, "panic: {what}");
        flush(Duration::from_millis(500));
        before(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn the_figures_stop_at_their_share_and_the_rest_goes_on() {
        let mut b = Budget::new();
        let line = 1000;
        let mut stats = 0;
        while b.admit(Kind::Stats, line).write {
            stats += line;
        }
        assert!(stats <= STATS_MAX && stats > STATS_MAX - line);
        // told once, then quietly dropped
        assert_eq!(
            b.admit(Kind::Stats, line),
            Admit {
                write: false,
                note: None
            }
        );
        assert!(b.admit(Kind::Plain, line).write);
    }

    #[test]
    fn a_full_file_takes_warnings_a_little_longer() {
        let mut b = Budget::new();
        assert!(b.admit(Kind::Plain, LOG_MAX).write);
        let full = b.admit(Kind::Plain, 100);
        assert!(!full.write && full.note.is_some());
        let first = b.admit(Kind::Urgent, 100);
        assert!(first.write);
        assert_eq!(
            first.note, None,
            "the note was given with the first plain line dropped"
        );
        let mut more = 0;
        while b.admit(Kind::Urgent, 1000).write {
            more += 1000;
        }
        assert!(more <= URGENT_MORE);
        assert_eq!(
            b.admit(Kind::Urgent, 1000),
            Admit {
                write: false,
                note: None
            }
        );
    }

    #[test]
    fn the_newest_files_are_kept_up_to_a_size() {
        let mb = 1024 * 1024;
        let f = |n: &str, len| (PathBuf::from(n), len);
        // short launches do not push out a long log
        let files: Vec<_> = (0..6).map(|i| f(&format!("{i}"), 2_000)).collect();
        assert!(to_delete(&files).is_empty());
        // more than KEEP_FILES - 1: the oldest go
        let files: Vec<_> = (0..12).map(|i| f(&format!("{i:02}"), 2_000)).collect();
        assert_eq!(to_delete(&files), ["02", "01", "00"].map(PathBuf::from));
        // by size: once one does not fit, nothing older is kept
        let files = vec![f("a", mb), f("b", 6 * mb), f("c", 1), f("d", 3 * mb)];
        assert_eq!(to_delete(&files), ["b", "a"].map(PathBuf::from));
    }

    #[test]
    fn the_log_thread_writes_what_it_is_handed() {
        let dir = std::env::temp_dir().join(format!("gachi-logtest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.log");
        let (tx, rx) = mpsc::sync_channel(16);
        let file = File::create(&path).unwrap();
        let writer = std::thread::spawn(move || write_out(rx, file));
        DROPPED.store(2, Ordering::Relaxed);
        tx.send(Msg::Line(Kind::Plain, b"one\n".to_vec())).unwrap();
        tx.send(Msg::Line(Kind::Stats, b"two\n".to_vec())).unwrap();
        let (ack, done) = mpsc::sync_channel(1);
        tx.send(Msg::Flush(ack)).unwrap();
        done.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "(log: 2 lines dropped: more came than could be written)\none\ntwo\n"
        );
        drop(tx);
        writer.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parts_of_the_app_in_a_word() {
        assert_eq!(area("gachi::stats"), "stats");
        assert_eq!(area("gachi::summary"), "stats");
        assert_eq!(area("gachi_net::recv::packets"), "net");
        assert_eq!(area("gachi_engine::engine::streams"), "audio");
        assert_eq!(area("gachi::session::room"), "app");
        assert_eq!(area("gachi"), "app");
        assert_eq!(area("tauri::manager"), "tauri");
    }

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn lines_are_short_and_dated_once() {
        let out = Shared::default();
        let to = out.clone();
        let sub = tracing_subscriber::fmt()
            .with_ansi(false)
            .event_format(Lines::default())
            .with_writer(move || to.clone())
            .finish();
        tracing::subscriber::with_default(sub, || {
            tracing::info!(target: "gachi_net::recv", id = 2, "peer connected");
            tracing::warn!(target: "gachi::session", "everyone went silent");
        });
        let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert!(
            lines[0].starts_with("--- 20") && lines[0].ends_with(" ---"),
            "{text}"
        );
        let time = |l: &str| {
            let t = &l[..12];
            t.as_bytes()[2] == b':' && t.as_bytes()[5] == b':' && t.as_bytes()[8] == b'.'
        };
        assert!(time(lines[1]) && time(lines[2]), "{text}");
        assert_eq!(&lines[1][12..], " INFO  net: peer connected id=2");
        assert_eq!(&lines[2][12..], " WARN  app: everyone went silent");
    }
}
