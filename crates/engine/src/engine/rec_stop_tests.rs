//! A recording ended or started while the DAW processes nothing, and the DAW going on
//! right after: the bridge's own steps (see `run_bridge`), on a clock set by hand.

use super::*;
use std::path::Path;

const RATE: u32 = 48_000;
const BLOCK: usize = 64;
/// no block for this long is a stop of the DAW (`stall_after` for 64 frames)
const STALL: Duration = Duration::from_millis(100);

struct Nowhere;
impl PacketSink for Nowhere {
    fn send(&mut self, _: &Frame) {}
}

/// The bridge's two processors, driven as `run_bridge` drives them.
struct Bridge {
    input: InputProcessor,
    output: OutputProcessor,
    cmd_tx: rtrb::Producer<Cmd>,
    garbage_rx: rtrb::Consumer<Garbage>,
    last: Option<Instant>,
    down: Vec<f32>,
}

impl Bridge {
    fn new() -> Self {
        let cfg = EngineConfig {
            host: HostChoice::Daw,
            input_device: None,
            output_device: None,
            sample_rate: RATE,
            buffer_size: BLOCK as u32,
            packet_frames: 32,
            input: InputChannels::Stereo(0, 1),
            output: (0, 1),
        };
        let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(16);
        let (garbage_tx, garbage_rx) = rtrb::RingBuffer::new(16);
        let (input, output) = processors(
            &cfg,
            Box::new(Nowhere),
            cmd_rx,
            garbage_tx,
            super::monitor_tests::shared(),
            (RATE, 2, 2, BLOCK as u32),
            false,
        );
        Self {
            input,
            output,
            cmd_tx,
            garbage_rx,
            last: None,
            down: vec![0.0; BLOCK * 2],
        }
    }

    /// A block of the DAW at `at`, every sample `value`.
    fn block(&mut self, at: Instant, value: f32) {
        if let Some(last) = self.last.replace(at) {
            self.output.block_after(last, at, BLOCK as u64, RATE, STALL);
        }
        self.input.process(&[value; BLOCK * 2]);
        self.output.process(&mut self.down);
        self.output.rec_clock.block(at);
    }

    /// The bridge's wait for a block ended with none.
    fn none_came(&mut self) {
        let between = self.last.map(|last| output::Between {
            last,
            stall: STALL,
            rate: RATE,
        });
        self.output.apply_commands_between(between);
    }

    /// A recording asked for at `at` (our track and the mix).
    fn record(&mut self, dir: &Path, at: Instant) -> Recorder {
        let opts = RecOptions {
            prefix: "t".into(),
            format: crate::RecFormat::Wav { bits: 16 },
            mix: true,
        };
        let names = Arc::new(Mutex::new(HashMap::new()));
        let (mut tap, rec) =
            Recorder::start(dir.to_path_buf(), opts, RATE, names, MAX_PEERS + 2).unwrap();
        tap.started = at;
        assert!(self.cmd_tx.push(Cmd::StartRec(Box::new(tap))).is_ok());
        rec
    }

    /// The recording's end, asked for at `at`.
    fn stop(&mut self, at: Instant) {
        assert!(self.cmd_tx.push(Cmd::StopRec(at)).is_ok());
    }

    /// The ended recording, written out.
    fn ended(&mut self, rec: Recorder) -> RecordingResult {
        // (the tap back from the audio thread: let go, it ends the writer)
        let mut back = false;
        while let Ok(g) = self.garbage_rx.pop() {
            back |= matches!(g, Garbage::Rec(_));
        }
        assert!(back, "the recording was ended");
        rec.finish().expect("written out")
    }

    /// The ended recording's files, written out: each one's samples (16-bit, stereo).
    fn files(&mut self, rec: Recorder) -> Vec<Vec<i16>> {
        let r = self.ended(rec);
        assert_eq!(r.files.len(), 2, "our track and the mix");
        r.files
            .iter()
            .map(|f| {
                let mut w = hound::WavReader::open(f).unwrap();
                assert_eq!(w.spec().channels, 2);
                w.samples::<i16>().map(|s| s.unwrap()).collect()
            })
            .collect()
    }
}

/// `n` blocks of the DAW from `from` on, every sample `value`: → the last one's time.
fn blocks(b: &mut Bridge, from: Instant, n: usize, value: f32) -> Instant {
    let mut at = from;
    for k in 0..n {
        at = from + Duration::from_secs_f64((k * BLOCK) as f64 / RATE as f64);
        b.block(at, value);
    }
    at
}

/// (a folder of this module's own: the bridge tests run alongside, in folders of theirs)
fn temp_dir(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "gachi-engine-test-stop-{name}-{}",
        std::process::id()
    ))
}

/// (0.1 as written in 16 bits, give or take)
fn is_ours(s: i16) -> bool {
    (2_000..5_000).contains(&s.unsigned_abs())
}

/// 11 blocks recorded, the DAW stops, and the recording is ended 315 ms after the last
/// block: 15,120 frames of silence at its end, once, in our track and the mix alike,
/// whenever the DAW goes on (0, 6, 49 or 51 ms after, or not at all) and whether the
/// bridge's wait for a block ended before it or not. Nothing played after the end is in
/// it. The DAW going on within the wait took the stop for a running DAW's: 704 frames.
#[test]
fn a_recording_ended_in_a_stop_keeps_its_end_whenever_the_daw_goes_on() {
    let dir = temp_dir("recend");
    for go_on in [Some(0), Some(6), Some(49), Some(51), None] {
        for waited in [false, true] {
            if go_on.is_none() && !waited {
                continue;
            }
            let what = format!("going on after {go_on:?} ms, waited: {waited}");
            let mut b = Bridge::new();
            let t0 = Instant::now();
            let last = blocks(&mut b, t0, 10, 0.1);
            // (a folder each: a recording's files are made new, never written over)
            let rec = b.record(&dir.join(format!("{go_on:?} {waited}")), last);
            let next = last + Duration::from_secs_f64(BLOCK as f64 / RATE as f64);
            let last = blocks(&mut b, next, 11, 0.1);
            let end = last + Duration::from_millis(315);
            b.stop(end);
            if waited {
                b.none_came();
                b.none_came();
            }
            if let Some(ms) = go_on {
                // (louder: none of it is ours to keep)
                blocks(&mut b, end + Duration::from_millis(ms), 20, 0.5);
            }
            for f in b.files(rec) {
                assert_eq!(f.len(), 2 * (704 + 15_120), "{what}");
                assert!(
                    f[..2 * 704].iter().all(|&s| is_ours(s)),
                    "{what}: our sound"
                );
                assert!(f[2 * 704..].iter().all(|&s| s == 0), "{what}: silence");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The DAW stopped, a recording is started 400 ms on, and the DAW goes on 200 ms after
/// that: 9,600 frames of silence up to the end of its first block (none of the 400 ms
/// before), then the 11 blocks, whether the bridge's wait for a block ended before the
/// DAW went on or not. Started within the wait, it began at the DAW's first block.
#[test]
fn a_recording_started_in_a_stop_takes_its_part_whenever_the_daw_goes_on() {
    let dir = temp_dir("recstart");
    for waited in [false, true] {
        let mut b = Bridge::new();
        let last = blocks(&mut b, Instant::now(), 10, 0.1);
        let asked = last + Duration::from_millis(400);
        // (a folder each: a recording's files are made new, never written over)
        let rec = b.record(&dir.join(format!("{waited}")), asked);
        if waited {
            b.none_came();
        }
        let last = blocks(&mut b, asked + Duration::from_millis(200), 11, 0.1);
        // (ended in a running DAW: at its last block)
        b.stop(last + Duration::from_millis(1));
        b.block(
            last + Duration::from_secs_f64(BLOCK as f64 / RATE as f64),
            0.5,
        );
        for f in b.files(rec) {
            assert_eq!(f.len(), 2 * (9_600 + 640), "waited: {waited}");
            let lead = 2 * (9_600 - 64);
            assert!(
                f[..lead].iter().all(|&s| s == 0),
                "waited: {waited}: silence"
            );
            assert!(
                f[lead..].iter().all(|&s| is_ours(s)),
                "waited: {waited}: ours"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the page tells apart: a recording that got blocks of silence (a DAW playing an
/// empty track) keeps its files; one that got no block at all (started and ended while the
/// DAW processed nothing) has none, and the page says why instead of "saved, 0 files".
#[test]
fn silence_makes_files_and_no_block_makes_none() {
    let dir = temp_dir("nofile");
    let block = Duration::from_secs_f64(BLOCK as f64 / RATE as f64);
    let mut b = Bridge::new();
    let last = blocks(&mut b, Instant::now(), 10, 0.1);
    let rec = b.record(&dir.join("silence"), last);
    let last = blocks(&mut b, last + block, 5, 0.0);
    b.stop(last + Duration::from_millis(1));
    b.block(last + block, 0.0);
    for f in b.files(rec) {
        assert_eq!(f.len(), 2 * 320, "five blocks of silence");
        assert!(f.iter().all(|&s| s == 0));
    }

    let asked = last + block + Duration::from_millis(500);
    let rec = b.record(&dir.join("none"), asked);
    b.none_came();
    b.stop(asked + Duration::from_millis(315));
    b.none_came();
    let r = b.ended(rec);
    assert!(r.files.is_empty(), "no block, no file: {:?}", r.files);
    let _ = std::fs::remove_dir_all(&dir);
}
