//! One thread for everything ASIO.
//!
//! An ASIO driver is a COM object that belongs to the thread that loaded it: list the
//! devices on one thread and open them on another, and the second thread cannot see the
//! device ("no input device"). So every ASIO call (listing, opening, closing streams) runs
//! here, and the streams also live here until their engine is dropped.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// A job running this long means the driver stopped answering (opening a device takes a
/// second or two at most).
const STUCK_AFTER: Duration = Duration::from_secs(5);

/// When the running job started (ms since `epoch()`, +1), 0 while the thread is idle.
static BUSY_SINCE: AtomicU64 = AtomicU64::new(0);

fn epoch() -> Instant {
    static T0: OnceLock<Instant> = OnceLock::new();
    *T0.get_or_init(Instant::now)
}

/// The ASIO thread has been inside one driver call for too long: the driver hangs.
/// Nothing new is sent to it then (it would wait forever behind the stuck call).
pub(crate) fn stuck() -> bool {
    let since = BUSY_SINCE.load(Relaxed);
    since != 0 && epoch().elapsed().as_millis() as u64 + 1 - since > STUCK_AFTER.as_millis() as u64
}

/// Streams kept alive on the ASIO thread (cpal streams cannot move between threads).
#[derive(Default)]
pub(crate) struct Kept {
    streams: HashMap<u64, Vec<cpal::Stream>>,
    next: u64,
}

impl Kept {
    pub fn keep(&mut self, streams: Vec<cpal::Stream>) -> u64 {
        self.next += 1;
        self.streams.insert(self.next, streams);
        self.next
    }

    pub fn release(&mut self, id: u64) {
        self.streams.remove(&id);
    }

    /// An engine of ours has the driver open. Nothing else may load a driver then. Up to
    /// cpal 0.16 each cpal host kept its own count of who uses the driver, so a second one
    /// (another engine, a listing of the devices) loaded it anew and, done, unloaded it
    /// under the engine that ran: the driver's thread then wrote into buffers that were
    /// gone, and Windows closed the program. Since 0.17 the hosts share one count, and a
    /// second driver is refused while one is loaded (ASIO has one at a time): no crash
    /// any more, but a listing made then would show the loaded driver alone, and a second
    /// engine would not open. So this stays what decides.
    pub fn busy(&self) -> bool {
        !self.streams.is_empty()
    }
}

type Job = Box<dyn FnOnce(&mut Kept) + Send>;

fn sender() -> &'static mpsc::Sender<Job> {
    static TX: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        thread::Builder::new()
            .name("gachi-asio".into())
            .spawn(move || {
                let mut kept = Kept::default();
                while let Ok(job) = rx.recv() {
                    BUSY_SINCE.store(epoch().elapsed().as_millis() as u64 + 1, Relaxed);
                    // a panicking driver must not take the thread (and every later call) down
                    let _ =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&mut kept)));
                    BUSY_SINCE.store(0, Relaxed);
                }
            })
            .expect("spawn the ASIO thread");
        tx
    })
}

/// Runs `f` on the ASIO thread and waits for its result, at most `limit`. `None` when the
/// driver hangs (then `f` is not even queued) or did not answer in time (then `f` still
/// runs whenever the driver comes back).
pub(crate) fn run<R: Send + 'static>(
    limit: Duration,
    f: impl FnOnce(&mut Kept) -> R + Send + 'static,
) -> Option<R> {
    run_or_undo(limit, f, |_, _| {})
}

/// A result on its way from the ASIO thread, and whether the caller still waits for it.
struct Handover<R> {
    result: Option<R>,
    gave_up: bool,
}

/// [`run`], and `undo` for a result that comes after the caller stopped waiting: it runs on
/// the ASIO thread right after `f`, with what `f` made. A device that opened late (the
/// driver took longer than `limit`) was kept there with nobody to close it: it held the
/// driver, so that every later open was refused as busy, and its callbacks went on.
pub(crate) fn run_or_undo<R: Send + 'static>(
    limit: Duration,
    f: impl FnOnce(&mut Kept) -> R + Send + 'static,
    undo: impl FnOnce(&mut Kept, R) + Send + 'static,
) -> Option<R> {
    if stuck() {
        return None;
    }
    // (handed over under one lock with the caller's giving up: a result is either taken
    // or undone, never left in between)
    let shared = Arc::new((
        Mutex::new(Handover {
            result: None,
            gave_up: false,
        }),
        Condvar::new(),
    ));
    let theirs = shared.clone();
    sender()
        .send(Box::new(move |k| {
            let r = f(k);
            let (lock, ready) = &*theirs;
            let mut h = lock.lock().unwrap_or_else(|e| e.into_inner());
            if h.gave_up {
                drop(h);
                undo(k, r);
            } else {
                h.result = Some(r);
                ready.notify_one();
            }
        }))
        .ok()?;
    let (lock, ready) = &*shared;
    let h = lock.lock().unwrap_or_else(|e| e.into_inner());
    let (mut h, _) = ready
        .wait_timeout_while(h, limit, |h| h.result.is_none())
        .unwrap_or_else(|e| e.into_inner());
    match h.result.take() {
        Some(r) => Some(r),
        None => {
            h.gave_up = true;
            tracing::warn!(?limit, "ASIO driver did not answer in time");
            None
        }
    }
}

/// How long the slow ASIO calls (listing, opening, closing) may take.
pub(crate) const SLOW: Duration = Duration::from_secs(8);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hanging_driver_call_does_not_block_the_caller() {
        let (go_tx, go_rx) = mpsc::channel::<()>();
        // a "driver call" that hangs until we let it go
        let t = Instant::now();
        assert_eq!(
            run(Duration::from_millis(100), move |_| go_rx.recv().ok()),
            None
        );
        assert!(t.elapsed() < Duration::from_secs(1));
        // not stuck yet (a slow open is normal), and still busy
        assert!(!stuck());
        go_tx.send(()).unwrap();
        // once it returns, the thread answers again
        assert_eq!(run(Duration::from_secs(5), |_| 7), Some(7));
        assert!(!stuck());
    }

    /// What a call makes after its caller gave up (a device that opened too late) is let
    /// go there and then: it does not hold the driver for good.
    #[test]
    fn what_comes_too_late_is_undone() {
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let late = run_or_undo(
            Duration::from_millis(100),
            move |k| {
                let _ = go_rx.recv();
                k.keep(Vec::new())
            },
            |k, id| k.release(id),
        );
        assert_eq!(late, None);
        go_tx.send(()).unwrap();
        assert_eq!(
            run(Duration::from_secs(5), |k| k.busy()),
            Some(false),
            "nothing kept for nobody"
        );
        // in time: kept, and the caller has it
        let id = run_or_undo(
            Duration::from_secs(5),
            |k| k.keep(Vec::new()),
            |k, id| k.release(id),
        )
        .expect("in time");
        assert_eq!(
            run(Duration::from_secs(5), move |k| {
                let kept = k.busy();
                k.release(id);
                kept
            }),
            Some(true)
        );
    }
}
