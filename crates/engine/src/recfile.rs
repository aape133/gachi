//! The files a recording is written to: WAV or FLAC.
//!
//! All of this runs on the recording's writer thread, never on an audio thread.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

/// What a recording's files are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecFormat {
    /// uncompressed: 16 or 24 bit integers, or 32 bit float
    Wav { bits: u8 },
    /// lossless, around half the size of the same WAV: 16 or 24 bit
    Flac { bits: u8 },
}

impl Default for RecFormat {
    fn default() -> Self {
        Self::Wav { bits: 16 }
    }
}

impl RecFormat {
    /// From the settings' words, with values a format does not have put right.
    pub fn from_settings(format: &str, bits: u32) -> Self {
        match format {
            "flac" => Self::Flac {
                bits: if bits >= 24 { 24 } else { 16 },
            },
            _ => Self::Wav {
                bits: if bits >= 32 {
                    32
                } else if bits >= 24 {
                    24
                } else {
                    16
                },
            },
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Self::Wav { .. } => "wav",
            Self::Flac { .. } => "flac",
        }
    }

    /// Frames one file holds before a track goes on in the next. A WAV file holds 4 GB,
    /// and past that its length field wraps around (the file then reads as a few minutes):
    /// 3.84 GB of stereo at this many bits. Every track changes files at the same places,
    /// so the parts line up. FLAC has no such limit.
    pub fn part_frames(self) -> u64 {
        match self {
            Self::Wav { bits } => 3_840_000_000 / (2 * (bits as u64 / 8).max(1)),
            Self::Flac { .. } => 1 << 40,
        }
    }
}

fn io(e: std::io::Error) -> String {
    gachi_lang::tr!("rec.cant_write_recording", e)
}

/// One file being written. Samples come interleaved, `channels` (1 or 2) to a frame.
pub(crate) enum Sink {
    Wav(Box<WavSink>),
    Flac(Box<FlacSink>),
}

impl Sink {
    pub fn create(
        path: &Path,
        format: RecFormat,
        channels: usize,
        sample_rate: u32,
    ) -> Result<Self, String> {
        let made = |e: String| gachi_lang::tr!("rec.cant_create_file", e);
        Ok(match format {
            RecFormat::Wav { bits } => Self::Wav(Box::new(
                WavSink::create(path, bits, channels, sample_rate).map_err(made)?,
            )),
            RecFormat::Flac { bits } => Self::Flac(Box::new(
                FlacSink::create(path, bits, channels, sample_rate).map_err(made)?,
            )),
        })
    }

    pub fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        match self {
            Self::Wav(s) => s.write(samples),
            Self::Flac(s) => s.write(samples),
        }
    }

    /// `frames` frames of silence: the file's zeros as they are, not each sample through
    /// the conversion (a track that joins an hour into a recording gets an hour of them,
    /// and the others' sound waits meanwhile: see `extras::write_loop`). The same file as
    /// `write` of zeros makes.
    pub fn silence(&mut self, frames: u64, channels: usize) -> Result<(), String> {
        let samples = frames * channels as u64;
        match self {
            Self::Wav(s) => s.silence(samples),
            Self::Flac(s) => s.silence(samples),
        }
    }

    /// Finishes the file (headers get their lengths, what is buffered goes out).
    pub fn finish(self) -> Result<(), String> {
        let done = |e: String| gachi_lang::tr!("rec.cant_finish_recording", e);
        match self {
            Self::Wav(s) => s.finish().map_err(done),
            Self::Flac(s) => s.finish().map_err(done),
        }
    }
}

/* ───────────────────────── WAV ───────────────────────── */

// Written here, not with a library: a WAV file is a short header and then the samples as
// they are. The header is the kind players take most widely (what Audacity, ffmpeg and
// libsndfile write): plain PCM for 16 and 24 bit integers, the float format with its
// "fact" chunk for 32 bit float. Neither says which speaker a channel is for, so a mono
// file plays on both. (hound, used before, wrote 24 bit and float as
// WAVE_FORMAT_EXTENSIBLE, where a mono file was "front left": some players gave it to the
// left speaker only, and some did not take its float.)

/// WAV format tags: integer PCM, and IEEE float.
const WAVE_PCM: u16 = 1;
const WAVE_FLOAT: u16 = 3;

pub(crate) struct WavSink {
    out: BufWriter<File>,
    /// the file is sparse (see [`make_sparse`]): long silence is left as a hole
    sparse: bool,
    bits: u8,
    channels: usize,
    sample_rate: u32,
    dither: Dither,
    /// bytes of samples written
    data: u64,
    /// the bytes of one write (kept, to not allocate each time)
    buf: Vec<u8>,
    /// samples since the header last got the length, and how many go between two updates
    since_header: usize,
    header_every: usize,
    /// the header has its final lengths
    done: bool,
}

/// Seconds of sound between two updates of a WAV file's length in its header: if the app
/// or the PC goes down mid-recording, the file reads up to there (else its header says
/// it is empty, and players open it as such).
const WAV_HEADER_EVERY_S: usize = 10;

/// A recording's file, made new: one there already is never written over (another PC
/// recording into the same shared folder at the same moment; see the app's
/// `new_recording_folder`, which keeps them apart before it comes to this).
fn new_file(path: &Path) -> Result<File, String> {
    File::options()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| e.to_string())
}

/// Silence at least this long (bytes) is a hole in a sparse file, not zeros written: the
/// file system's own unit (64 KB on NTFS), below which a hole saves nothing.
const HOLE_MIN: u64 = 1 << 16;

/// Makes `file` sparse where its file system can (NTFS, ReFS): silence skipped over is a
/// hole then, read as zeros and never written. A track that joins an hour into a WAV
/// recording gets an hour of silence before its sound: 0.7 GB of zeros, and four at once
/// 2.8 GB, which held up a slower drive long enough (seconds) for the sound that came
/// meanwhile to be lost, everyone's. `false`: it cannot (FAT, exFAT…), and zeros are
/// written as before.
#[cfg(windows)]
fn make_sparse(file: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let mut got = 0u32;
    // SAFETY: the handle is `file`'s own, open for writing; nothing goes in or out but the
    // count of bytes returned, which is ours
    unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut got,
            std::ptr::null_mut(),
        ) != 0
    }
}

#[cfg(not(windows))]
fn make_sparse(_: &File) -> bool {
    false
}

impl WavSink {
    fn create(path: &Path, bits: u8, channels: usize, sample_rate: u32) -> Result<Self, String> {
        let file = new_file(path)?;
        let sparse = make_sparse(&file);
        let mut out = BufWriter::new(file);
        out.write_all(&wav_header(bits, channels, sample_rate, 0, false))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            out,
            sparse,
            bits,
            channels,
            sample_rate,
            dither: Dither::new(),
            data: 0,
            buf: Vec::new(),
            since_header: 0,
            header_every: sample_rate as usize * channels * WAV_HEADER_EVERY_S,
            done: false,
        })
    }

    fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        self.buf.clear();
        match self.bits {
            32 => {
                for &s in samples {
                    // (what is not a number would stop the mix of whoever opens the file)
                    let v = if s.is_finite() { s } else { 0.0 };
                    self.buf.extend_from_slice(&v.to_le_bytes());
                }
            }
            24 => {
                for &s in samples {
                    self.buf
                        .extend_from_slice(&to_int(s, 24, 0.0).to_le_bytes()[..3]);
                }
            }
            _ => {
                for &s in samples {
                    let d = self.dither.of(s);
                    self.buf
                        .extend_from_slice(&(to_int(s, 16, d) as i16).to_le_bytes());
                }
            }
        }
        self.out.write_all(&self.buf).map_err(io)?;
        self.data += self.buf.len() as u64;
        self.since_header += samples.len();
        // (between whole frames only: a length in the middle of one is not a WAV file's)
        let frame = (self.channels * self.bits as usize / 8) as u64;
        if self.since_header >= self.header_every && self.data.is_multiple_of(frame) {
            self.since_header = 0;
            self.header_now(false).map_err(io)?;
        }
        Ok(())
    }

    /// `samples` samples of silence: zero bytes, whatever the depth (and no dither: there
    /// is none on silence). In a sparse file, a long one is a hole: skipped over, not
    /// written (the file reads the same).
    fn silence(&mut self, mut samples: u64) -> Result<(), String> {
        static ZEROS: [u8; 1 << 16] = [0; 1 << 16];
        let width = self.bits as u64 / 8;
        let frame = self.channels as u64 * width;
        if self.sparse && samples * width >= HOLE_MIN {
            self.out
                .seek(SeekFrom::Current((samples * width) as i64))
                .map_err(io)?;
            // the file as long as that at once (a hole still: nothing written), so that one
            // cut off here (the app going down) is as long as its header says
            let at = self.out.stream_position().map_err(io)?;
            self.out.get_ref().set_len(at).map_err(io)?;
            self.data += samples * width;
            self.since_header += samples as usize;
            if self.since_header >= self.header_every && self.data.is_multiple_of(frame) {
                self.since_header = 0;
                self.header_now(false).map_err(io)?;
            }
            return Ok(());
        }
        while samples > 0 {
            let n = samples.min(ZEROS.len() as u64 / width);
            self.out
                .write_all(&ZEROS[..(n * width) as usize])
                .map_err(io)?;
            self.data += n * width;
            self.since_header += n as usize;
            samples -= n;
            if self.since_header >= self.header_every && self.data.is_multiple_of(frame) {
                self.since_header = 0;
                self.header_now(false).map_err(io)?;
            }
        }
        Ok(())
    }

    /// The header again, with the length so far; `last`: the file ends here. (Back to
    /// where the samples go on after: not the file's end, which is before a hole not yet
    /// followed by anything.)
    fn header_now(&mut self, last: bool) -> std::io::Result<()> {
        let head = wav_header(self.bits, self.channels, self.sample_rate, self.data, last);
        let at = self.out.stream_position()?;
        self.out.seek(SeekFrom::Start(0))?;
        self.out.write_all(&head)?;
        self.out.seek(SeekFrom::Start(at))?;
        self.out.flush()
    }

    /// The file's end: a byte to make the samples an even length (each part of a WAV
    /// file is), and the header with the lengths. A file that ends in a hole gets its
    /// length (nothing written for it: the hole stays one).
    fn close(&mut self) -> std::io::Result<()> {
        self.done = true;
        if self.data % 2 == 1 {
            self.out.write_all(&[0])?;
        }
        self.header_now(true)?;
        let end = self.out.stream_position()?;
        let file = self.out.get_ref();
        if file.metadata()?.len() < end {
            file.set_len(end)?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<(), String> {
        self.close().map_err(|e| e.to_string())
    }
}

impl Drop for WavSink {
    /// Unfinished (the recording stopped on an error): the file still gets its lengths,
    /// as far as the disk takes them.
    fn drop(&mut self) {
        if !self.done {
            let _ = self.close();
        }
    }
}

/// A WAV file's header: `bits` 16 or 24 (integers) or 32 (float), for `data` bytes of
/// samples (`last`: followed by the byte that makes an odd length even).
fn wav_header(bits: u8, channels: usize, sample_rate: u32, data: u64, last: bool) -> Vec<u8> {
    let float = bits == 32;
    let frame = channels as u32 * bits as u32 / 8;
    // (a file stays below 4 GB, see `RecFormat::part_frames`: this only keeps the
    // lengths from wrapping round if one did not)
    let data = data.min(u32::MAX as u64 - 64) as u32;
    let fmt: u32 = if float { 18 } else { 16 };
    let fact: u32 = if float { 12 } else { 0 };
    let pad = (last && data % 2 == 1) as u32;
    let mut h = Vec::with_capacity(58);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(4 + 8 + fmt + fact + 8 + data + pad).to_le_bytes());
    h.extend_from_slice(b"WAVE");
    h.extend_from_slice(b"fmt ");
    h.extend_from_slice(&fmt.to_le_bytes());
    h.extend_from_slice(&(if float { WAVE_FLOAT } else { WAVE_PCM }).to_le_bytes());
    h.extend_from_slice(&(channels as u16).to_le_bytes());
    h.extend_from_slice(&sample_rate.to_le_bytes());
    h.extend_from_slice(&(sample_rate * frame).to_le_bytes());
    h.extend_from_slice(&(frame as u16).to_le_bytes());
    h.extend_from_slice(&(bits as u16).to_le_bytes());
    if float {
        // (no more to the format), then the length in frames: the float format wants it
        h.extend_from_slice(&0u16.to_le_bytes());
        h.extend_from_slice(b"fact");
        h.extend_from_slice(&4u32.to_le_bytes());
        h.extend_from_slice(&(data / frame).to_le_bytes());
    }
    h.extend_from_slice(b"data");
    h.extend_from_slice(&data.to_le_bytes());
    h
}

/// A sample as an integer of `bits` bits (`dither`: in steps, added before rounding).
#[inline]
fn to_int(s: f32, bits: u32, dither: f32) -> i32 {
    let max = ((1i64 << (bits - 1)) - 1) as f32;
    let v = if s.is_finite() { s } else { 0.0 };
    (v * max + dither).round().clamp(-max, max) as i32
}

/// Triangular dither of one step for 16 bit: what is below a step becomes a faint even
/// hiss instead of distortion that follows the sound. (24 bit needs none: its steps are
/// below any converter's noise.)
struct Dither(u32);

impl Dither {
    /// Each file its own: tracks with the same hiss would add it up in step when mixed
    /// (16 tracks: 24 dB more of it instead of 12).
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        Dither(n.wrapping_mul(0x9E37_79B9) ^ t)
    }

    /// The dither for the sample `s`: none for digital silence (the stretches a recording
    /// fills in stay exactly silent).
    #[inline]
    fn of(&mut self, s: f32) -> f32 {
        if s == 0.0 {
            0.0
        } else {
            self.next()
        }
    }

    #[inline]
    fn next(&mut self) -> f32 {
        let mut r = || {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as f32 / (1u32 << 24) as f32
        };
        r() - r()
    }
}

/* ───────────────────────── FLAC ───────────────────────── */

// libFLAC (Xiph's reference encoder, through libflac-sys) codes the sound and writes the
// description at the start of the file; around it this keeps what libFLAC leaves to its
// user: the seek table, and the length told while the recording is still going.
use libflac_sys as flac;
use std::ffi::{c_void, CStr};
use std::ptr::NonNull;

/// Frames to a FLAC block (the format's usual size).
const FLAC_BLOCK: usize = 4096;
/// Places in a FLAC file's seek table: where a block starts, for players to jump by (they
/// search for the place otherwise, which some do slowly or badly). The table sits before
/// the sound, so its room is taken when the file is begun and filled in as it grows:
/// evenly over the whole length, every block of a short file, one in some dozens of a long.
const SEEK_POINTS: usize = 1024;
/// The seek table's block in the file: its 4-byte heading, then 18 bytes a place.
const SEEK_TABLE_BYTES: usize = 4 + SEEK_POINTS * 18;
/// libFLAC's effort, 0 to 8: its default (the `flac` program's too). Far faster than the
/// sound comes in, a few tracks at once included.
const FLAC_LEVEL: u32 = 5;
/// Where the description's word with the length is: after "fLaC", the description's own
/// 4-byte heading and its first 10 bytes (block and frame sizes). It holds the sample rate
/// (20 bits), the channels less one (3), the bits less one (5) and the length in frames (36).
const LENGTH_AT: u64 = 4 + 4 + 10;

/// What libFLAC writes goes here (its callbacks), and what is learnt of the file on the way.
struct FlacOut {
    out: BufWriter<File>,
    /// where the next byte goes
    pos: u64,
    /// the last piece of the header libFLAC wrote: (where, bytes). The seek table's room is
    /// the last one, so this is where the table goes once the sound starts.
    last_head: (u64, usize),
    /// bytes before the first block (the header), known once libFLAC has written it
    audio_at: Option<u64>,
    /// where each block starts, in bytes from the first one (for the seek table)
    starts: Vec<u64>,
    /// frames in the blocks written, and in the last of them
    frames: u64,
    last_frames: usize,
    /// the first error writing (a full disk): what is said when libFLAC gives up
    err: Option<std::io::Error>,
    /// dropped unfinished: nothing more goes to the file
    closed: bool,
}

impl FlacOut {
    fn write(&mut self, bytes: &[u8], frames: u32) -> std::io::Result<()> {
        self.out.write_all(bytes)?;
        match self.audio_at {
            // (a block of sound: libFLAC hands over each in one piece)
            Some(at) if frames > 0 => {
                self.starts.push(self.pos - at);
                self.frames += frames as u64;
                self.last_frames = frames as usize;
            }
            None => self.last_head = (self.pos, bytes.len()),
            _ => {}
        }
        self.pos += bytes.len() as u64;
        Ok(())
    }
}

unsafe extern "C" fn flac_write(
    _: *const flac::FLAC__StreamEncoder,
    buffer: *const flac::FLAC__byte,
    bytes: usize,
    samples: u32,
    _: u32,
    client: *mut c_void,
) -> flac::FLAC__StreamEncoderWriteStatus {
    // SAFETY: `client` is the sink's `FlacOut`, alive and not otherwise borrowed while
    // libFLAC runs (see `FlacSink`); `buffer` holds `bytes` bytes
    let o = unsafe { &mut *(client as *mut FlacOut) };
    if o.closed {
        return flac::FLAC__STREAM_ENCODER_WRITE_STATUS_OK;
    }
    let bytes = unsafe { std::slice::from_raw_parts(buffer, bytes) };
    match o.write(bytes, samples) {
        Ok(()) => flac::FLAC__STREAM_ENCODER_WRITE_STATUS_OK,
        Err(e) => {
            o.err.get_or_insert(e);
            flac::FLAC__STREAM_ENCODER_WRITE_STATUS_FATAL_ERROR
        }
    }
}

unsafe extern "C" fn flac_seek(
    _: *const flac::FLAC__StreamEncoder,
    to: u64,
    client: *mut c_void,
) -> flac::FLAC__StreamEncoderSeekStatus {
    // SAFETY: as in `flac_write`
    let o = unsafe { &mut *(client as *mut FlacOut) };
    if o.closed {
        return flac::FLAC__STREAM_ENCODER_SEEK_STATUS_OK;
    }
    match o.out.seek(SeekFrom::Start(to)) {
        Ok(_) => {
            o.pos = to;
            flac::FLAC__STREAM_ENCODER_SEEK_STATUS_OK
        }
        Err(e) => {
            o.err.get_or_insert(e);
            flac::FLAC__STREAM_ENCODER_SEEK_STATUS_ERROR
        }
    }
}

unsafe extern "C" fn flac_tell(
    _: *const flac::FLAC__StreamEncoder,
    at: *mut u64,
    client: *mut c_void,
) -> flac::FLAC__StreamEncoderTellStatus {
    // SAFETY: as in `flac_write`; `at` is libFLAC's to fill
    unsafe { *at = (*(client as *const FlacOut)).pos };
    flac::FLAC__STREAM_ENCODER_TELL_STATUS_OK
}

pub(crate) struct FlacSink {
    enc: *mut flac::FLAC__StreamEncoder,
    /// the room for the seek table: a padding block libFLAC writes into the header and
    /// then leaves alone (it must outlive the encoder's use of it)
    room: *mut flac::FLAC__StreamMetadata,
    /// where the room is in the file
    room_at: u64,
    /// on the heap, where libFLAC's callbacks find it whatever moves the sink. Reached
    /// through this pointer alone (by the callbacks while libFLAC runs, by `o` between its
    /// calls), never through a reference held across one; freed in `Drop`.
    out: NonNull<FlacOut>,
    sample_rate: u32,
    channels: usize,
    bits: u32,
    dither: Dither,
    /// samples as integers, the whole frames of each write
    ints: Vec<i32>,
    /// samples of a frame not yet whole (a write that ended mid-frame)
    carry: Vec<i32>,
    /// blocks written when the header last got the length, and how many go between two updates
    header_blocks: usize,
    header_every: usize,
    finished: bool,
}

// SAFETY: the encoder and the blocks are this sink's alone, used by one thread at a time
// (libFLAC keeps no thread of its own here: one thread is its default)
unsafe impl Send for FlacSink {}

impl FlacSink {
    fn create(path: &Path, bits: u8, channels: usize, sample_rate: u32) -> Result<Self, String> {
        let file = BufWriter::new(new_file(path)?);
        // SAFETY: plain calls into libFLAC; a null back means it had no memory
        let enc = unsafe { flac::FLAC__stream_encoder_new() };
        if enc.is_null() {
            return Err("libFLAC: no memory".into());
        }
        let room = unsafe { flac::FLAC__metadata_object_new(flac::FLAC__METADATA_TYPE_PADDING) };
        let out = NonNull::from(Box::leak(Box::new(FlacOut {
            out: file,
            pos: 0,
            last_head: (0, 0),
            audio_at: None,
            starts: Vec::new(),
            frames: 0,
            last_frames: FLAC_BLOCK,
            err: None,
            closed: false,
        })));
        let mut sink = Self {
            enc,
            room,
            room_at: 0,
            out,
            sample_rate,
            channels,
            bits: bits as u32,
            dither: Dither::new(),
            ints: Vec::with_capacity(FLAC_BLOCK * channels),
            carry: Vec::with_capacity(channels),
            header_blocks: 0,
            header_every: (sample_rate as usize * WAV_HEADER_EVERY_S)
                .div_ceil(FLAC_BLOCK)
                .max(1),
            finished: false,
        };
        // (from here on the sink's `Drop` gives the encoder, the block and `out` back)
        if room.is_null() {
            return Err("libFLAC: no memory".into());
        }
        // SAFETY: `enc` and `room` are live; libFLAC keeps a copy of the list of blocks and
        // the block itself until it is deleted (see `Drop`); the callbacks get `out`, which
        // stays where it is on the heap for as long as the encoder runs
        unsafe {
            (*room).length = (SEEK_POINTS * 18) as u32;
            let mut blocks = [room];
            let set = flac::FLAC__stream_encoder_set_channels(enc, channels as u32) != 0
                && flac::FLAC__stream_encoder_set_bits_per_sample(enc, bits as u32) != 0
                && flac::FLAC__stream_encoder_set_sample_rate(enc, sample_rate) != 0
                && flac::FLAC__stream_encoder_set_compression_level(enc, FLAC_LEVEL) != 0
                && flac::FLAC__stream_encoder_set_blocksize(enc, FLAC_BLOCK as u32) != 0
                && flac::FLAC__stream_encoder_set_metadata(enc, blocks.as_mut_ptr(), 1) != 0;
            if !set {
                return Err(sink.failed());
            }
            let client = sink.out.as_ptr() as *mut c_void;
            let status = flac::FLAC__stream_encoder_init_stream(
                enc,
                Some(flac_write),
                Some(flac_seek),
                Some(flac_tell),
                None,
                client,
            );
            if status != flac::FLAC__STREAM_ENCODER_INIT_STATUS_OK {
                let why = CStr::from_ptr(
                    (&raw const flac::FLAC__StreamEncoderInitStatusString)
                        .cast::<*const std::ffi::c_char>()
                        .add(status as usize)
                        .read(),
                );
                return Err(format!("libFLAC: {}", why.to_string_lossy()));
            }
        }
        // the header is out: the room for the seek table is the last piece of it
        let (at, len) = sink.o().last_head;
        if len != SEEK_TABLE_BYTES {
            return Err("unexpected FLAC header".into());
        }
        sink.room_at = at;
        let o = sink.o();
        o.audio_at = Some(o.pos);
        // a table with no places used yet, so the file is whole from the start
        sink.table_now().map_err(|e| e.to_string())?;
        Ok(sink)
    }

    fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        self.ints.clear();
        self.ints.append(&mut self.carry);
        for &s in samples {
            let d = if self.bits == 16 {
                self.dither.of(s)
            } else {
                0.0
            };
            self.ints.push(to_int(s, self.bits, d));
        }
        self.encode()
    }

    /// `samples` samples of silence: zeros straight to libFLAC (no dither: there is none on
    /// silence).
    fn silence(&mut self, mut samples: u64) -> Result<(), String> {
        const CHUNK: u64 = 1 << 16;
        while samples > 0 {
            let n = samples.min(CHUNK) as usize;
            self.ints.clear();
            self.ints.append(&mut self.carry);
            self.ints.resize(self.ints.len() + n, 0);
            self.encode()?;
            samples -= n as u64;
        }
        Ok(())
    }

    /// Hands the whole frames of `ints` to libFLAC; the rest waits in `carry`.
    fn encode(&mut self) -> Result<(), String> {
        let whole = self.ints.len() / self.channels * self.channels;
        self.carry.extend(self.ints.drain(whole..));
        let frames = (whole / self.channels) as u32;
        // SAFETY: `ints` holds `frames` whole frames of `channels` samples, each within
        // `bits` (see `to_int`)
        if frames > 0
            && unsafe {
                flac::FLAC__stream_encoder_process_interleaved(self.enc, self.ints.as_ptr(), frames)
            } == 0
        {
            // (the disk refused what libFLAC gave: said as any other write that fails)
            if let Some(e) = self.o().err.take() {
                return Err(io(e));
            }
            let e = self.failed();
            return Err(gachi_lang::tr!("rec.cant_convert_flac", e));
        }
        let blocks = self.o().starts.len();
        if blocks - self.header_blocks >= self.header_every {
            self.header_blocks = blocks;
            self.header_now().map_err(io)?;
        }
        Ok(())
    }

    /// What libFLAC's callbacks write to, between libFLAC's calls.
    fn o(&mut self) -> &mut FlacOut {
        // SAFETY: `out` lives until `Drop`, and no callback runs while this is held (libFLAC
        // calls them only inside its own calls, none of which is made with this borrowed)
        unsafe { self.out.as_mut() }
    }

    /// The header again with the length so far, as a WAV file gets it (see
    /// `WAV_HEADER_EVERY_S`): if the app or the PC goes down mid-recording, the file says how
    /// long it is up to here. (The checksum comes only with the end: until then the header
    /// says "none", which players take.)
    fn header_now(&mut self) -> std::io::Result<()> {
        let info = (self.sample_rate as u64) << 44
            | (self.channels as u64 - 1) << 41
            | (self.bits as u64 - 1) << 36;
        let o = self.o();
        o.out.seek(SeekFrom::Start(LENGTH_AT))?;
        o.out.write_all(&(info | o.frames).to_be_bytes())?;
        o.out.seek(SeekFrom::Start(o.pos))?;
        self.table_now()?;
        self.o().out.flush()
    }

    /// The seek table as the blocks written so far give it, into its room.
    fn table_now(&mut self) -> std::io::Result<()> {
        let room_at = self.room_at;
        let o = self.o();
        let table = seek_table(&o.starts, o.last_frames);
        o.out.seek(SeekFrom::Start(room_at))?;
        o.out.write_all(&table)?;
        o.out.seek(SeekFrom::Start(o.pos))?;
        Ok(())
    }

    /// What went wrong, as libFLAC or the file says it.
    fn failed(&mut self) -> String {
        if let Some(e) = self.o().err.take() {
            return e.to_string();
        }
        // SAFETY: the state is an index into libFLAC's own list of their names
        unsafe {
            let state = flac::FLAC__stream_encoder_get_state(self.enc);
            let name = CStr::from_ptr(
                (&raw const flac::FLAC__StreamEncoderStateString)
                    .cast::<*const std::ffi::c_char>()
                    .add(state as usize)
                    .read(),
            );
            format!("libFLAC: {}", name.to_string_lossy())
        }
    }

    fn finish(mut self) -> Result<(), String> {
        // libFLAC codes what it holds (the last block is as long as what is left) and writes
        // the description again: the length, the checksum, the largest block
        // SAFETY: the encoder is live and initialized
        let done = unsafe { flac::FLAC__stream_encoder_finish(self.enc) } != 0;
        self.finished = true;
        if !done {
            return Err(self.failed());
        }
        // and the whole seek table
        self.table_now().map_err(|e| e.to_string())?;
        self.o().out.flush().map_err(|e| e.to_string())
    }
}

impl Drop for FlacSink {
    fn drop(&mut self) {
        // Unfinished (the recording stopped on an error, or a test playing the app going
        // down): the file stays as it is. libFLAC's delete would finish the stream itself;
        // its callbacks now write nothing.
        let finished = self.finished;
        self.o().closed = !finished;
        // SAFETY: all three are this sink's and are not used after this; the encoder goes
        // first (its delete may still call back), `out` last (what it holds goes to the file)
        unsafe {
            flac::FLAC__stream_encoder_delete(self.enc);
            if !self.room.is_null() {
                flac::FLAC__metadata_object_delete(self.room);
            }
            drop(Box::from_raw(self.out.as_ptr()));
        }
    }
}

/// The seek table's block (see `SEEK_POINTS`), the last of the header: the places for the
/// blocks that start at `starts` (bytes from the first block); the last of them holds
/// `last_frames` frames. Always the same length, whatever is in it.
fn seek_table(starts: &[u64], last_frames: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(SEEK_TABLE_BYTES);
    // a block of kind 3, the last one; 18 bytes a place
    out.push(0x80 | 3);
    out.extend_from_slice(&((SEEK_POINTS * 18) as u32).to_be_bytes()[1..]);
    let step = starts.len().div_ceil(SEEK_POINTS).max(1);
    let mut places = 0;
    for i in (0..starts.len()).step_by(step).take(SEEK_POINTS) {
        let frames = if i + 1 == starts.len() {
            last_frames
        } else {
            FLAC_BLOCK
        };
        out.extend_from_slice(&((i * FLAC_BLOCK) as u64).to_be_bytes());
        out.extend_from_slice(&starts[i].to_be_bytes());
        out.extend_from_slice(&(frames as u16).to_be_bytes());
        places += 1;
    }
    // (the places not used yet: marked as such, after the used ones)
    for _ in places..SEEK_POINTS {
        out.extend_from_slice(&u64::MAX.to_be_bytes());
        out.extend_from_slice(&[0; 10]);
    }
    out
}

#[cfg(test)]
mod tests;
