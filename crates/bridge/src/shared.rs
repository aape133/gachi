//! The region both processes map, and the ring copies in it: the same on every system (only
//! how the region is made and opened is the system's: see `os`).

use crate::os::Mapping;
use crate::{ring, Error, CHANNELS, MAGIC, RING_FRAMES, VERSION};
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const SAMPLES: usize = RING_FRAMES * CHANNELS;

/// One counter per cache line: the two processes write different ones on every block.
#[repr(C, align(64))]
pub(crate) struct Line(pub(crate) AtomicU64);

/// The region both processes map. Zeroed by the system when first created, which is a valid
/// state for every field (magic 0 = not set up yet).
#[repr(C)]
pub(crate) struct Shared {
    pub(crate) magic: AtomicU32,
    pub(crate) version: AtomicU32,
    pub(crate) app_pid: AtomicU32,
    pub(crate) sample_rate: AtomicU32,
    pub(crate) block_frames: AtomicU32,
    /// how loud the plugin passes the player's own sound through (f32 bits; the app's
    /// "own sound" fader). The plugin's own on/off switch comes on top.
    pub(crate) own_gain: AtomicU32,
    /// the plugin instance that owns the bridge (0 = none)
    pub(crate) owner: AtomicU64,
    /// last time another plugin instance found the bridge taken (it keeps asking twice a
    /// second): the app tells the player only one gachi plugin works at a time
    pub(crate) waiting_ms: AtomicU64,
    /// last block the plugin processed / the app looked in (system-wide ms clock)
    pub(crate) plugin_beat_ms: AtomicU64,
    pub(crate) app_beat_ms: AtomicU64,
    pub(crate) up_write: Line,
    pub(crate) up_read: Line,
    pub(crate) down_write: Line,
    pub(crate) down_read: Line,
    up: UnsafeCell<[f32; SAMPLES]>,
    down: UnsafeCell<[f32; SAMPLES]>,
}

/// Bytes in the region.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const SIZE: usize = std::mem::size_of::<Shared>();

impl Mapping {
    /// The layout check both sides make before using the region.
    pub(crate) fn check(&self) -> Result<(), Error> {
        let s = self.shared();
        if s.magic.load(Ordering::Acquire) != MAGIC {
            return Err(Error::BadMagic);
        }
        let theirs = s.version.load(Ordering::Relaxed);
        if theirs != VERSION {
            return Err(Error::Version {
                theirs,
                ours: VERSION,
            });
        }
        Ok(())
    }

    pub(crate) fn up(&self) -> *mut f32 {
        self.shared().up.get().cast()
    }

    pub(crate) fn down(&self) -> *mut f32 {
        self.shared().down.get().cast()
    }
}

/// Copies interleaved frames into `ring` from frame number `at` (wrapping at the end).
///
/// # Safety
/// `ring` points at a ring of `SAMPLES` floats, and frames `at..at+frames` are ours to write
/// (the reader is past them).
unsafe fn copy_in(ring: *mut f32, at: u64, src: &[f32]) {
    let frames = src.len() / CHANNELS;
    let (start, first) = ring::slot(at, frames);
    std::ptr::copy_nonoverlapping(src.as_ptr(), ring.add(start * CHANNELS), first * CHANNELS);
    std::ptr::copy_nonoverlapping(
        src.as_ptr().add(first * CHANNELS),
        ring,
        (frames - first) * CHANNELS,
    );
}

/// Copies interleaved frames out of `ring` from frame number `at`.
///
/// # Safety
/// As `copy_in`, for frames the writer has published.
unsafe fn copy_out(ring: *const f32, at: u64, dst: &mut [f32]) {
    let frames = dst.len() / CHANNELS;
    let (start, first) = ring::slot(at, frames);
    std::ptr::copy_nonoverlapping(
        ring.add(start * CHANNELS),
        dst.as_mut_ptr(),
        first * CHANNELS,
    );
    std::ptr::copy_nonoverlapping(
        ring,
        dst.as_mut_ptr().add(first * CHANNELS),
        (frames - first) * CHANNELS,
    );
}

/// Writes as many whole frames of `src` as fit; returns the frames written.
pub(crate) fn produce(ring: *mut f32, write: &Line, read: &Line, src: &[f32]) -> usize {
    let w = write.0.load(Ordering::Relaxed);
    let r = read.0.load(Ordering::Acquire);
    let room = ring::writable(w, r).unwrap_or(0);
    let n = (src.len() / CHANNELS).min(room);
    if n > 0 {
        // SAFETY: frames w..w+n are behind the reader's position + RING_FRAMES (checked above)
        // and only this side writes this ring.
        unsafe { copy_in(ring, w, &src[..n * CHANNELS]) };
        write.0.store(w + n as u64, Ordering::Release);
    }
    n
}

/// Reads up to `dst.len() / 2` frames; returns the frames read. Broken counters (the other
/// side was replaced) start over at the writer's position.
pub(crate) fn consume(ring: *const f32, write: &Line, read: &Line, dst: &mut [f32]) -> usize {
    let w = write.0.load(Ordering::Acquire);
    let r = read.0.load(Ordering::Relaxed);
    let Some(avail) = ring::readable(w, r) else {
        read.0.store(w, Ordering::Release);
        return 0;
    };
    let n = (dst.len() / CHANNELS).min(avail);
    if n > 0 {
        // SAFETY: frames r..r+n were published by the writer (Acquire above) and it will not
        // touch them until we move `read` past them.
        unsafe { copy_out(ring, r, &mut dst[..n * CHANNELS]) };
        read.0.store(r + n as u64, Ordering::Release);
    }
    n
}
