//! The plugin's end of the bridge to the gachi app: found, opened, and opened again when
//! the app comes or goes.

use super::*;

/* ───────────────────────── the bridge, kept connected in the background ───────────────────────── */

/// The plugin's end of the bridge, opened and re-opened by a background thread (opening makes
/// system calls: not for the DAW's audio thread). The audio thread only `try_lock`s it, and
/// passes the sound through when that fails, so the background thread keeps off the lock
/// while the audio thread reports all is well (else it would cost a block of the others'
/// sound now and then).
pub(super) struct Link {
    pub(super) end: Mutex<Option<Bridge>>,
    pub(super) stop: AtomicBool,
    /// blocks the audio thread exchanged with the app (it counts, the background thread
    /// looks whether the count moved)
    pub(super) blocks: AtomicU32,
    /// at the last block: still the owner, and the app alive
    pub(super) well: AtomicBool,
}

#[cfg(windows)]
pub(super) type Bridge = gachi_bridge::PluginEnd;

#[cfg(not(windows))]
pub(super) struct Bridge;

impl Link {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            end: Mutex::new(None),
            stop: AtomicBool::new(false),
            blocks: AtomicU32::new(0),
            well: AtomicBool::new(false),
        })
    }

    /// Keeps trying to open the app's bridge (twice a second) and lets go of it once the app
    /// is gone, until `stop` (and an unpark: no waiting out the pause).
    #[cfg(windows)]
    pub(super) fn run(self: Arc<Self>, id: u64) {
        let name = gachi_bridge::name();
        let mut gone_since: Option<Instant> = None;
        let mut seen_blocks = self.blocks.load(Relaxed);
        while !self.stop.load(Relaxed) {
            // the audio thread is exchanging blocks and all is well: nothing to do, and no
            // reason to take the lock it needs
            let blocks = self.blocks.load(Relaxed);
            let busy = blocks != seen_blocks;
            seen_blocks = blocks;
            if busy && self.well.load(Relaxed) {
                gone_since = None;
                std::thread::park_timeout(Duration::from_millis(500));
                continue;
            }
            let mut guard = self.end.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                None => {
                    if let Ok(end) = gachi_bridge::PluginEnd::open(&name, id) {
                        *guard = Some(end);
                        gone_since = None;
                    }
                }
                // another instance took over while we were not processing (bypassed):
                // let go, and ask again like any second instance
                Some(end) if !end.owns() => {
                    *guard = None;
                    gone_since = None;
                }
                Some(end) if !end.app_alive() => {
                    // the app quit (or left DAW mode): let the bridge go after a moment, so a
                    // new app (or another instance) finds it free
                    let since = *gone_since.get_or_insert_with(Instant::now);
                    if since.elapsed() > Duration::from_secs(2) {
                        *guard = None;
                        gone_since = None;
                    }
                }
                Some(_) => gone_since = None,
            }
            drop(guard);
            std::thread::park_timeout(Duration::from_millis(500));
        }
        *self.end.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    #[cfg(not(windows))]
    pub(super) fn run(self: Arc<Self>, _id: u64) {}
}

/// A number no other plugin instance in this or another DAW picks.
pub(super) fn instance_id() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(std::process::id() as u64);
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    h.finish() | 1 // never 0 (= no owner)
}
