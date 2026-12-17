//! What the process holds after the engine is started and stopped many times: its memory,
//! its handles and its threads. Each time in DAW mode (no audio device is opened), with a
//! full room playing; every 5th time with a recording, FLAC or WAV in turn, stopped by its
//! button or left to end with the engine; every 3rd with everyone leaving first.
//!
//! cargo run -p gachi-engine --release --example leak_check [times]
//!
//! Something not given back shows as a figure that grows with the times (2000 of them
//! take three minutes). "Held" is what the program has from the allocator and has not
//! given back, to the byte: the same after every time once the first ones made what is
//! made once. The process's own memory (private bytes) is what Windows gave the allocator,
//! which keeps what a busy moment needed and lets it go when it likes: it moves by
//! megabytes with nothing held, and tells only of what is not the program's own
//! allocation (the FLAC encoder's, the system's).
//!
//! The recordings go to a folder of this run's in the temporary folder, removed after.

#[cfg(windows)]
mod check {
    use gachi_bridge::PluginEnd;
    use gachi_engine::{
        Engine, EngineConfig, Frame, HostChoice, InputChannels, PacketSink, PeerHandle, RecFormat,
        RecOptions, SELF_TRACK,
    };
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    const RATE: u32 = 48_000;
    const BLOCK: usize = 64;
    const PACKET: usize = 32;
    const OTHERS: u16 = 15;

    /// Bytes held from the allocator right now, on every thread.
    static LIVE: AtomicI64 = AtomicI64::new(0);

    pub struct Counting;

    // SAFETY: every call goes to the system allocator unchanged; only a counter is
    // touched on the way
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let p = System.alloc(layout);
            if !p.is_null() {
                LIVE.fetch_add(layout.size() as i64, Relaxed);
            }
            p
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            let p = System.alloc_zeroed(layout);
            if !p.is_null() {
                LIVE.fetch_add(layout.size() as i64, Relaxed);
            }
            p
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            LIVE.fetch_sub(layout.size() as i64, Relaxed);
            System.dealloc(ptr, layout)
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            let p = System.realloc(ptr, layout, new_size);
            if !p.is_null() {
                LIVE.fetch_add(new_size as i64 - layout.size() as i64, Relaxed);
            }
            p
        }
    }

    struct Null;
    impl PacketSink for Null {
        fn send(&mut self, _: &Frame) {}
    }

    /// The memory of this process's own (bytes), its handles and its threads.
    fn held() -> (usize, u32, usize) {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
        };
        use windows_sys::Win32::System::ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, GetCurrentProcessId, GetProcessHandleCount,
        };
        let mut c = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        let mut handles = 0u32;
        let mut threads = 0;
        // SAFETY: the counters and the count are this function's own, of the size said; the
        // snapshot of the system's threads is read entry by entry into `e` (its size set as
        // the calls want it) and closed
        unsafe {
            K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
            GetProcessHandleCount(GetCurrentProcess(), &mut handles);
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap != INVALID_HANDLE_VALUE {
                let me = GetCurrentProcessId();
                let mut e: THREADENTRY32 = std::mem::zeroed();
                e.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
                let mut more = Thread32First(snap, &mut e) != 0;
                while more {
                    threads += usize::from(e.th32OwnerProcessID == me);
                    more = Thread32Next(snap, &mut e) != 0;
                }
                CloseHandle(snap);
            }
        }
        (c.PagefileUsage, handles, threads)
    }

    fn say(when: &str) {
        let (memory, handles, threads) = held();
        println!(
            "{when:>12}: {:>9} bytes held, {handles} handles, {threads} threads, {:.1} MB the process's own",
            LIVE.load(Relaxed),
            memory as f64 / (1 << 20) as f64
        );
    }

    type Others = Vec<(u16, rtrb::Producer<Frame>, PeerHandle)>;

    /// `blocks` of the DAW's: the others' packets come in, a block goes to the app and its
    /// mix comes back.
    fn play(plugin: &mut PluginEnd, others: &mut Others, seq: &mut u32, blocks: usize) {
        let up = [0.1f32; BLOCK * 2];
        let mut down = [0f32; BLOCK * 2];
        for _ in 0..blocks {
            for _ in 0..BLOCK / PACKET {
                let mut f = Frame {
                    seq: *seq,
                    channels: 2,
                    frames: PACKET as u16,
                    ..Frame::EMPTY
                };
                f.data[..PACKET * 2].fill(0.05);
                for (_, tx, _) in others.iter_mut() {
                    let _ = tx.push(f);
                }
                *seq += 1;
            }
            plugin.write_up(&up);
            let until = Instant::now() + Duration::from_millis(5);
            while plugin.down_available() < BLOCK && Instant::now() < until {
                std::thread::yield_now();
            }
            plugin.read_down(&mut down);
        }
    }

    pub fn main() {
        let times: usize = std::env::args()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(500);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("gachi-leak-check-{pid}"));
        // (a bridge of this run's own: an app or another run may have the usual one)
        let name = format!("gachi-leak-check-{pid}");
        std::env::set_var("GACHI_BRIDGE_NAME", &name);
        let mut seq = 0u32;
        say("before");
        for r in 0..times {
            let cfg = EngineConfig {
                host: HostChoice::Daw,
                input_device: None,
                output_device: None,
                sample_rate: RATE,
                buffer_size: BLOCK as u32,
                packet_frames: PACKET as u16,
                input: InputChannels::Stereo(0, 1),
                output: (0, 1),
            };
            let mut engine = Engine::start(cfg, Box::new(Null)).expect("engine");
            let mut plugin = PluginEnd::open(&name, 1).expect("bridge");
            plugin.set_format(RATE, BLOCK as u32);
            let mut others: Others = (0..OTHERS)
                .map(|i| {
                    let (tx, h) = engine.add_peer(10 + i);
                    (10 + i, tx, h)
                })
                .collect();
            play(&mut plugin, &mut others, &mut seq, 30);
            let recording = r % 5 == 0;
            let made = dir.join(format!("{r}"));
            if recording {
                let mut names = HashMap::from([(SELF_TRACK, "me".to_string())]);
                for (id, _, h) in &others {
                    h.params.rec.store(true, Relaxed);
                    names.insert(*id, format!("peer{id}"));
                }
                let format = if r % 10 == 0 {
                    RecFormat::Flac { bits: 24 }
                } else {
                    RecFormat::Wav { bits: 16 }
                };
                let opts = RecOptions {
                    prefix: "check".into(),
                    format,
                    mix: true,
                };
                engine
                    .start_recording(made.clone(), opts, Arc::new(Mutex::new(names)))
                    .expect("recording");
            }
            play(&mut plugin, &mut others, &mut seq, 60);
            if recording && r % 2 == 0 {
                // (stopped by its button; the others end with the engine)
                let saved = engine.stop_recording().expect("a recording");
                assert!(!saved.expect("its files").files.is_empty());
            }
            if r % 3 == 0 {
                for (id, _, _) in &others {
                    engine.remove_peer(*id);
                }
                play(&mut plugin, &mut Vec::new(), &mut seq, 5);
                engine.collect_garbage();
            }
            drop(others);
            drop(plugin);
            drop(engine);
            if recording {
                // (our own track, the others' and the mix: the engine finished them as it went)
                let files = std::fs::read_dir(&made).expect("the recording's folder");
                assert_eq!(files.count(), OTHERS as usize + 2);
                std::fs::remove_dir_all(&made).expect("the folder removed");
            }
            if r == 0 || (r + 1) % (times / 20).max(1) == 0 {
                say(&format!("after {}", r + 1));
            }
        }
        let _ = std::fs::remove_dir(&dir);
    }
}

#[cfg(windows)]
#[global_allocator]
static ALLOC: check::Counting = check::Counting;

fn main() {
    #[cfg(windows)]
    check::main();
}
