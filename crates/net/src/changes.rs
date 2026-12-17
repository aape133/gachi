//! Told when this PC's network is no longer what it was: a cable out, another Wi-Fi, a VPN
//! turned on. Windows says so as an address comes, goes or changes (nothing is looked at
//! at intervals); it also says so for much that changes nothing for us (an address's
//! lifetime renewed), so what the adapters have then is compared with what they had.
//!
//! The app's home screen looks at its network status again then. It was looked at once, as
//! the app started, and stayed as it was whatever the network did since.

use crate::adapters::{self, Adapter};
use std::net::IpAddr;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// A change comes as several (an address goes, another comes): the adapters are looked at
/// once nothing more was told for this long,
const QUIET: Duration = Duration::from_millis(1500);
/// and at the latest this long after the first.
const AT_MOST: Duration = Duration::from_secs(8);

/// What makes the network another one: the adapters connected, their addresses, and the
/// one the internet is reached through.
type Mark = Vec<(String, Vec<IpAddr>, bool)>;

fn mark(cards: &[Adapter]) -> Mark {
    let mut all: Mark = (cards.iter())
        .map(|c| {
            let mut ips = c.ips.clone();
            ips.sort();
            (c.name.clone(), ips, c.internet)
        })
        .collect();
    all.sort();
    all
}

/// Calls `on_change` each time the network is another, for as long as the program runs.
/// `false`: nothing tells of changes here.
pub fn watch(on_change: impl Fn() + Send + 'static) -> bool {
    let (tx, rx) = mpsc::channel();
    let Some(told) = os::subscribe(tx, false) else {
        return false;
    };
    std::thread::Builder::new()
        .name("gachi-net-watch".into())
        .spawn(move || {
            // (kept while changes are waited for: once dropped, Windows tells no more)
            let _told = told;
            follow(&rx, adapters::list, QUIET, AT_MOST, on_change);
        })
        .is_ok()
}

/// Waits for word on `told`, lets the change settle (`quiet` without more word, `at_most`
/// in all), and calls `on_change` when what `read` gives is not what it gave last. Until
/// `told` is closed.
fn follow(
    told: &Receiver<()>,
    read: impl Fn() -> Vec<Adapter>,
    quiet: Duration,
    at_most: Duration,
    on_change: impl Fn(),
) {
    let mut seen = mark(&read());
    while told.recv().is_ok() {
        let first = Instant::now();
        loop {
            match told.recv_timeout(quiet) {
                Ok(()) if first.elapsed() < at_most => {}
                Err(RecvTimeoutError::Disconnected) => return,
                _ => break,
            }
        }
        let now = mark(&read());
        if now != seen {
            seen = now;
            on_change();
        }
    }
}

#[cfg(windows)]
mod os {
    use std::ffi::c_void;
    use std::sync::mpsc::Sender;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        CancelMibChangeNotify2, NotifyUnicastIpAddressChange, MIB_NOTIFICATION_TYPE,
        MIB_UNICASTIPADDRESS_ROW,
    };
    use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;

    /// Windows sends word of each address change (IPv4 and IPv6) until this is dropped.
    pub struct Told {
        handle: HANDLE,
        tx: *mut Sender<()>,
    }

    // SAFETY: the handle is only handed back to Windows, and the sender is only used by
    // Windows' calls (a `Sender` may be used from several threads) until `drop` has
    // stopped them.
    unsafe impl Send for Told {}

    unsafe extern "system" fn changed(
        tx: *const c_void,
        _row: *const MIB_UNICASTIPADDRESS_ROW,
        _kind: MIB_NOTIFICATION_TYPE,
    ) {
        // SAFETY: `tx` is the sender boxed in `subscribe`, freed only after Windows has
        // stopped calling (see `drop`).
        let tx = unsafe { &*tx.cast::<Sender<()>>() };
        let _ = tx.send(());
    }

    /// Has Windows send word on `tx` of each address change; `now_too`: and once at once,
    /// to show that word comes. `None`: Windows would not.
    pub fn subscribe(tx: Sender<()>, now_too: bool) -> Option<Told> {
        let tx = Box::into_raw(Box::new(tx));
        let mut handle: HANDLE = std::ptr::null_mut();
        // SAFETY: `changed` has the signature asked for, `tx` stays valid for as long as
        // it may be called, and `handle` is ours to have filled in.
        let err = unsafe {
            NotifyUnicastIpAddressChange(
                AF_UNSPEC,
                Some(changed),
                tx.cast::<c_void>(),
                now_too.into(),
                &mut handle,
            )
        };
        if err != 0 {
            // SAFETY: nothing was registered: the box is ours alone again.
            drop(unsafe { Box::from_raw(tx) });
            tracing::warn!(err, "Windows will not tell of network changes");
            return None;
        }
        Some(Told { handle, tx })
    }

    impl Drop for Told {
        fn drop(&mut self) {
            // SAFETY: the handle is the one Windows gave. The cancel returns once no call
            // is under way and none will come, so nothing uses the sender any more.
            unsafe {
                CancelMibChangeNotify2(self.handle);
                drop(Box::from_raw(self.tx));
            }
        }
    }
}

#[cfg(not(windows))]
mod os {
    pub struct Told;

    pub fn subscribe(_tx: std::sync::mpsc::Sender<()>, _now_too: bool) -> Option<Told> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    fn card(name: &str, ips: &[&str], internet: bool) -> Adapter {
        Adapter {
            name: name.into(),
            description: String::new(),
            index: 0,
            ips: ips.iter().map(|ip| ip.parse().unwrap()).collect(),
            internet,
        }
    }

    /// Word from Windows alone changes nothing: the home screen's check is asked for when
    /// the adapters are no longer what they were, once per change however many times
    /// Windows spoke of it.
    #[test]
    fn a_change_is_told_once_and_word_without_one_not_at_all() {
        let wired = || {
            vec![
                card("Cable", &["192.168.0.7"], true),
                card("Mesh", &[], false),
            ]
        };
        let now = Arc::new(Mutex::new(wired()));
        let changes = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let thread = {
            let (now, changes) = (now.clone(), changes.clone());
            std::thread::spawn(move || {
                let quiet = Duration::from_millis(40);
                follow(
                    &rx,
                    || now.lock().unwrap().clone(),
                    quiet,
                    quiet * 10,
                    || {
                        changes.fetch_add(1, Ordering::SeqCst);
                    },
                );
            })
        };
        let told = |n: usize| {
            for _ in 0..n {
                tx.send(()).unwrap();
            }
            std::thread::sleep(Duration::from_millis(300));
            changes.load(Ordering::SeqCst)
        };
        // (an address's lifetime renewed: the same adapters, in whatever order)
        now.lock().unwrap().reverse();
        assert_eq!(told(3), 0, "nothing changed");
        // the cable is out: the internet is reached over Wi-Fi now
        *now.lock().unwrap() = vec![card("Wi-Fi", &["192.168.0.31"], true)];
        assert_eq!(told(5), 1, "the cable went: one change");
        // a VPN is turned on: its adapter, there before, has an address
        now.lock()
            .unwrap()
            .push(card("Mesh", &["100.72.1.9"], false));
        assert_eq!(told(1), 2, "the VPN's address");
        // the internet is reached through another adapter, with the addresses as they were
        for c in now.lock().unwrap().iter_mut() {
            c.internet = !c.internet;
        }
        assert_eq!(told(2), 3, "another way out");
        assert_eq!(told(2), 3);
        drop(tx);
        thread.join().unwrap();
    }

    /// Word keeps coming (an adapter that flaps): looked at after `at_most` all the same.
    #[test]
    fn word_that_does_not_stop_is_not_waited_out() {
        let now = Arc::new(Mutex::new(vec![card("Cable", &["192.168.0.7"], true)]));
        let changes = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let thread = {
            let (now, changes) = (now.clone(), changes.clone());
            std::thread::spawn(move || {
                let (quiet, at_most) = (Duration::from_millis(100), Duration::from_millis(250));
                follow(
                    &rx,
                    || now.lock().unwrap().clone(),
                    quiet,
                    at_most,
                    || {
                        changes.fetch_add(1, Ordering::SeqCst);
                    },
                );
            })
        };
        // (once it has seen what the adapters had: word is taken only after that)
        tx.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(changes.load(Ordering::SeqCst), 0);
        now.lock().unwrap().clear();
        let start = Instant::now();
        while changes.load(Ordering::SeqCst) == 0 {
            assert!(start.elapsed() < Duration::from_secs(5), "never looked at");
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(tx);
        thread.join().unwrap();
    }

    /// Windows takes our request to be told, and word comes through (the one it sends at
    /// once when asked to: nothing on this PC is changed for it).
    #[cfg(windows)]
    #[test]
    fn windows_sends_word() {
        let (tx, rx) = mpsc::channel();
        let told = os::subscribe(tx, true).expect("told of changes");
        assert!(
            rx.recv_timeout(Duration::from_secs(5)).is_ok(),
            "no word came"
        );
        drop(told);
        // (told no more: the sender went with it)
        while rx.try_recv().is_ok() {}
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(50)),
            Err(RecvTimeoutError::Disconnected)
        ));
    }
}
