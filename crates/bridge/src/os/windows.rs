//! The system's part of the bridge, on Windows: the shared memory region, the wake-up event,
//! the clock both processes read, and the audio thread's priority (MMCSS).

use crate::shared::{Shared, SIZE};
use crate::Error;
use std::ffi::c_void;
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

/// Milliseconds on a clock every process on this computer reads alike.
pub(crate) fn now_ms() -> u64 {
    // SAFETY: no arguments; reads the system tick count (same clock in every process).
    unsafe { GetTickCount64() }
}

pub(crate) fn process_id() -> u32 {
    // SAFETY: GetCurrentProcessId takes no arguments.
    unsafe { GetCurrentProcessId() }
}

fn last_error() -> u32 {
    // SAFETY: reads the calling thread's last-error value.
    unsafe { GetLastError() }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// The region's name, and the event's (both session-local).
fn region_name(name: &str) -> Vec<u16> {
    wide(&format!("Local\\{name}"))
}

fn event_name(name: &str) -> Vec<u16> {
    wide(&format!("Local\\{name}-up"))
}

/// The mapped region and its handle; unmapped and closed on drop.
pub(crate) struct Mapping {
    handle: HANDLE,
    view: *const Shared,
}

// SAFETY: the view is shared memory accessed only through atomics and the ring protocol
// (each ring has one writer and one reader); the handle may be closed from any thread.
unsafe impl Send for Mapping {}

// SAFETY: as above: what is shared is read and written through atomics and the rings alone.
unsafe impl Sync for Mapping {}

impl Mapping {
    pub(crate) fn shared(&self) -> &Shared {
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

    /// Makes the region `name` (zeroed), or opens it when it is still there (a plugin kept
    /// the region of the app's previous run open). Says which: true when it was there.
    pub(crate) fn create(name: &str) -> Result<(Self, bool), Error> {
        let region = region_name(name);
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
        Ok((Self::map(handle)?, existed))
    }

    /// Opens the region the app made ([`Error::NotRunning`]: there is none).
    pub(crate) fn open(name: &str) -> Result<Self, Error> {
        let region = region_name(name);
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
        Self::map(handle)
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
pub(crate) struct Event(HANDLE);

// SAFETY: event handles may be used and closed from any thread.
unsafe impl Send for Event {}

// SAFETY: as above: setting and waiting on one event from several threads is what it is for.
unsafe impl Sync for Event {}

impl Event {
    /// Makes the event of bridge `name` (the app's side), or opens it when it is there.
    pub(crate) fn create(name: &str) -> Result<Self, Error> {
        let n = event_name(name);
        // SAFETY: an unnamed-security auto-reset event, initially unset, NUL-terminated name.
        let ev = unsafe { CreateEventW(std::ptr::null(), 0, 0, n.as_ptr()) };
        if ev.is_null() {
            return Err(Error::Os(last_error()));
        }
        Ok(Self(ev))
    }

    /// Opens the event the app made (the plugin's side), with the right to set it.
    pub(crate) fn open(name: &str) -> Result<Self, Error> {
        let n = event_name(name);
        // SAFETY: NUL-terminated name; rights to signal it.
        let ev = unsafe {
            OpenEventW(
                EVENT_MODIFY_STATE | SYNCHRONIZATION_SYNCHRONIZE,
                0,
                n.as_ptr(),
            )
        };
        if ev.is_null() {
            return Err(Error::Os(last_error()));
        }
        Ok(Self(ev))
    }

    pub(crate) fn set(&self) {
        // SAFETY: a valid event handle we own.
        unsafe { SetEvent(self.0) };
    }

    /// Waits until set or `timeout_ms` passed; true if it was set.
    pub(crate) fn wait(&self, timeout_ms: u32) -> bool {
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
