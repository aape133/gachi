//! On this PC's own ASIO driver (ignored: they open the device, which plays silence):
//! `cargo test -p gachi-engine --features asio --release asio_ -- --ignored --nocapture`

use super::*;

struct Nowhere;
impl PacketSink for Nowhere {
    fn send(&mut self, _: &Frame) {}
}

/// The threads this process has now.
fn threads() -> usize {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    // SAFETY: a snapshot of the system's threads, read entry by entry into `e` (its size
    // set as the calls want it) and closed
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        assert_ne!(snap, INVALID_HANDLE_VALUE);
        let me = GetCurrentProcessId();
        let mut e: THREADENTRY32 = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut n = 0;
        let mut more = Thread32First(snap, &mut e) != 0;
        while more {
            n += usize::from(e.th32OwnerProcessID == me);
            more = Thread32Next(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        n
    }
}

fn config() -> EngineConfig {
    EngineConfig {
        host: HostChoice::Asio,
        input_device: None,
        output_device: None,
        sample_rate: 48_000,
        buffer_size: 128,
        packet_frames: 64,
        input: InputChannels::Mono(0),
        output: (0, 1),
    }
}

/// The driver takes longer to open the device than we wait, again and again: each device
/// that opened too late is closed there, the next open finds the driver free, and the tries
/// leave no thread (nor the device) behind. A mute set before the engine opens holds from
/// its first block.
#[test]
#[ignore = "opens this PC's ASIO device"]
fn asio_a_device_that_opens_too_late_is_let_go() {
    let silent = || {
        let own = Arc::new(SelfParams::default());
        own.monitor.store(false, Relaxed);
        own.muted.store(true, Relaxed);
        own
    };
    // one that opens and closes first: the driver's own threads are there from then on
    let e = Engine::start_shared(config(), Box::new(Nowhere), silent()).expect("the device opens");
    let rate = e.info.sample_rate;
    drop(e);
    let before = threads();
    for round in 0..5 {
        let t = Instant::now();
        let late = Engine::start_within(
            config(),
            Box::new(Nowhere),
            silent(),
            Duration::from_millis(1),
        );
        assert!(
            matches!(late, Err(EngineError::Thread(_))),
            "round {round}: not too late"
        );
        // (asked behind the late open: answered once it is done and undone)
        let held = crate::host_thread::run(crate::host_thread::SLOW, |k| k.busy());
        println!(
            "round {round}: opened late and let go in {:.0} ms",
            t.elapsed().as_secs_f64() * 1e3
        );
        assert_eq!(
            held,
            Some(false),
            "round {round}: the late device is still held"
        );
    }
    let after_tries = threads();
    let e = Engine::start_shared(config(), Box::new(Nowhere), silent())
        .expect("the device opens after the late ones");
    assert_eq!(e.info.sample_rate, rate);
    drop(e);
    let after = threads();
    println!("threads: {before} before, {after_tries} after 5 late opens, {after} at the end");
    assert!(
        after_tries <= before && after <= before,
        "threads left behind"
    );
}
