//! The plugin's end of the bridge: opens what the app made and trades blocks of sound on
//! the host's audio thread.

use super::*;

/// The plugin's end: hands each block to the app and takes the mix back. Every method is
/// safe on the DAW's audio thread (no blocking, no allocation, one SetEvent per block).
pub struct PluginEnd {
    pub(super) map: Mapping,
    pub(super) event: Event,
    pub(super) id: u64,
    /// frames dropped because the app was not reading (it stalled or quit)
    pub overruns: u64,
}

impl PluginEnd {
    /// Opens the app's bridge and claims it for plugin instance `id` (non-zero, unique per
    /// instance). Not for the audio thread: it makes system calls that may take a while.
    pub fn open(name: &str, id: u64) -> Result<Self, Error> {
        assert_ne!(id, 0, "0 means no owner");
        let (region, event_name) = names(name);
        // SAFETY: NUL-terminated name; we ask for read/write access.
        let handle = unsafe { OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, region.as_ptr()) };
        if handle.is_null() {
            let e = last_error();
            return Err(if e == ERROR_FILE_NOT_FOUND {
                Error::NotRunning
            } else {
                Error::Os(e)
            });
        }
        let map = Mapping::map(handle)?;
        map.check()?;
        let s = map.shared();
        // claim it: free, ours already, or the owner went quiet
        loop {
            let cur = s.owner.load(Ordering::Acquire);
            let stale =
                now_ms().saturating_sub(s.plugin_beat_ms.load(Ordering::Acquire)) > STALE_MS;
            if cur != 0 && cur != id && !stale {
                // let the app know: the player may think this track is sent too
                s.waiting_ms.store(now_ms(), Ordering::Release);
                return Err(Error::Busy);
            }
            if s.owner
                .compare_exchange(cur, id, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break;
            }
        }
        s.plugin_beat_ms.store(now_ms(), Ordering::Release);
        // what the app mixed for an earlier owner is stale
        let w = s.down_write.0.load(Ordering::Acquire);
        s.down_read.0.store(w, Ordering::Release);
        // SAFETY: NUL-terminated name; rights to signal it.
        let ev = unsafe {
            OpenEventW(
                EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE,
                0,
                event_name.as_ptr(),
            )
        };
        if ev.is_null() {
            let e = last_error();
            s.owner.store(0, Ordering::Release);
            return Err(Error::Os(e));
        }
        Ok(Self {
            map,
            event: Event(ev),
            id,
            overruns: 0,
        })
    }

    /// Tells the app the DAW's sample rate and block size (call when they change).
    pub fn set_format(&self, sample_rate: u32, block_frames: u32) {
        let s = self.map.shared();
        s.sample_rate.store(sample_rate, Ordering::Release);
        s.block_frames.store(block_frames, Ordering::Release);
    }

    /// Still the owner. Another instance takes the bridge over when this one stops
    /// processing for `STALE_MS` (bypassed, track muted, DAW stopped): from then on this one
    /// must not send (two senders would interleave in one ring) and should let it go.
    pub fn owns(&self) -> bool {
        self.map.shared().owner.load(Ordering::Acquire) == self.id
    }

    /// Hands one block (interleaved stereo) to the app and wakes it. Frames that do not fit
    /// (the app stopped reading) are dropped and counted in `overruns`. Sends nothing once
    /// another instance took the bridge over (see [`owns`](Self::owns)).
    pub fn write_up(&mut self, src: &[f32]) -> usize {
        if !self.owns() {
            return 0;
        }
        let s = self.map.shared();
        s.plugin_beat_ms.store(now_ms(), Ordering::Release);
        let n = produce(self.map.up(), &s.up_write, &s.up_read, src);
        self.overruns += (src.len() / CHANNELS - n) as u64;
        self.event.set();
        n
    }

    /// Takes up to `dst.len() / 2` frames of the app's mix; returns the frames read (the
    /// rest of `dst` is left as it was).
    pub fn read_down(&mut self, dst: &mut [f32]) -> usize {
        if !self.owns() {
            return 0;
        }
        let s = self.map.shared();
        consume(self.map.down(), &s.down_write, &s.down_read, dst)
    }

    /// Frames of the app's mix waiting for us.
    pub fn down_available(&self) -> usize {
        let s = self.map.shared();
        ring::readable(
            s.down_write.0.load(Ordering::Acquire),
            s.down_read.0.load(Ordering::Relaxed),
        )
        .unwrap_or(0)
    }

    /// How loud to pass the player's own sound through, as the app asks (see
    /// [`AppEnd::set_own_gain`]). Checked here too: it goes into the DAW's mix, and the
    /// region is anyone's on this desktop to write.
    pub fn own_gain(&self) -> f32 {
        let g = f32::from_bits(self.map.shared().own_gain.load(Ordering::Acquire));
        if g.is_finite() {
            g.clamp(0.0, 4.0)
        } else {
            0.0
        }
    }

    /// The app is running and looked in within `STALE_MS`.
    pub fn app_alive(&self) -> bool {
        let s = self.map.shared();
        now_ms().saturating_sub(s.app_beat_ms.load(Ordering::Acquire)) <= STALE_MS
    }
}

impl Drop for PluginEnd {
    fn drop(&mut self) {
        // give the bridge back (if still ours) so another instance can take it at once
        let _ = self.map.shared().owner.compare_exchange(
            self.id,
            0,
            Ordering::AcqRel,
            Ordering::Relaxed,
        );
    }
}
