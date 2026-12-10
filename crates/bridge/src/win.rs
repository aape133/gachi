//! The shared memory region and the wake-up event, on Windows.

use crate::{ring, Error, CHANNELS, MAGIC, RING_FRAMES, STALE_MS, VERSION};
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcessId, OpenEventW, SetEvent, WaitForSingleObject,
    EVENT_MODIFY_STATE, SYNCHRONIZATION_SYNCHRONIZE,
};

mod app_end;
mod plugin_end;

pub use app_end::*;
pub use plugin_end::*;

const SAMPLES: usize = RING_FRAMES * CHANNELS;

/// One counter per cache line: the two processes write different ones on every block.
#[repr(C, align(64))]
struct Line(AtomicU64);

/// The region both processes map. Zeroed by the system when first created, which is a valid
/// state for every field (magic 0 = not set up yet).
#[repr(C)]
struct Shared {
    magic: AtomicU32,
    version: AtomicU32,
    app_pid: AtomicU32,
    sample_rate: AtomicU32,
    block_frames: AtomicU32,
    /// how loud the plugin passes the player's own sound through (f32 bits; the app's
    /// "own sound" fader). The plugin's own on/off switch comes on top.
    own_gain: AtomicU32,
    /// the plugin instance that owns the bridge (0 = none)
    owner: AtomicU64,
    /// last time another plugin instance found the bridge taken (it keeps asking twice a
    /// second): the app tells the player only one gachi plugin works at a time
    waiting_ms: AtomicU64,
    /// last block the plugin processed / the app looked in (system-wide ms clock)
    plugin_beat_ms: AtomicU64,
    app_beat_ms: AtomicU64,
    up_write: Line,
    up_read: Line,
    down_write: Line,
    down_read: Line,
    up: UnsafeCell<[f32; SAMPLES]>,
    down: UnsafeCell<[f32; SAMPLES]>,
}

const SIZE: usize = std::mem::size_of::<Shared>();

fn now_ms() -> u64 {
    // SAFETY: no arguments; reads the system tick count (same clock in every process).
    unsafe { GetTickCount64() }
}

fn last_error() -> u32 {
    // SAFETY: reads the calling thread's last-error value.
    unsafe { GetLastError() }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// The mapped region and its handle; unmapped and closed on drop.
struct Mapping {
    handle: HANDLE,
    view: *const Shared,
}

// SAFETY: the view is shared memory accessed only through atomics and the ring protocol
// (each ring has one writer and one reader); the handle may be closed from any thread.
unsafe impl Send for Mapping {}

// SAFETY: as above: what is shared is read and written through atomics and the rings alone.
unsafe impl Sync for Mapping {}

impl Mapping {
    fn shared(&self) -> &Shared {
        // SAFETY: `view` points at SIZE mapped bytes for as long as `self` lives; every field
        // is valid for any bit pattern the other side can leave there (atomics and floats).
        unsafe { &*self.view }
    }

    /// Maps `handle`; on failure closes it.
    fn map(handle: HANDLE) -> Result<Self, Error> {
        // SAFETY: `handle` is a file mapping handle we own; the view covers the whole region.
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, SIZE) };
        if view.Value.is_null() {
            let e = last_error();
            // SAFETY: we own `handle` and give up on it here.
            unsafe { CloseHandle(handle) };
            return Err(Error::Os(e));
        }
        Ok(Self {
            handle,
            view: view.Value as *const Shared,
        })
    }

    /// The layout check both sides make before using the region.
    fn check(&self) -> Result<(), Error> {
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

    fn up(&self) -> *mut f32 {
        self.shared().up.get().cast()
    }

    fn down(&self) -> *mut f32 {
        self.shared().down.get().cast()
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: the view and handle came from MapViewOfFile / Create/OpenFileMappingW and are
        // released exactly once.
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view as *mut c_void,
            });
            CloseHandle(self.handle);
        }
    }
}

/// A named auto-reset event: the plugin sets it after each block, the app waits on it.
struct Event(HANDLE);

// SAFETY: event handles may be used and closed from any thread.
unsafe impl Send for Event {}

// SAFETY: as above: setting and waiting on one event from several threads is what it is for.
unsafe impl Sync for Event {}

impl Event {
    fn set(&self) {
        // SAFETY: a valid event handle we own.
        unsafe { SetEvent(self.0) };
    }

    /// Waits until set or `timeout_ms` passed; true if it was set.
    fn wait(&self, timeout_ms: u32) -> bool {
        // SAFETY: a valid event handle we own.
        unsafe { WaitForSingleObject(self.0, timeout_ms) == WAIT_OBJECT_0 }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: closed exactly once.
        unsafe { CloseHandle(self.0) };
    }
}

fn names(name: &str) -> (Vec<u16>, Vec<u16>) {
    (
        wide(&format!("Local\\{name}")),
        wide(&format!("Local\\{name}-up")),
    )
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
fn produce(ring: *mut f32, write: &Line, read: &Line, src: &[f32]) -> usize {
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
fn consume(ring: *const f32, write: &Line, read: &Line, dst: &mut [f32]) -> usize {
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

/// The calling thread in MMCSS "Pro Audio" for as long as this lives (the app's bridge
/// thread waits on the plugin's blocks and must wake at once). Dropped on the same thread,
/// at its end: the registration is a handle Windows does not close with the thread, and one
/// was left behind every time the bridge was opened.
pub struct ProAudio {
    handle: HANDLE,
    /// (belongs to the thread that made it)
    _thread: std::marker::PhantomData<*const ()>,
}

impl ProAudio {
    /// Best effort: see [`ProAudio::joined`].
    pub fn join() -> Self {
        use windows_sys::Win32::System::Threading::AvSetMmThreadCharacteristicsW;
        let task = wide("Pro Audio");
        let mut index = 0u32;
        // SAFETY: NUL-terminated task name and a valid out-pointer.
        let handle = unsafe { AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut index) };
        Self {
            handle,
            _thread: std::marker::PhantomData,
        }
    }

    /// Whether Windows took the thread in.
    pub fn joined(&self) -> bool {
        !self.handle.is_null()
    }
}

impl Drop for ProAudio {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: the handle `AvSetMmThreadCharacteristicsW` gave this thread, given
            // back once, on that thread.
            unsafe {
                windows_sys::Win32::System::Threading::AvRevertMmThreadCharacteristics(self.handle)
            };
        }
    }
}

/// [`ProAudio`] for a thread that lasts as long as the program (the measuring tools'):
/// never given back. Returns whether it worked.
pub fn pro_audio() -> bool {
    let p = ProAudio::join();
    let joined = p.joined();
    std::mem::forget(p);
    joined
}

#[cfg(test)]
mod tests;
