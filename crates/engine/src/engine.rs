use crate::device::{asio_host, find_device, HostChoice};
use crate::extras::{
    Metronome, MetronomeParams, RecOptions, RecTap, Recorder, RecordingResult, ToneGen, MIX_TRACK,
    SELF_TRACK,
};
use crate::frame::Frame;
use crate::jitter::JitterBuffer;
use crate::meter::{ChannelMeters, Meter, MAX_INPUT_METERS};
use crate::params::{PeerParams, SelfParams};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample};
use gachi_proto::audio::MAX_FRAMES;
use gachi_proto::PeerId;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU8, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

mod daw;
mod feedback_check;
mod input;
mod output;
mod streams;

use daw::*;
use feedback_check::*;
use input::*;
use output::*;
use streams::*;

/// Max peers mixed at once (slots are preallocated).
pub const MAX_PEERS: usize = 16;

/// Callback blocks are processed in chunks of this many frames (scratch buffers are this big).
const CHUNK: usize = 2048;

/// Per-peer ring between the network thread and the output callback: as many packets as
/// the jitter buffer has slots. After a stall everything sent meanwhile arrives within a
/// millisecond, between two callbacks; at 64 a stall over ~40 ms overflowed it, and the
/// packets dropped were the newest, the very ones playback goes on with (a Wi-Fi-like link
/// in `policy_sim`: four times as much broken sound).
const PEER_RING: usize = 256;

/// Own sound from the input to the output callback, in samples (interleaved stereo): two
/// of the biggest blocks.
const MONITOR_RING: usize = CHUNK * 2 * 2;

/// Receives each finished packet from the input callback. Called on the audio thread:
/// must not block or allocate.
pub trait PacketSink: Send + 'static {
    fn send(&mut self, frame: &Frame);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputChannels {
    /// one input (0-based), sent as mono
    Mono(usize),
    /// two inputs (0-based), sent as stereo
    Stereo(usize, usize),
    /// a mono input (e.g. a mic) in the center plus a stereo pair on top (e.g. the
    /// interface's loopback with a backing track), sent as stereo
    Mix { mono: usize, pair: (usize, usize) },
}

impl InputChannels {
    pub fn is_mono(&self) -> bool {
        matches!(self, Self::Mono(_))
    }

    /// Packed into one number, so the audio thread can pick up a change from an atomic.
    pub fn encode(self) -> u64 {
        let (tag, a, b, c) = match self {
            Self::Mono(i) => (1u64, i, 0, 0),
            Self::Stereo(i, j) => (2, i, j, 0),
            Self::Mix { mono, pair: (i, j) } => (3, mono, i, j),
        };
        let f = |x: usize| (x as u64) & 0xFFFF;
        tag << 56 | f(a) | f(b) << 16 | f(c) << 32
    }

    pub fn decode(v: u64) -> Option<Self> {
        let f = |shift: u32| ((v >> shift) & 0xFFFF) as usize;
        match v >> 56 {
            1 => Some(Self::Mono(f(0))),
            2 => Some(Self::Stereo(f(0), f(16))),
            3 => Some(Self::Mix {
                mono: f(0),
                pair: (f(16), f(32)),
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub host: HostChoice,
    /// device name; `None`/empty = system default
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub sample_rate: u32,
    pub buffer_size: u32,
    /// frames per network packet; 0 = follow the device's block (see [`auto_packet_frames`])
    pub packet_frames: u16,
    pub input: InputChannels,
    /// the two outputs of the device (0-based: left, right) the mix is played on; the
    /// device's other outputs get silence. A pair the device does not have: its first two.
    pub output: (usize, usize),
}

/// The largest packet "automatic" makes: a lost packet is a hole this long (1.3 ms at
/// 48 kHz) and the jitter buffer counts in these, so bigger blocks are sent in parts.
pub const AUTO_PACKET_MAX: usize = 64;

/// The packet size that fits a device block of `block` frames: the block itself up to
/// [`AUTO_PACKET_MAX`], else the largest equal part of it that is not bigger (96 → 48,
/// 128 → 64, 144 → 48, 480 → 60). A packet as long as the block leaves when the block
/// arrives: a smaller one gains nothing (the block's packets leave together) and costs
/// packets, a bigger or uneven one waits for the next block. Blocks with no usable equal
/// part (a prime number of frames, say) get the maximum.
pub fn auto_packet_frames(block: usize) -> usize {
    const MIN: usize = 8;
    if block == 0 {
        return AUTO_PACKET_MAX;
    }
    if block <= AUTO_PACKET_MAX {
        // (tiny blocks: several to a packet)
        return if block >= MIN {
            block
        } else {
            block * MIN.div_ceil(block)
        };
    }
    match (MIN * 2..=AUTO_PACKET_MAX)
        .rev()
        .find(|d| block.is_multiple_of(*d))
    {
        Some(d) => d,
        None => AUTO_PACKET_MAX,
    }
}

/// What the device actually gave us (may differ from what was asked).
#[derive(Clone, Debug)]
pub struct StreamInfo {
    pub sample_rate: u32,
    /// `None` when the driver picks the buffer size itself
    pub buffer_size: Option<u32>,
    pub input_device: String,
    pub output_device: String,
    /// how many input channels the input device has
    pub input_channels: u16,
    /// ASIO: the driver's own (input, output) latency in frames, as it reports it (buffer
    /// plus safety offset and transfer: more than the buffer alone). `None` elsewhere.
    pub driver_latency: Option<(u32, u32)>,
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("no {0} device")]
    NoDevice(&'static str),
    #[error("unsupported device config: {0}")]
    Unsupported(String),
    /// the driver said no: reading its format, opening a stream or starting it (see
    /// [`EngineError::format_not_readable`])
    #[error("audio device: {0}")]
    Device(#[from] cpal::Error),
    #[error("audio thread failed: {0}")]
    Thread(String),
    /// the driver chosen has outputs only (a DAC's): nothing of ours to send (see
    /// `device::one_driver`)
    #[error("the driver has no inputs")]
    NoInputs,
    /// the driver chosen has inputs only: nothing to play the others on
    #[error("the driver has no outputs")]
    NoOutputs,
    /// an engine of this program has the ASIO driver open (see `host_thread::Kept::busy`)
    #[error("the audio device is still open here: try again in a moment")]
    Busy,
}

/// Handle to a peer's slot in the mixer.
#[derive(Clone)]
pub struct PeerHandle {
    pub params: Arc<PeerParams>,
    pub meter: Arc<Meter>,
    pub stats: Arc<SharedJitterStats>,
}

const WARMUP_CALLBACKS: u32 = 8;
/// How long a block size counts for what delays are worked out from (see
/// [`CallbackStats::recent`]): this many frames, 5 s at 48 kHz, and up to as long again.
const RECENT_FRAMES: u32 = 240_000;

/// Frames per callback as the driver actually delivers them (not always what was asked
/// for). Written by the audio callbacks.
pub struct CallbackStats {
    pub last: AtomicU32,
    pub min: AtomicU32,
    pub max: AtomicU32,
    pub count: AtomicU32,
    /// the largest of this stretch of `RECENT_FRAMES` frames, of the stretch before, and the
    /// frames this one has had (see [`CallbackStats::recent`])
    now_max: AtomicU32,
    before_max: AtomicU32,
    stretch: AtomicU32,
    /// input side: frames per network packet in use now (it follows the block when the
    /// packet size is automatic)
    pub packet: AtomicU32,
    /// how long our processing takes per callback (incl. sending, on the input side)
    pub load: crate::load::CallbackLoad,
}

impl Default for CallbackStats {
    fn default() -> Self {
        Self {
            last: AtomicU32::new(0),
            min: AtomicU32::new(u32::MAX),
            max: AtomicU32::new(0),
            count: AtomicU32::new(0),
            now_max: AtomicU32::new(0),
            before_max: AtomicU32::new(0),
            stretch: AtomicU32::new(0),
            packet: AtomicU32::new(0),
            load: Default::default(),
        }
    }
}

impl CallbackStats {
    #[inline]
    fn record(&self, frames: u32) {
        self.last.store(frames, Relaxed);
        // the first callbacks are not typical (a driver may fill its whole output buffer
        // once before settling into its period)
        if self.count.fetch_add(1, Relaxed) >= WARMUP_CALLBACKS {
            self.min.fetch_min(frames, Relaxed);
            self.max.fetch_max(frames, Relaxed);
            // (one writer: the callback)
            self.now_max.fetch_max(frames, Relaxed);
            let had = self.stretch.load(Relaxed).saturating_add(frames);
            if had >= RECENT_FRAMES {
                self.before_max.store(self.now_max.load(Relaxed), Relaxed);
                self.now_max.store(0, Relaxed);
                self.stretch.store(0, Relaxed);
            } else {
                self.stretch.store(had, Relaxed);
            }
        }
    }

    /// The largest block of the last 5-10 s (`RECENT_FRAMES`) once past the first few, if
    /// known yet: what delays are worked out from (the jitter buffers' floor, the latency
    /// shown, the metronome's lead). A DAW that hands over one big block (512 frames, among
    /// 64s) left the floor at that for the rest of the room, 9 ms more; one that keeps
    /// coming back is kept. (The largest of all is for the stats: [`CallbackStats::range`].)
    pub fn recent(&self) -> Option<u32> {
        match self.count.load(Relaxed) {
            0 => None,
            n if n <= WARMUP_CALLBACKS => Some(self.last.load(Relaxed)),
            _ => Some(
                self.now_max
                    .load(Relaxed)
                    .max(self.before_max.load(Relaxed)),
            ),
        }
    }

    /// (min, max) frames per callback once past the first few, if known yet.
    pub fn range(&self) -> Option<(u32, u32)> {
        match self.count.load(Relaxed) {
            0 => None,
            // still warming up: the latest callback is a better guess than nothing
            n if n <= WARMUP_CALLBACKS => {
                let last = self.last.load(Relaxed);
                Some((last, last))
            }
            _ => Some((self.min.load(Relaxed), self.max.load(Relaxed))),
        }
    }
}

/// Jitter stats published by the output callback.
#[derive(Default)]
pub struct SharedJitterStats {
    pub depth: AtomicU32,
    pub target: AtomicU32,
    pub underruns: AtomicU32,
    pub concealed: AtomicU32,
    pub late: AtomicU32,
    /// clock drift correction currently applied, ppm
    pub drift_ppm: AtomicI32,
    /// µs between the sender's deliveries (see `JitterStats::delivery_us`); 0 until known
    pub delivery_us: AtomicU32,
    /// the packets that wait, averaged, in hundredths (see `JitterStats::fill_centi`); 0
    /// while nothing plays
    pub fill_centi: AtomicU32,
}

/// Gains move to where the faders (and mute, solo) put them over a few ms instead of
/// jumping: a jump in the middle of a sound is a click, and a fader dragged is a row of
/// them. `cur` is NaN until first used (then it starts at the target).
const GLIDE_S: f32 = 0.004;

fn glide_step(sample_rate: u32) -> f32 {
    1.0 - (-1.0 / (GLIDE_S * sample_rate.max(1) as f32)).exp()
}

/// `cur` is at `target` (or is put there, when new or as good as there).
#[inline]
fn settled(cur: &mut f32, target: f32) -> bool {
    if cur.is_nan() || (*cur - target).abs() < 1e-4 {
        *cur = target;
    }
    *cur == target
}

/// One sample's step of `cur` towards `target`.
#[inline]
fn glide(cur: &mut f32, target: f32, step: f32) -> f32 {
    *cur += (target - *cur) * step;
    *cur
}

enum Cmd {
    AddPeer(Box<PeerSlot>),
    RemovePeer(PeerId),
    StartRec(Box<RecTap>),
    /// (when it was asked for: see `RecClock`)
    StopRec(Instant),
}

/// Things the audio thread hands back so they are freed elsewhere.
enum Garbage {
    Peer(#[allow(dead_code)] Box<PeerSlot>),
    Rec(#[allow(dead_code)] Box<RecTap>),
}

fn pack_latency(l: Option<(u32, u32)>) -> u64 {
    l.map_or(0, |(i, o)| (i as u64) << 32 | o as u64)
}

fn unpack_latency(v: u64) -> Option<(u32, u32)> {
    (v != 0).then_some(((v >> 32) as u32, v as u32))
}

/// Where the cpal streams live (they cannot move between threads).
enum Owner {
    /// the shared ASIO thread (see `host_thread`), by stream id
    Asio(u64),
    /// DAW mode: our bridge thread, woken by each block the plugin hands over
    #[cfg(windows)]
    Bridge {
        stop: Arc<AtomicBool>,
        thread: Option<thread::JoinHandle<()>>,
        end: Arc<gachi_bridge::AppEnd>,
    },
}

pub struct Engine {
    cmd_tx: rtrb::Producer<Cmd>,
    garbage_rx: rtrb::Consumer<Garbage>,
    owner: Owner,
    pub info: StreamInfo,
    pub self_params: Arc<SelfParams>,
    pub self_meter: Arc<Meter>,
    pub master_meter: Arc<Meter>,
    /// peak per input channel of the device (see [`StreamInfo::input_channels`])
    pub input_meters: Arc<ChannelMeters>,
    pub metronome: Arc<MetronomeParams>,
    /// frames per input / output callback, as the driver really runs
    pub input_cb: Arc<CallbackStats>,
    pub output_cb: Arc<CallbackStats>,
    /// a stream reported an error (device unplugged, driver reset…)
    failed: Arc<AtomicU8>,
    started: Instant,
    origin: Instant,
    recorder: Option<Recorder>,
    rec_tap_back: bool,
    /// the (input, output) latency the ASIO driver reports now, packed `in << 32 | out`
    /// (0 = never told): read at the start and again at every driver check
    driver_latency_now: std::sync::atomic::AtomicU64,
    /// the others' sound comes back in what we send (see `feedback`)
    feedback: Arc<AtomicBool>,
    fb_stop: Arc<AtomicBool>,
    fb_thread: Option<thread::JoinHandle<()>>,
}

impl Engine {
    /// Opens the devices and starts both callbacks. cpal streams are not `Send` on every
    /// platform, so they live on an owner thread until the engine is dropped: the shared
    /// ASIO thread for ASIO (drivers are bound to one thread), else a thread of our own.
    pub fn start(cfg: EngineConfig, sink: Box<dyn PacketSink>) -> Result<Self, EngineError> {
        Self::start_shared(cfg, sink, Arc::default())
    }

    /// [`Engine::start`] with our own sound's controls (mute, gain, ...) handed in, as they
    /// are set: a room keeps one set for each engine it opens, so that what is set while a
    /// device reopens (the mute button pressed meanwhile) is on the new one from its first
    /// block. It sends from there, and the defaults (not muted, gain 1) let a muted input
    /// out until they were set. (Its input channels and output pair are this engine's.)
    pub fn start_shared(
        cfg: EngineConfig,
        sink: Box<dyn PacketSink>,
        self_params: Arc<SelfParams>,
    ) -> Result<Self, EngineError> {
        Self::start_within(cfg, sink, self_params, crate::host_thread::SLOW)
    }

    /// [`Engine::start_shared`], giving the driver at most `limit` to open the device
    /// (tests make it run out on purpose: see `asio_tests`).
    pub(crate) fn start_within(
        cfg: EngineConfig,
        sink: Box<dyn PacketSink>,
        self_params: Arc<SelfParams>,
        limit: std::time::Duration,
    ) -> Result<Self, EngineError> {
        // (room to spare: a whole room joining or leaving at once is 15 commands, and what
        // does not fit the way back would be freed on the audio thread)
        let (cmd_tx, cmd_rx) = rtrb::RingBuffer::new(128);
        let (garbage_tx, garbage_rx) = rtrb::RingBuffer::new(128);
        self_params.input_map.store(cfg.input.encode(), Relaxed);
        if cfg.host != HostChoice::Daw {
            self_params
                .output_pair
                .store(crate::params::encode_output(cfg.output), Relaxed);
        }
        let self_meter = Arc::new(Meter::default());
        let input_meters = Arc::new(ChannelMeters::default());
        let master_meter = Arc::new(Meter::default());
        let metronome = Arc::new(MetronomeParams::default());
        let input_cb = Arc::new(CallbackStats::default());
        let output_cb = Arc::new(CallbackStats::default());
        let failed = Arc::new(AtomicU8::new(RUNNING));
        let origin = Instant::now();
        let feedback = Arc::new(AtomicBool::new(false));
        let fb_stop = Arc::new(AtomicBool::new(false));
        let (fb_thread, fb_sent, fb_played) = start_feedback_check(&feedback, &fb_stop);
        let shared = Shared {
            self_params: self_params.clone(),
            self_meter: self_meter.clone(),
            master_meter: master_meter.clone(),
            input_meters: input_meters.clone(),
            metronome: metronome.clone(),
            input_cb: input_cb.clone(),
            output_cb: output_cb.clone(),
            failed: failed.clone(),
            origin,
            fb_sent,
            fb_played,
        };

        let daw = cfg.host == HostChoice::Daw;
        let (owner, info) = match open(cfg, sink, cmd_rx, garbage_tx, shared, limit) {
            Ok(opened) => opened,
            Err(e) => {
                // (no engine to stop it when it goes: it would wake every 100 ms for good,
                // one more with every failed try)
                fb_stop.store(true, Relaxed);
                if let Some(t) = fb_thread {
                    let _ = t.join();
                }
                return Err(e);
            }
        };
        // (DAW mode: the plugin may not be there yet, and it reports its block size itself)
        if !daw {
            wait_for_first_callbacks(&output_cb);
        }
        let mut info = info;
        if info.buffer_size.is_none() {
            info.buffer_size = output_cb.range().map(|(_, max)| max);
        }
        tracing::info!(?info, "audio engine started");
        let driver_latency_now =
            std::sync::atomic::AtomicU64::new(pack_latency(info.driver_latency));
        let engine = Self {
            driver_latency_now,
            cmd_tx,
            garbage_rx,
            owner,
            info,
            self_params,
            self_meter,
            master_meter,
            input_meters,
            metronome,
            input_cb,
            output_cb,
            failed,
            started: Instant::now(),
            origin,
            recorder: None,
            rec_tap_back: false,
            feedback,
            fb_stop,
            fb_thread,
        };
        engine.sync_metronome_latency();
        Ok(engine)
    }

    /// Gives the metronome this machine's real output latency (the driver's report, else
    /// the real block): each click leaves that much early, so everyone hears it on the beat,
    /// whatever buffer and driver they have.
    fn sync_metronome_latency(&self) {
        let (_, out) = self.device_latency();
        let us = (out as f64 * 1e6 / self.info.sample_rate.max(1) as f64) as u32;
        self.metronome.out_latency_us.store(us, Relaxed);
    }

    /// Adds a peer to the mixer. Feed its decoded packets into the returned producer.
    pub fn add_peer(&mut self, id: PeerId) -> (rtrb::Producer<Frame>, PeerHandle) {
        self.collect_garbage();
        let (tx, rx) = rtrb::RingBuffer::new(PEER_RING);
        let handle = PeerHandle {
            params: Arc::new(PeerParams::default()),
            meter: Arc::new(Meter::default()),
            stats: Arc::new(SharedJitterStats::default()),
        };
        let mut jitter = JitterBuffer::new(3);
        jitter.set_output_rate(self.info.sample_rate);
        let slot = Box::new(PeerSlot {
            id,
            rx,
            jitter,
            handle: handle.clone(),
            gains: (f32::NAN, f32::NAN),
            channels: 2,
        });
        if self.cmd_tx.push(Cmd::AddPeer(slot)).is_err() {
            tracing::error!("engine command ring full; peer {id} not added");
        }
        (tx, handle)
    }

    pub fn remove_peer(&mut self, id: PeerId) {
        let _ = self.cmd_tx.push(Cmd::RemovePeer(id));
        self.collect_garbage();
    }

    /// Frees peer slots the audio thread handed back (never free on the audio thread).
    pub fn collect_garbage(&mut self) {
        while let Ok(g) = self.garbage_rx.pop() {
            if matches!(g, Garbage::Rec(_)) {
                self.rec_tap_back = true;
            }
            drop(g);
        }
    }

    /// Plays a 1 kHz tone on the output (not sent to anyone).
    pub fn play_test_tone(&self, secs: f32) {
        self.self_params.test_tone.store(
            (secs.clamp(0.0, 10.0) * self.info.sample_rate as f32) as u32,
            Relaxed,
        );
    }

    /// Metronome clicks on beat 0 at `start` (wall clock) and every beat after. Each peer
    /// converts the room's shared start time to its own wall clock before calling this.
    pub fn set_metronome(&self, on: bool, bpm: f32, start: SystemTime) {
        let m = &self.metronome;
        if on {
            // wall clock → our monotonic clock, via one (now, now) pair
            let now_mono = self.origin.elapsed().as_micros() as i64;
            let delta = match start.duration_since(SystemTime::now()) {
                Ok(ahead) => ahead.as_micros() as i64,
                Err(behind) => -(behind.duration().as_micros() as i64),
            };
            m.bpm.store(bpm);
            m.start_us.store(now_mono + delta);
        }
        m.on.store(on, Relaxed);
    }

    pub fn is_recording(&self) -> bool {
        self.recorder.is_some()
    }

    /// Starts writing one file per track (you + each peer, as heard here) into `dir`.
    /// `names` maps track ids ([`SELF_TRACK`] for you) to file names; peers that join later
    /// get a track that starts with silence, so every file lines up. `opts`: the files'
    /// format and names, and whether the mix is recorded too.
    pub fn start_recording(
        &mut self,
        dir: PathBuf,
        opts: RecOptions,
        names: Arc<Mutex<HashMap<PeerId, String>>>,
    ) -> Result<(), String> {
        if self.recorder.is_some() {
            return Err(gachi_lang::tr!("audio.already_recording"));
        }
        // DAW mode before the plugin is there: there would be nothing to record
        if self.plugin_connected() == Some(false) {
            return Err(gachi_lang::tr!("audio.record_needs_plugin"));
        }
        let (tap, rec) = Recorder::start(dir, opts, self.info.sample_rate, names, MAX_PEERS + 2)?;
        self.rec_tap_back = false;
        self.cmd_tx
            .push(Cmd::StartRec(Box::new(tap)))
            .map_err(|_| gachi_lang::tr!("audio.audio_engine_busy"))?;
        self.recorder = Some(rec);
        Ok(())
    }

    /// The recording cannot be written (a full disk…): why. To be stopped by the caller;
    /// what was written until then is kept.
    pub fn recording_error(&self) -> Option<String> {
        self.recorder.as_ref().and_then(|r| r.error())
    }

    /// Stops recording and waits for the files to be finished.
    pub fn stop_recording(&mut self) -> Option<Result<RecordingResult, String>> {
        Some(
            self.stop_recording_begin()?
                .and_then(|files| files.finish()),
        )
    }

    /// Stops recording; the files are finished by [`RecordingFiles::finish`], which the
    /// caller may do elsewhere (it waits for the disk: seconds for a long FLAC recording).
    pub fn stop_recording_begin(&mut self) -> Option<Result<RecordingFiles, String>> {
        let rec = self.recorder.take()?;
        if self.cmd_tx.push(Cmd::StopRec(Instant::now())).is_ok() {
            // the audio thread flushes and hands the tap back; dropping it ends the writer
            let deadline = Instant::now() + Duration::from_secs(2);
            while !self.rec_tap_back && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
                self.collect_garbage();
            }
        }
        if !self.rec_tap_back {
            // audio thread is not running (device lost): the tap goes away with the engine
            self.recorder = Some(rec);
            return Some(Err(gachi_lang::tr!("audio.audio_device_stopped")));
        }
        Some(Ok(RecordingFiles(rec)))
    }

    /// Input + output buffer latency in ms (what this machine adds on its own).
    /// Input + output buffer in ms, from what the callbacks really get once they ran
    /// (a driver does not always run at the size asked for).
    pub fn local_latency_ms(&self) -> f32 {
        let (i, o) = self.device_latency();
        (i + o) as f32 / self.info.sample_rate as f32 * 1000.0
    }

    /// The device stopped working: a stream error, or (after a 2 s start) the callbacks
    /// stopped coming. `last` is the caller's memory of the callback counts.
    pub fn is_broken(&self, last: &mut (u32, u32)) -> bool {
        if self.failed.load(Relaxed) == FAILED {
            return true;
        }
        if self.is_daw() {
            // no blocks just means no plugin (yet): shown as such, nothing to reopen
            return false;
        }
        let now = (
            self.input_cb.count.load(Relaxed),
            self.output_cb.count.load(Relaxed),
        );
        let stalled = self.started.elapsed() > std::time::Duration::from_secs(2) && now.1 == last.1;
        *last = now;
        stalled
    }

    /// Sends other input channels from now on (no reopening of the device). DAW mode always
    /// sends the plugin's stereo as it comes.
    pub fn set_input(&self, input: InputChannels) {
        if !self.is_daw() {
            self.self_params.input_map.store(input.encode(), Relaxed);
        }
    }

    /// Plays on other outputs of the device from now on (no reopening of it). DAW mode always
    /// hands the plugin its stereo.
    pub fn set_output(&self, pair: (usize, usize)) {
        if !self.is_daw() {
            self.self_params
                .output_pair
                .store(crate::params::encode_output(pair), Relaxed);
        }
    }

    /// The others' sound is coming back in what we send (a DAW routing, a loopback input,
    /// speakers into the microphone): they hear themselves again. Checked once a second.
    pub fn feedback(&self) -> bool {
        self.feedback.load(Relaxed)
    }

    /// Running in DAW mode (no device of our own; see [`HostChoice::Daw`]).
    pub fn is_daw(&self) -> bool {
        #[cfg(windows)]
        let daw = matches!(self.owner, Owner::Bridge { .. });
        #[cfg(not(windows))]
        let daw = false;
        daw
    }

    /// DAW mode: another gachi plugin (a second track) is waiting for the bridge: only one
    /// plugin sends at a time, the other passes its sound through.
    pub fn plugin_waiting(&self) -> bool {
        #[cfg(windows)]
        if let Owner::Bridge { end, .. } = &self.owner {
            return end.plugin_waiting();
        }
        false
    }

    /// DAW mode: whether a gachi plugin is connected and processing (`None` otherwise).
    pub fn plugin_connected(&self) -> Option<bool> {
        #[cfg(windows)]
        if let Owner::Bridge { end, .. } = &self.owner {
            return Some(end.plugin_alive());
        }
        None
    }

    /// ASIO only: whether the driver now runs another sample rate or buffer size than our
    /// streams (changed in its control panel; drivers rarely restart the streams by
    /// themselves), or does not answer at all. Asks the driver: waits at most a second.
    pub fn driver_check(&self) -> DriverCheck {
        let check = self.check_driver();
        // (the latency as it stands now: the callbacks' real size, what the driver says)
        self.sync_metronome_latency();
        check
    }

    fn check_driver(&self) -> DriverCheck {
        // DAW mode: follow the DAW's sample rate (the plugin reports it)
        #[cfg(windows)]
        if let Owner::Bridge { end, .. } = &self.owner {
            let (rate, _) = end.format();
            if rate != 0 && rate != self.info.sample_rate {
                tracing::info!(
                    rate,
                    now_rate = self.info.sample_rate,
                    "DAW sample rate changed"
                );
                return DriverCheck::Changed;
            }
            return DriverCheck::Same;
        }
        if !matches!(self.owner, Owner::Asio(_)) {
            return DriverCheck::Same;
        }
        // the driver's control panel is open: it may not answer until closed (no hang);
        // whatever was changed there is picked up once it is
        if crate::device::panel_open() {
            return DriverCheck::Same;
        }
        // the driver asked for its streams to be started anew (see `err_handler`)
        if self.failed.load(Relaxed) == RESTART {
            return DriverCheck::Changed;
        }
        let Ok(now) = crate::device::asio_driver_now() else {
            return DriverCheck::NoAnswer;
        };
        let Some(crate::device::DriverNow {
            rate,
            pref,
            latency,
        }) = now
        else {
            return DriverCheck::Same;
        };
        if let Some(l) = latency {
            let before = self.driver_latency_now.swap(pack_latency(Some(l)), Relaxed);
            if before != pack_latency(Some(l)) {
                tracing::info!(?l, before = ?unpack_latency(before), "ASIO driver latency now");
            }
        }
        let running = self.output_cb.range().map(|(_, max)| max);
        let rate_changed = rate != 0 && rate != self.info.sample_rate;
        let buffer_changed = pref != 0
            && self.output_cb.count.load(Relaxed) > WARMUP_CALLBACKS
            && running != Some(pref);
        if rate_changed || buffer_changed {
            tracing::info!(
                rate,
                pref,
                ?running,
                now_rate = self.info.sample_rate,
                "ASIO driver settings changed"
            );
            return DriverCheck::Changed;
        }
        DriverCheck::Same
    }

    /// (input, output) latency of this machine's audio in frames: what the ASIO driver
    /// reports now (never less than the callbacks), else the callback sizes.
    pub fn device_latency(&self) -> (u32, u32) {
        let (bi, bo) = self.real_buffers();
        match unpack_latency(self.driver_latency_now.load(Relaxed)) {
            Some((i, o)) => (i.max(bi), o.max(bo)),
            None => (bi, bo),
        }
    }

    /// (input, output) device latency in ms, and whether the driver reported it (else it is
    /// the callback sizes: DAW mode, drivers that do not tell).
    pub fn device_latency_ms(&self) -> (f32, f32, bool) {
        let (i, o) = self.device_latency();
        let ms = |n: u32| n as f32 / self.info.sample_rate.max(1) as f32 * 1000.0;
        (
            ms(i),
            ms(o),
            unpack_latency(self.driver_latency_now.load(Relaxed)).is_some(),
        )
    }

    /// Frames per network packet we send now.
    pub fn packet_frames(&self) -> u32 {
        self.input_cb.packet.load(Relaxed)
    }

    /// (input, output) frames per callback, the largest of late (see
    /// [`CallbackStats::recent`]): measured when known, else what was asked for.
    pub fn real_buffers(&self) -> (u32, u32) {
        let asked = self.info.buffer_size.unwrap_or(480);
        let real = |c: &CallbackStats| c.recent().unwrap_or(asked);
        (real(&self.input_cb), real(&self.output_cb))
    }
}

/// A recording that was stopped, its files still being written out.
pub struct RecordingFiles(Recorder);

impl RecordingFiles {
    /// Waits for the files to be finished.
    pub fn finish(self) -> Result<RecordingResult, String> {
        self.0.finish()
    }
}

/// What the ASIO driver says when asked (see [`Engine::driver_check`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverCheck {
    Same,
    /// another sample rate or buffer size: reopen to follow it
    Changed,
    /// no answer within a second: the driver hangs (reopening would hang too)
    NoAnswer,
}

impl EngineError {
    /// The driver hands out samples in a format we cannot read: closing other programs
    /// would not help.
    pub fn format_not_readable(&self) -> bool {
        match self {
            Self::Unsupported(_) => true,
            Self::Device(e) => e.kind() == cpal::ErrorKind::UnsupportedConfig,
            _ => false,
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.fb_stop.store(true, Relaxed);
        if let Some(t) = self.fb_thread.take() {
            let _ = t.join();
        }
        // a recording still going: its last part (under a block of the file's: up to 255
        // frames) goes in first, as its stop button has it; the files are finished once the
        // streams are gone. Dropped with the rest, it was lost (closing the window, starting
        // the app again)
        let stopped = if self.recorder.is_some() && self.failed.load(Relaxed) == RUNNING {
            self.stop_recording_begin()
        } else {
            None
        };
        match &mut self.owner {
            #[cfg(windows)]
            Owner::Bridge { stop, thread, .. } => {
                stop.store(true, Relaxed);
                if let Some(t) = thread.take() {
                    let _ = t.join();
                }
            }
            Owner::Asio(id) => {
                let id = *id;
                if crate::host_thread::run(crate::host_thread::SLOW, move |kept| kept.release(id))
                    .is_none()
                {
                    // the driver hangs with our streams: the recording finishes whenever
                    // they are let go, not here (that would hang too)
                    if let Some(rec) = self.recorder.take() {
                        let _ = thread::Builder::new()
                            .name("gachi-rec-finish".into())
                            .spawn(move || rec.finish());
                    }
                }
            }
        }
        // streams are gone, so the recording tap is dropped too: finish the files
        if let Some(Ok(files)) = stopped {
            let _ = files.finish();
        }
        if let Some(rec) = self.recorder.take() {
            let _ = rec.finish();
        }
    }
}

#[cfg(test)]
mod callback_stats_tests {
    use super::{CallbackStats, RECENT_FRAMES};

    fn warmed() -> CallbackStats {
        let c = CallbackStats::default();
        for _ in 0..20 {
            c.record(64);
        }
        c
    }

    #[test]
    fn one_big_block_is_forgotten_after_a_while() {
        let c = warmed();
        c.record(512);
        assert_eq!(c.recent(), Some(512));
        for _ in 0..1600 {
            c.record(64);
        }
        assert_eq!(c.recent(), Some(512), "a moment later: still counted");
        for _ in 0..2 * RECENT_FRAMES / 64 {
            c.record(64);
        }
        assert_eq!(c.recent(), Some(64), "back to the small block");
        assert_eq!(c.range(), Some((64, 512)), "the stats keep it");
    }

    #[test]
    fn big_blocks_that_keep_coming_back_count() {
        let c = warmed();
        for i in 0..4 * RECENT_FRAMES / 64 {
            c.record(if i % 1000 == 999 { 512 } else { 64 });
            if i > 1000 {
                assert_eq!(c.recent(), Some(512), "block {i}");
            }
        }
    }
}

#[cfg(test)]
mod input_code_tests {
    use super::InputChannels;

    #[test]
    fn input_routing_survives_the_atomic() {
        for m in [
            InputChannels::Mono(3),
            InputChannels::Stereo(4, 5),
            InputChannels::Mix {
                mono: 0,
                pair: (8, 9),
            },
        ] {
            assert_eq!(InputChannels::decode(m.encode()), Some(m));
        }
        assert_eq!(InputChannels::decode(0), None);
    }
}

#[cfg(all(test, windows))]
mod daw_tests;

#[cfg(test)]
mod monitor_tests;

#[cfg(test)]
mod rec_stop_tests;

#[cfg(all(test, windows, feature = "asio"))]
mod asio_tests;
