//! The app's end of the bridge: makes the shared memory, waits for a plugin, and trades
//! blocks of sound with it.

use super::*;

/// The app's end: creates the bridge, waits for blocks from the plugin, sends the mix back.
pub struct AppEnd {
    pub(super) map: Mapping,
    pub(super) event: Event,
}

impl AppEnd {
    /// Creates (or, after an app restart, takes back) the bridge called `name`.
    pub fn create(name: &str) -> Result<Self, Error> {
        let (region, event_name) = names(name);
        // SAFETY: a pagefile-backed mapping of SIZE bytes with a NUL-terminated name.
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                SIZE as u32,
                region.as_ptr(),
            )
        };
        if handle.is_null() {
            return Err(Error::Os(last_error()));
        }
        let existed = last_error() == ERROR_ALREADY_EXISTS;
        let map = Mapping::map(handle)?;
        let s = map.shared();
        if existed && s.magic.load(Ordering::Acquire) != 0 {
            // a plugin kept the region of our previous run open: same layout, or refuse
            map.check()?;
        } else {
            s.version.store(VERSION, Ordering::Relaxed);
            s.magic.store(MAGIC, Ordering::Release);
        }
        // SAFETY: GetCurrentProcessId takes no arguments.
        s.app_pid
            .store(unsafe { GetCurrentProcessId() }, Ordering::Relaxed);
        // whatever the plugin sent while we were away is stale
        let w = s.up_write.0.load(Ordering::Acquire);
        s.up_read.0.store(w, Ordering::Release);
        s.app_beat_ms.store(now_ms(), Ordering::Release);
        s.own_gain.store(1.0f32.to_bits(), Ordering::Release);
        // SAFETY: an unnamed-security auto-reset event, initially unset, NUL-terminated name.
        let ev = unsafe { CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr()) };
        if ev.is_null() {
            return Err(Error::Os(last_error()));
        }
        Ok(Self {
            map,
            event: Event(ev),
        })
    }

    /// Waits up to `timeout_ms` for the plugin to hand over a block. Also counts as our
    /// heartbeat (the plugin sees whether the app is still there).
    pub fn wait(&self, timeout_ms: u32) -> bool {
        self.beat();
        self.event.wait(timeout_ms)
    }

    /// Marks the app as alive (call at least every few hundred ms).
    pub fn beat(&self) {
        self.map
            .shared()
            .app_beat_ms
            .store(now_ms(), Ordering::Release);
    }

    /// Frames the plugin has handed over and we have not read yet.
    pub fn up_available(&self) -> usize {
        let s = self.map.shared();
        ring::readable(
            s.up_write.0.load(Ordering::Acquire),
            s.up_read.0.load(Ordering::Relaxed),
        )
        .unwrap_or(0)
    }

    /// Reads the plugin's sound (interleaved stereo); returns the frames read.
    pub fn read_up(&self, dst: &mut [f32]) -> usize {
        let s = self.map.shared();
        consume(self.map.up(), &s.up_write, &s.up_read, dst)
    }

    /// Drops all but the newest `keep` frames from the plugin (after a stall: play current
    /// sound, not old). Returns the frames dropped.
    pub fn skip_up_to_latest(&self, keep: usize) -> usize {
        let s = self.map.shared();
        let w = s.up_write.0.load(Ordering::Acquire);
        let r = s.up_read.0.load(Ordering::Relaxed);
        let avail = ring::readable(w, r).unwrap_or(RING_FRAMES);
        let drop = avail.saturating_sub(keep);
        s.up_read
            .0
            .store(w - (avail - drop) as u64, Ordering::Release);
        drop
    }

    /// Hands the mix to the plugin; returns the frames that fit.
    pub fn write_down(&self, src: &[f32]) -> usize {
        let s = self.map.shared();
        produce(self.map.down(), &s.down_write, &s.down_read, src)
    }

    /// Frames we sent that the plugin has not taken yet.
    pub fn down_queued(&self) -> usize {
        let s = self.map.shared();
        ring::readable(
            s.down_write.0.load(Ordering::Relaxed),
            s.down_read.0.load(Ordering::Acquire),
        )
        .unwrap_or(0)
    }

    /// Another gachi plugin instance (a second track) asked for the bridge within
    /// `STALE_MS` and is waiting: it passes its sound through and sends nothing.
    pub fn plugin_waiting(&self) -> bool {
        let at = self.map.shared().waiting_ms.load(Ordering::Acquire);
        at != 0 && now_ms().saturating_sub(at) <= STALE_MS
    }

    /// A plugin owns the bridge and processed a block within `STALE_MS`.
    pub fn plugin_alive(&self) -> bool {
        let s = self.map.shared();
        s.owner.load(Ordering::Acquire) != 0
            && now_ms().saturating_sub(s.plugin_beat_ms.load(Ordering::Acquire)) <= STALE_MS
    }

    /// How loud the plugin passes the player's own sound through (0 = not at all).
    pub fn set_own_gain(&self, gain: f32) {
        let g = if gain.is_finite() {
            gain.clamp(0.0, 4.0)
        } else {
            0.0
        };
        self.map
            .shared()
            .own_gain
            .store(g.to_bits(), Ordering::Release);
    }

    /// The DAW's sample rate and block size as the plugin last reported them (0 = unknown).
    pub fn format(&self) -> (u32, u32) {
        let s = self.map.shared();
        (
            s.sample_rate.load(Ordering::Acquire),
            s.block_frames.load(Ordering::Acquire),
        )
    }
}
