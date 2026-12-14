//! The gachi DAW plugin's core: put the plugin at the end of the track (or group, or master)
//! whose sound you want to play with others. Each block it
//!
//! 1. hands the block to the gachi app over the same-PC bridge (`gachi-bridge`): sent to
//!    the room as is (after the DAW's effects),
//! 2. waits a moment for the app's answer: the other players, mixed (usually back within
//!    microseconds: then played in this very block, no added delay),
//! 3. outputs your own sound (at the level gachi's "own sound" fader sets; the plugin's own
//!    "My sound" switch can turn it off) plus that mix.
//!
//! The order matters: the block is sent before the mix is added, so the others' sound never
//! goes back to them. Without the app (not running, or not in DAW mode) the plugin passes the
//! sound through unchanged and keeps looking for it in the background; no DAW thread ever
//! waits on that.
//!
//! This crate is that work and nothing of a plugin format: a format's wrapper (plugin/vst3,
//! built with Steinberg's VST 3 SDK; an Audio Unit one later) keeps the parameters ("Bypass",
//! "My sound"), the saved state and the bus layout, and calls the C functions below
//! (`include/gachi_plugin_core.h`) once per block. It builds on every system the bridge does
//! (see `gachi-bridge`): where there is no bridge yet, the plugin passes the sound through.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod block;
mod link;
#[cfg(all(test, windows))]
mod tests;

use block::*;
use link::*;

/// Longest the plugin waits for the app's mix: a quarter of the block, at most this much
/// (measured: the answer is back in ~5 µs, 45 µs at p99.9).
const MAX_WAIT: Duration = Duration::from_micros(300);

/// What [`Core::process`] did with the block (the C header's `GACHI_` values).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Outcome {
    /// the input went to the output as it was
    Passed = 0,
    /// your sound and the others' mix
    Mixed = 1,
    /// nothing to do (no frames, or a buffer missing): the output was not touched
    Untouched = 2,
    /// something went wrong inside: the output was left as the host gave it
    Failed = -1,
}

/// One plugin instance's core.
pub struct Core {
    link: Arc<Link>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// What only the audio thread touches (no host calls `process` concurrently with itself
    /// or with setup; the lock is only taken with `try_lock` there).
    audio: Mutex<Audio>,
}

impl Default for Core {
    fn default() -> Self {
        Self::new()
    }
}

impl Core {
    pub fn new() -> Self {
        Self {
            link: Link::new(),
            worker: Mutex::new(None),
            audio: Mutex::new(Audio {
                sample_rate: 48_000,
                missed: 0,
                own: f32::NAN,
                up: Vec::new(),
                down: Vec::new(),
            }),
        }
    }

    /// The host's sample rate and largest block: buffers are sized here, never on the audio
    /// thread.
    pub fn setup(&self, sample_rate: f64, max_block: i32) {
        let max = max_block.max(1) as usize;
        let mut a = self.audio.lock().unwrap_or_else(|e| e.into_inner());
        a.sample_rate = sample_rate.round() as u32;
        a.up = vec![0.0; max * 2];
        a.down = vec![0.0; max * 2];
    }

    /// Activated: start looking for the app. Deactivated: let go of the bridge at once.
    pub fn set_active(&self, active: bool) {
        if active {
            self.connect();
        } else {
            self.disconnect();
        }
    }

    /// Starts looking for the app (when the DAW activates us).
    fn connect(&self) {
        let mut w = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if w.is_none() {
            self.link.stop.store(false, Relaxed);
            let link = self.link.clone();
            let id = instance_id();
            *w = std::thread::Builder::new()
                .name("gachi-plugin-link".into())
                .spawn(move || link.run(id))
                .ok();
        }
    }

    /// Lets go of the bridge (deactivated or removed): another instance may take it.
    fn disconnect(&self) {
        self.link.stop.store(true, Relaxed);
        // (taken out first: joining while holding the lock would keep a `connect` from
        // another host thread waiting for as long as the link takes to stop)
        let worker = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(t) = worker {
            t.thread().unpark();
            let _ = t.join();
        }
    }

    /// One block (see the crate docs).
    ///
    /// # Safety
    /// `inputs` holds `in_channels` pointers and `outputs` `out_channels`, each to `frames`
    /// samples (null pointers are refused: [`Outcome::Untouched`]); an input and an output
    /// may be the same buffer.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn process(
        &self,
        inputs: *const *const f32,
        in_channels: i32,
        outputs: *const *mut f32,
        out_channels: i32,
        frames: i32,
        offline: bool,
        bypass: bool,
        own: bool,
    ) -> Outcome {
        let Some(block) = Block::of(inputs, in_channels, outputs, out_channels, frames) else {
            return Outcome::Untouched;
        };
        let n = block.n;
        // a render to a file runs faster than time: nothing to send to the room, and
        // nothing of the room to print into the file
        if offline {
            block.pass();
            return Outcome::Passed;
        }
        let Ok(mut a) = self.audio.try_lock() else {
            block.pass();
            return Outcome::Passed;
        };
        if bypass || a.up.len() < n * 2 {
            a.own = 1.0;
            block.pass();
            return Outcome::Passed;
        }
        // the bridge is being (re)opened right now, or there is no app: pass through
        // (at full level: when the app is back, the level moves from there)
        let Ok(mut guard) = self.link.end.try_lock() else {
            a.own = 1.0;
            block.pass();
            return Outcome::Passed;
        };
        let Some(end) = guard.as_mut() else {
            a.own = 1.0;
            block.pass();
            return Outcome::Passed;
        };
        // another instance has taken the bridge over (this one was bypassed, or its track
        // not processed, for a moment): its sound is not ours to send, nor its format ours
        // to tell. It went on giving the app its own rate and block size every block, and
        // played only its own sound at the app's level, until the background thread let
        // the bridge go: now its sound passes through, as with no app
        if !end.owns() {
            self.link.well.store(false, Relaxed);
            drop(guard);
            a.own = 1.0;
            block.pass();
            return Outcome::Passed;
        }
        block.read_into(&mut a.up);
        exchange(&mut a, end, n);
        let own = if own { end.own_gain() } else { 0.0 };
        // still ours and the app is there: the background thread need not look
        self.link.well.store(end.owns() && end.app_alive(), Relaxed);
        self.link.blocks.fetch_add(1, Relaxed);
        drop(guard);
        // (the level moves there over the block: a jump would click)
        let from = if a.own.is_nan() { own } else { a.own };
        a.own = own;
        block.write_mix(&a.up, &a.down, from, own);
        Outcome::Mixed
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.disconnect();
    }
}

/* ───────────────────────── the C functions (include/gachi_plugin_core.h) ───────────────────────── */

/// # Safety
/// None to keep: returns a core the caller frees with [`gachi_core_free`].
#[no_mangle]
pub extern "C" fn gachi_core_new() -> *mut Core {
    catch_unwind(|| Box::into_raw(Box::new(Core::new()))).unwrap_or(std::ptr::null_mut())
}

/// # Safety
/// `core` came from [`gachi_core_new`] and is not used after this (null is fine).
#[no_mangle]
pub unsafe extern "C" fn gachi_core_free(core: *mut Core) {
    if !core.is_null() {
        // (a panic while stopping the link thread must not unwind into the host)
        let _ = catch_unwind(AssertUnwindSafe(|| drop(Box::from_raw(core))));
    }
}

/// # Safety
/// `core` came from [`gachi_core_new`] (null is ignored).
#[no_mangle]
pub unsafe extern "C" fn gachi_core_setup(core: *mut Core, sample_rate: f64, max_block: i32) {
    if let Some(core) = core.as_ref() {
        let _ = catch_unwind(AssertUnwindSafe(|| core.setup(sample_rate, max_block)));
    }
}

/// # Safety
/// `core` came from [`gachi_core_new`] (null is ignored).
#[no_mangle]
pub unsafe extern "C" fn gachi_core_set_active(core: *mut Core, active: bool) {
    if let Some(core) = core.as_ref() {
        let _ = catch_unwind(AssertUnwindSafe(|| core.set_active(active)));
    }
}

/// # Safety
/// `core` came from [`gachi_core_new`]; the buffers as [`Core::process`] says.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn gachi_core_process(
    core: *mut Core,
    inputs: *const *const f32,
    in_channels: i32,
    outputs: *const *mut f32,
    out_channels: i32,
    frames: i32,
    offline: bool,
    bypass: bool,
    own: bool,
) -> i32 {
    let Some(core) = core.as_ref() else {
        return Outcome::Untouched as i32;
    };
    // a panic must not unwind into the host (it would take the DAW down with it): the
    // block is then left as the host gave it
    catch_unwind(AssertUnwindSafe(|| {
        core.process(
            inputs,
            in_channels,
            outputs,
            out_channels,
            frames,
            offline,
            bypass,
            own,
        )
    }))
    .unwrap_or(Outcome::Failed) as i32
}
