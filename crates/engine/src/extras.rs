//! Things the output callback adds besides the mix: test tone, metronome click, and the
//! per-track recording tap. All allocation-free on the audio thread.

use crate::params::{AtomicF32, AtomicI64};
use gachi_proto::PeerId;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/* ───────────────────────── test tone ───────────────────────── */

/// 1 kHz sine at -18 dBFS with short fades, so it never clicks.
pub(crate) struct ToneGen {
    phase: f32,
    step: f32,
    fade: u32,
    total: u32,
}

impl ToneGen {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            phase: 0.0,
            step: std::f32::consts::TAU * 1000.0 / sample_rate as f32,
            fade: sample_rate / 200,
            total: 0,
        }
    }

    /// `left` = frames still to play (the UI thread starts a tone by storing into it).
    pub fn add(&mut self, left: &AtomicU32, mix: &mut [f32]) {
        let n = left.load(Relaxed);
        if n == 0 {
            self.total = 0;
            return;
        }
        if n > self.total {
            self.total = n; // a new tone started
        }
        let take = ((mix.len() / 2) as u32).min(n);
        for (k, m) in mix
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .take(take as usize)
            .enumerate()
        {
            let remaining = n - k as u32;
            let played = self.total - remaining;
            let env = (played.min(remaining) as f32 / self.fade as f32).min(1.0);
            let s = self.phase.sin() * 0.125 * env;
            self.phase = (self.phase + self.step) % std::f32::consts::TAU;
            m[0] += s;
            m[1] += s;
        }
        // if the UI restarted the tone meanwhile, keep its value
        let _ = left.compare_exchange(n, n - take, Relaxed, Relaxed);
    }
}

/* ───────────────────────── metronome ───────────────────────── */

/// Shared with the app. Everyone in the room gets the same beat-0 time in server time,
/// converted to their own clock, so all clicks line up in real time.
pub struct MetronomeParams {
    pub on: AtomicBool,
    pub bpm: AtomicF32,
    /// beat 0, in µs on the engine's monotonic clock (see `Engine::set_metronome`)
    pub start_us: AtomicI64,
    pub beats_per_bar: AtomicU32,
    /// beats counted in from `start_us` before bar 1 (whole bars), in a higher click
    pub count_in: AtomicU32,
    pub gain: AtomicF32,
    /// this machine's output latency in µs: each click is played this much ahead, so it
    /// sounds on the beat. The real figure (the driver's report, else the real block),
    /// kept current by the engine
    pub out_latency_us: AtomicU32,
}

impl Default for MetronomeParams {
    fn default() -> Self {
        Self {
            on: AtomicBool::new(false),
            bpm: AtomicF32::new(120.0),
            start_us: AtomicI64::new(0),
            beats_per_bar: AtomicU32::new(4),
            count_in: AtomicU32::new(0),
            gain: AtomicF32::new(0.5),
            out_latency_us: AtomicU32::new(0),
        }
    }
}

pub(crate) struct Metronome {
    sr: f64,
    /// µs from writing a sample until it leaves the speaker (output buffer)
    origin: Instant,
    /// (sample count, µs) where the sample clock was last lined up with the system clock
    anchor: Option<(u64, f64)>,
    samples: u64,
    last_beat: Option<i64>,
    click_left: u32,
    click_len: u32,
    click_phase: f32,
    click_step: f32,
}

impl Metronome {
    pub fn new(sr: u32, origin: Instant) -> Self {
        Self {
            sr: sr as f64,
            origin,
            anchor: None,
            samples: 0,
            last_beat: None,
            click_left: 0,
            click_len: sr / 40, // 25 ms
            click_phase: 0.0,
            click_step: 0.0,
        }
    }

    pub fn add(&mut self, p: &MetronomeParams, mix: &mut [f32]) {
        let now = self.origin.elapsed().as_secs_f64() * 1e6;
        self.add_at(p, mix, now);
    }

    /// `now` = µs since `origin` when this block was requested.
    fn add_at(&mut self, p: &MetronomeParams, mix: &mut [f32], now: f64) {
        let frames = mix.len() / 2;
        // Count samples (smooth, no per-callback timing jitter), but re-anchor to the system
        // clock when they disagree by more than 2 ms (sound card drift, a stall, a restart).
        let expected = self
            .anchor
            .map(|(s, t)| t + (self.samples - s) as f64 * 1e6 / self.sr);
        let block_us = match expected {
            Some(e) if (e - now).abs() < 2000.0 => e,
            _ => {
                self.anchor = Some((self.samples, now));
                now
            }
        };
        self.samples += frames as u64;

        let on = p.on.load(Relaxed);
        if !on {
            self.last_beat = None;
        }
        let period = 60e6 / p.bpm.load().clamp(20.0, 400.0) as f64;
        let t0 = block_us + p.out_latency_us.load(Relaxed) as f64 - p.start_us.load() as f64;
        let per_bar = p.beats_per_bar.load(Relaxed).max(1) as i64;
        let count_in = p.count_in.load(Relaxed) as i64;
        let gain = p.gain.load();

        for (k, m) in mix.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            if on {
                let t = t0 + k as f64 * 1e6 / self.sr;
                if t >= 0.0 {
                    let beat = (t / period).floor() as i64;
                    if self.last_beat != Some(beat) {
                        // when switched on mid-beat, wait for the next beat instead of clicking late
                        let fresh = t - beat as f64 * period < 5_000.0;
                        if self.last_beat.is_some() || fresh {
                            // the downbeat is accented; the bars counted in are a fifth higher,
                            // so that one hears where bar 1 begins
                            let down = (beat - count_in).rem_euclid(per_bar) == 0;
                            let freq = match (beat < count_in, down) {
                                (true, true) => 2640.0,
                                (true, false) => 1980.0,
                                (false, true) => 1760.0,
                                (false, false) => 1320.0,
                            };
                            self.click_step = std::f32::consts::TAU * freq / self.sr as f32;
                            self.click_phase = 0.0;
                            self.click_left = self.click_len;
                        }
                        self.last_beat = Some(beat);
                    }
                }
            }
            if self.click_left > 0 {
                let env = self.click_left as f32 / self.click_len as f32;
                let s = self.click_phase.sin() * env * env * gain;
                self.click_phase += self.click_step;
                self.click_left -= 1;
                m[0] += s;
                m[1] += s;
            }
        }
    }
}

/* ───────────────────────── recording ───────────────────────── */

use crate::recfile::{RecFormat, Sink};

/// Track id used for your own input.
pub const SELF_TRACK: PeerId = 0;
/// Track id of the mix: everyone together, as heard here.
pub const MIX_TRACK: PeerId = PeerId::MAX;
const BLOCK: usize = 256;
/// ~2.5 s of 18 tracks (a full room and the mix) at 48 kHz between the audio thread and the
/// writer: a disk that stops for a moment (an antivirus scan, a drive waking up) loses nothing
const RING_BLOCKS: usize = 8192;
/// The most blocks that wait for the silence before them (see `write_loop`): ~256 MB, 11
/// minutes of one track's sound or 46 seconds of 15 tracks'. Measured, 14 tracks that join
/// a FLAC recording an hour in kept 21,000 (44 MB) waiting at most, 4 tracks 2,300 (5 MB),
/// and as WAV 20 (its silence a hole: see `recfile::make_sparse`; written as zeros, 10,500
/// on a slower drive). Past this, the blocks that come are lost (and said with the
/// recording, as those the disk did not take: see
/// `blocks_past_the_waiting_cap_are_lost_and_counted`).
const HELD_MAX: usize = (256 << 20) / std::mem::size_of::<RecBlock>();

/// How a recording is made.
#[derive(Clone, Debug, Default)]
pub struct RecOptions {
    /// what every file's name starts with (which recording it is, for a file taken out of
    /// its folder)
    pub prefix: String,
    pub format: RecFormat,
    /// also one file of everyone together, as heard here (see [`MIX_TRACK`])
    pub mix: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct RecBlock {
    track: PeerId,
    /// position of the first frame on the recording timeline
    pos: u64,
    frames: u16,
    /// what the track is: 1 (the same sound in both of `data`'s channels) or 2
    channels: u8,
    data: [f32; BLOCK * 2],
}

impl RecBlock {
    const EMPTY: RecBlock = RecBlock {
        track: 0,
        pos: 0,
        frames: 0,
        channels: 2,
        data: [0.0; BLOCK * 2],
    };
}

/// Lives in the output callback while recording. One accumulator per track slot, so blocks
/// go out full (fewer, bigger ring pushes).
pub(crate) struct RecTap {
    tx: rtrb::Producer<RecBlock>,
    acc: Box<[RecBlock]>,
    pub pos: u64,
    /// the mix is wanted too
    pub mix: bool,
    dropped: Arc<AtomicU64>,
    /// when it was asked for (see `RecClock`)
    pub started: Instant,
}

impl RecTap {
    /// `slot` is a stable index per track (0 = self, 1.. = peer slots, then the mix).
    /// `stereo` is interleaved stereo whatever the track is; `channels` says what it is (a
    /// mono track has the same sound in both, and is written as one channel).
    pub fn write(&mut self, slot: usize, track: PeerId, stereo: &[f32], channels: u8) {
        // (filled where it lies: taking the 2 KB block out and putting it back, for every
        // track on every callback, was two copies of it for a few dozen frames)
        let mut pos = self.pos;
        let Self {
            tx, acc, dropped, ..
        } = self;
        let Some(a) = acc.get_mut(slot) else { return };
        let mut rest = stereo;
        // a different track took this slot, there was a gap, or the track turned stereo (or
        // mono): flush what we had
        if a.frames > 0
            && (a.track != track || a.pos + a.frames as u64 != pos || a.channels != channels)
        {
            Self::flush(tx, dropped, a);
        }
        while !rest.is_empty() {
            if a.frames == 0 {
                a.track = track;
                a.pos = pos;
                a.channels = channels;
            }
            let room = BLOCK - a.frames as usize;
            let n = room.min(rest.len() / 2);
            let at = a.frames as usize * 2;
            a.data[at..at + n * 2].copy_from_slice(&rest[..n * 2]);
            a.frames += n as u16;
            pos += n as u64;
            rest = &rest[n * 2..];
            if a.frames as usize == BLOCK {
                Self::flush(tx, dropped, a);
            }
        }
    }

    fn flush(tx: &mut rtrb::Producer<RecBlock>, dropped: &AtomicU64, a: &mut RecBlock) {
        if tx.push(*a).is_err() {
            dropped.fetch_add(1, Relaxed);
        }
        a.frames = 0;
    }

    /// The recording reaches `pos` though no track has sound there: its end is silence
    /// (it stopped while the DAW processed nothing). Every file is made that long.
    pub fn end_at(&mut self, pos: u64) {
        let mut end = RecBlock {
            pos,
            ..RecBlock::EMPTY
        };
        Self::flush(&mut self.tx, &self.dropped, &mut end);
    }

    /// Pushes partial blocks (called once when recording stops).
    pub fn flush_all(&mut self) {
        let Self {
            tx, acc, dropped, ..
        } = self;
        for a in acc.iter_mut().filter(|a| a.frames > 0) {
            Self::flush(tx, dropped, a);
        }
    }
}

/// What a finished recording produced.
#[derive(Debug, Clone)]
pub struct RecordingResult {
    pub dir: PathBuf,
    pub files: Vec<PathBuf>,
    pub seconds: f32,
    /// blocks lost because the disk could not keep up (should be 0)
    pub dropped_blocks: u64,
    /// the most blocks that waited at once for the silence before them (see `write_loop`)
    #[cfg_attr(not(test), expect(dead_code, reason = "measured by the tests; logged"))]
    pub(crate) held_most: usize,
}

/// The writer side: a thread that drains the ring into one file per track.
pub(crate) struct Recorder {
    thread: thread::JoinHandle<Result<RecordingResult, String>>,
    /// writing failed (a full disk…): said here as soon as it happens, so that the user
    /// hears of it then and not when the recording is stopped an hour later
    error: Arc<Mutex<Option<String>>>,
}

impl Recorder {
    /// Creates the tap (goes to the audio thread) and starts the writer.
    /// `names` maps track ids to display names; it is read when a track first appears.
    /// Files are named `<prefix><number> <name>.<ext>`.
    pub fn start(
        dir: PathBuf,
        opts: RecOptions,
        sample_rate: u32,
        names: Arc<Mutex<HashMap<PeerId, String>>>,
        slots: usize,
    ) -> Result<(RecTap, Recorder), String> {
        let limits = Limits {
            part_frames: opts.format.part_frames(),
            held_max: HELD_MAX,
        };
        Self::start_with(dir, opts, sample_rate, names, slots, limits)
    }

    /// (tests use small parts, and hold few blocks)
    fn start_with(
        dir: PathBuf,
        opts: RecOptions,
        sample_rate: u32,
        names: Arc<Mutex<HashMap<PeerId, String>>>,
        slots: usize,
        limits: Limits,
    ) -> Result<(RecTap, Recorder), String> {
        std::fs::create_dir_all(&dir)
            .map_err(|e| gachi_lang::tr!("rec.cant_create_recording", e))?;
        let (tx, rx) = rtrb::RingBuffer::new(RING_BLOCKS);
        let dropped = Arc::new(AtomicU64::new(0));
        let error = Arc::new(Mutex::new(None));
        let tap = RecTap {
            tx,
            acc: vec![RecBlock::EMPTY; slots].into_boxed_slice(),
            pos: 0,
            mix: opts.mix,
            dropped: dropped.clone(),
            started: Instant::now(),
        };
        let said = error.clone();
        let thread = thread::Builder::new()
            .name("gachi-rec-writer".into())
            .spawn(move || write_loop(rx, dir, opts, sample_rate, names, dropped, said, limits))
            .map_err(|e| e.to_string())?;
        Ok((tap, Recorder { thread, error }))
    }

    /// Writing failed: why. The recording goes on taking sound (and throwing it away) until
    /// it is stopped; what was written until then is kept.
    pub fn error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|e| e.clone())
    }

    /// Waits for the writer to finish (the tap must already be dropped by the audio thread).
    pub fn finish(self) -> Result<RecordingResult, String> {
        self.thread
            .join()
            .map_err(|_| gachi_lang::tr!("rec.something_went_wrong"))?
    }
}

/// `s` as (part of) a file name: without the characters Windows does not take in one.
pub fn safe_name(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| {
            if r#"\/:*?"<>|"#.contains(c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let s = s.trim().trim_end_matches('.').to_string();
    if s.is_empty() {
        "track".into()
    } else {
        s
    }
}

/// How much of a recording one file holds, and how many blocks may wait.
#[derive(Clone, Copy)]
struct Limits {
    /// frames to a file (see [`RecFormat::part_frames`])
    part_frames: u64,
    /// see [`HELD_MAX`]
    held_max: usize,
}

/// What every track of one recording is written with.
struct Files<'a> {
    dir: &'a Path,
    prefix: &'a str,
    format: RecFormat,
    sample_rate: u32,
    /// frames to a file (see [`RecFormat::part_frames`])
    part_frames: u64,
}

/// One track of a recording: its files (one per part of the timeline).
struct Track {
    /// the file being written (opened with the first frame that goes into it)
    sink: Option<Sink>,
    /// which part of the timeline that file is
    part: u64,
    /// frames of the timeline this track is written up to
    written: u64,
    /// its number (the mix has none) and name in the file names
    n: Option<usize>,
    name: String,
    /// 1 or 2: a track sent as mono is written as mono
    channels: usize,
    /// it was mono and turned stereo: its files from then on say so
    widened: bool,
    files: Vec<PathBuf>,
    mono: Vec<f32>,
    /// its blocks that wait for the silence before them to be written (see `write_loop`)
    held: VecDeque<RecBlock>,
}

impl Track {
    /// A track whose first sound is at `pos`: it starts with the part `pos` is in (a track
    /// that joins hours in has no files of silence for the hours before).
    fn new(n: Option<usize>, name: String, pos: u64, channels: usize, part_frames: u64) -> Self {
        Self {
            sink: None,
            part: pos / part_frames,
            written: pos - pos % part_frames,
            n,
            name,
            channels,
            widened: false,
            files: Vec::new(),
            mono: Vec::new(),
            held: VecDeque::new(),
        }
    }

    /// Silence up to where `b` starts, then its sound.
    fn block(&mut self, f: &Files, b: &RecBlock) -> Result<(), String> {
        let gap = b.pos.saturating_sub(self.written);
        let frames = b.frames as usize;
        self.put(f, None, gap)?;
        self.widen(if b.channels == 1 { 1 } else { 2 })?;
        self.put(f, Some(&b.data[..frames * 2]), frames as u64)
    }

    /// The track is `channels` wide from here. A file cannot change its width: a mono
    /// track that turns stereo goes on in a stereo file (one that turns mono stays in its
    /// stereo file, the same sound in both channels).
    fn widen(&mut self, channels: usize) -> Result<(), String> {
        if channels > self.channels {
            self.close()?;
            self.widened = !self.files.is_empty();
            self.channels = channels;
        }
        Ok(())
    }

    fn file_name(&self, f: &Files, part: u64) -> String {
        let num = self.n.map(|n| format!("{n:02} ")).unwrap_or_default();
        let wide = if self.widened {
            gachi_lang::tr!("rec.stereo_file")
        } else {
            String::new()
        };
        let more = if part > 0 {
            format!(" - {}", part + 1)
        } else {
            String::new()
        };
        format!(
            "{}{num}{}{wide}{more}.{}",
            f.prefix,
            safe_name(&self.name),
            f.format.ext()
        )
    }

    /// Writes `frames` frames at the track's end, into the part (or parts) they fall in:
    /// `data` (interleaved stereo), or silence.
    fn put(&mut self, f: &Files, data: Option<&[f32]>, frames: u64) -> Result<(), String> {
        let mut done = 0;
        while done < frames {
            let part = self.written / f.part_frames;
            if self.sink.is_none() || part != self.part {
                self.close()?;
                let path = f.dir.join(self.file_name(f, part));
                let mut sink = Sink::create(&path, f.format, self.channels, f.sample_rate)?;
                self.files.push(path);
                // a file that starts inside its part (the track turned stereo there):
                // silence up to here, so that it lines up with every other file
                sink.silence(self.written - part * f.part_frames, self.channels)?;
                self.sink = Some(sink);
                self.part = part;
            }
            let Self {
                sink,
                mono,
                channels,
                ..
            } = self;
            let Some(sink) = sink.as_mut() else { break };
            let n = (frames - done).min((part + 1) * f.part_frames - self.written);
            match data {
                Some(d) => {
                    let d = &d[done as usize * 2..(done + n) as usize * 2];
                    if *channels == 2 {
                        sink.write(d)?;
                    } else {
                        mono.clear();
                        mono.extend(d.iter().step_by(2));
                        sink.write(mono)?;
                    }
                }
                None => sink.silence(n, *channels)?,
            }
            self.written += n;
            done += n;
        }
        Ok(())
    }

    /// Finishes the file being written (its header gets the length).
    fn close(&mut self) -> Result<(), String> {
        match self.sink.take() {
            Some(s) => s.finish(),
            None => Ok(()),
        }
    }
}

/// Drains the ring into the files. A track that joins late (or comes back after a long
/// while) gets silence before its sound, so that every file lines up: an hour of it for one
/// that joins an hour in, seconds of writing. Its blocks wait meanwhile (in `Track::held`),
/// and the silence is written a second at a time, one track after the other, with the
/// ring drained in between: the others' sound goes on to the disk as it comes. (Written in
/// one go, with every block that came meanwhile waiting, 14 tracks that joined a FLAC
/// recording an hour in kept 107,000 blocks, 220 MB, waiting: see [`HELD_MAX`].)
#[allow(clippy::too_many_arguments)]
fn write_loop(
    mut rx: rtrb::Consumer<RecBlock>,
    dir: PathBuf,
    opts: RecOptions,
    sample_rate: u32,
    names: Arc<Mutex<HashMap<PeerId, String>>>,
    dropped: Arc<AtomicU64>,
    said: Arc<Mutex<Option<String>>>,
    limits: Limits,
) -> Result<RecordingResult, String> {
    let prefix = safe_prefix(&opts.prefix);
    let f = Files {
        dir: &dir,
        prefix: &prefix,
        format: opts.format,
        sample_rate,
        part_frames: limits.part_frames,
    };
    let mut w = Writer::new(&f, limits.held_max, &names, &dropped, &said);
    loop {
        let mut got = false;
        while let Ok(b) = rx.pop() {
            got = true;
            w.take(b);
        }
        // a second of a late track's silence, then the ring again
        if w.fill_step() {
            continue;
        }
        if !got {
            if rx.is_abandoned() && rx.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    let Writer {
        tracks,
        order,
        end,
        err,
        held_most,
        ..
    } = w;
    if held_most > 0 {
        tracing::info!(
            held_most,
            "recording: blocks waited for the silence before them"
        );
    }
    let (files, err) = finish_tracks(&f, tracks, order, end, err);
    if let Some(e) = err {
        return Err(if files.is_empty() {
            e
        } else {
            gachi_lang::tr!("rec.e_what_recorded", e)
        });
    }
    Ok(RecordingResult {
        dir,
        files,
        seconds: end as f32 / sample_rate as f32,
        dropped_blocks: dropped.load(Relaxed),
        held_most,
    })
}

/// The writer's side of a recording, between blocks (see `write_loop`).
struct Writer<'a> {
    f: &'a Files<'a>,
    /// the silence written at once, between two drains of the ring: a second
    step: u64,
    tracks: HashMap<PeerId, Track>,
    order: Vec<PeerId>,
    /// tracks whose blocks wait for the silence before them, first come first
    filling: VecDeque<PeerId>,
    /// the recording's end so far
    end: u64,
    err: Option<String>,
    /// blocks waiting, and the most that did at once (see [`HELD_MAX`])
    held: usize,
    held_most: usize,
    held_max: usize,
    names: &'a Mutex<HashMap<PeerId, String>>,
    dropped: &'a AtomicU64,
    said: &'a Mutex<Option<String>>,
}

impl<'a> Writer<'a> {
    fn new(
        f: &'a Files<'a>,
        held_max: usize,
        names: &'a Mutex<HashMap<PeerId, String>>,
        dropped: &'a AtomicU64,
        said: &'a Mutex<Option<String>>,
    ) -> Self {
        Self {
            f,
            step: (f.sample_rate as u64).max(1),
            tracks: HashMap::new(),
            order: Vec::new(),
            filling: VecDeque::new(),
            end: 0,
            err: None,
            held: 0,
            held_most: 0,
            held_max,
            names,
            dropped,
            said,
        }
    }

    /// A block from the ring: written, or waiting behind its track's silence.
    fn take(&mut self, b: RecBlock) {
        if self.err.is_some() {
            return;
        }
        // (the recording's end, in silence: see `RecTap::end_at`)
        if b.frames == 0 {
            self.end = self.end.max(b.pos);
            return;
        }
        let t = self
            .tracks
            .entry(b.track)
            .or_insert_with(|| new_track(&b, &mut self.order, self.names, self.f.part_frames));
        let waits = !t.held.is_empty() || b.pos.saturating_sub(t.written) > self.step;
        if !waits {
            let wrote = t.block(self.f, &b);
            let written = t.written;
            self.wrote(wrote, written);
            return;
        }
        if self.held >= self.held_max {
            if self.dropped.fetch_add(1, Relaxed) == 0 {
                tracing::warn!("recording: too many blocks wait for the silence before them");
            }
            return;
        }
        if t.held.is_empty() {
            self.filling.push_back(b.track);
        }
        t.held.push_back(b);
        self.held += 1;
        self.held_most = self.held_most.max(self.held);
    }

    /// A second of the first waiting track's silence, or its blocks once the silence is
    /// written. `false`: none waits.
    fn fill_step(&mut self) -> bool {
        let Some(&id) = self.filling.front() else {
            return false;
        };
        let Some(t) = self.tracks.get_mut(&id) else {
            self.filling.pop_front();
            return true;
        };
        if let Some(b) = t.held.front() {
            let gap = b.pos.saturating_sub(t.written);
            if gap > 0 {
                let wrote = t.put(self.f, None, gap.min(self.step));
                let written = t.written;
                self.wrote(wrote, written);
                return true;
            }
        }
        // its silence is written: its blocks follow, up to one with a long gap again
        let (mut wrote, mut more) = (Ok(()), false);
        while let Some(b) = t.held.front() {
            if b.pos.saturating_sub(t.written) > self.step {
                more = true;
                break;
            }
            let Some(b) = t.held.pop_front() else { break };
            self.held -= 1;
            wrote = t.block(self.f, &b);
            if wrote.is_err() {
                break;
            }
            self.end = self.end.max(t.written);
        }
        let written = t.written;
        if !more {
            self.filling.pop_front();
        }
        self.wrote(wrote, written);
        true
    }

    /// After a write: the end so far, or what went wrong (said at once; nothing more is
    /// written, and what waited is let go).
    fn wrote(&mut self, wrote: Result<(), String>, written: u64) {
        match wrote {
            Ok(()) => self.end = self.end.max(written),
            Err(e) => {
                tracing::error!("recording: {e}");
                if let Ok(mut s) = self.said.lock() {
                    *s = Some(e.clone());
                }
                self.err = Some(e);
                self.filling.clear();
                for t in self.tracks.values_mut() {
                    t.held.clear();
                }
                self.held = 0;
            }
        }
    }
}

/// The start of every file's name as it is given, less what a file name cannot have (it
/// ends in a space, and may be empty).
fn safe_prefix(prefix: &str) -> String {
    prefix
        .chars()
        .map(|c| {
            if r#"\/:*?"<>|"#.contains(c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// The track a first block opens: our own is number 0, the others are numbered in the
/// order they come (`order`, which it joins), the mix has no number.
fn new_track(
    b: &RecBlock,
    order: &mut Vec<PeerId>,
    names: &Mutex<HashMap<PeerId, String>>,
    part_frames: u64,
) -> Track {
    let channels = if b.channels == 1 { 1 } else { 2 };
    let (n, name) = match b.track {
        SELF_TRACK => (Some(0), None),
        MIX_TRACK => (None, Some(gachi_lang::tr!("rec.mix_file"))),
        _ => (
            Some(
                order
                    .iter()
                    .filter(|&&t| t != SELF_TRACK && t != MIX_TRACK)
                    .count()
                    + 1,
            ),
            None,
        ),
    };
    let name = name
        .or_else(|| names.lock().ok().and_then(|n| n.get(&b.track).cloned()))
        .unwrap_or_else(|| format!("peer{}", b.track));
    order.push(b.track);
    Track::new(n, name, b.pos, channels, part_frames)
}

/// Finishes every file, also when writing failed along the way (a full disk): what was
/// written until then stays a file that plays. Left unfinished, its header said "empty",
/// and the whole recording was lost with the last minute. Gives the files, and the first
/// thing that went wrong.
fn finish_tracks(
    f: &Files,
    mut tracks: HashMap<PeerId, Track>,
    order: Vec<PeerId>,
    end: u64,
    mut err: Option<String>,
) -> (Vec<PathBuf>, Option<String>) {
    let mut files = Vec::new();
    for id in order {
        let Some(mut t) = tracks.remove(&id) else {
            continue;
        };
        if err.is_none() {
            // every track as long as the longest (within its last file: one that ended parts
            // ago is not filled up with files of silence)
            let part_end = (t.written.max(1) - 1) / f.part_frames * f.part_frames + f.part_frames;
            let pad = end.min(part_end).saturating_sub(t.written);
            err = t.put(f, None, pad).err();
        }
        if let Err(e) = t.close() {
            err.get_or_insert(e);
        }
        files.append(&mut t.files);
    }
    (files, err)
}

#[cfg(test)]
mod tests;
