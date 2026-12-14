//! A system the bridge does not run on yet: the app cannot make one ([`Error::Unsupported`])
//! and the plugin finds none ([`Error::NotRunning`]: it passes the sound through), so
//! everything above this builds and runs. A port (macOS: `shm_open` + `mmap` for the region,
//! a named semaphore for the event, `mach_absolute_time` for the clock, a time-constraint
//! thread policy for the priority) replaces this file with its own beside `windows.rs`.

use crate::shared::Shared;
use crate::Error;
use std::convert::Infallible;

pub(crate) fn now_ms() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

pub(crate) fn process_id() -> u32 {
    std::process::id()
}

/// Never made here.
pub(crate) struct Mapping(Infallible);

impl Mapping {
    pub(crate) fn shared(&self) -> &Shared {
        match self.0 {}
    }

    pub(crate) fn create(_name: &str) -> Result<(Self, bool), Error> {
        Err(Error::Unsupported)
    }

    pub(crate) fn open(_name: &str) -> Result<Self, Error> {
        Err(Error::NotRunning)
    }
}

/// Never made here.
pub(crate) struct Event(Infallible);

impl Event {
    pub(crate) fn create(_name: &str) -> Result<Self, Error> {
        Err(Error::Unsupported)
    }

    pub(crate) fn open(_name: &str) -> Result<Self, Error> {
        Err(Error::NotRunning)
    }

    pub(crate) fn set(&self) {
        match self.0 {}
    }

    pub(crate) fn wait(&self, _timeout_ms: u32) -> bool {
        match self.0 {}
    }
}

/// No audio priority to ask for here.
pub struct ProAudio(());

impl ProAudio {
    pub fn join() -> Self {
        Self(())
    }

    pub fn joined(&self) -> bool {
        false
    }
}

/// (given back when dropped, as where there is something to give back)
impl Drop for ProAudio {
    fn drop(&mut self) {}
}
