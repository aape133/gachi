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

    /// `frames` frames of silence.
    pub fn silence(&mut self, frames: u64, channels: usize) -> Result<(), String> {
        const ZEROS: [f32; 4096] = [0.0; 4096];
        let mut left = frames * channels as u64;
        while left > 0 {
            let n = left.min(ZEROS.len() as u64) as usize;
            self.write(&ZEROS[..n])?;
            left -= n as u64;
        }
        Ok(())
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

pub(crate) struct WavSink {
    w: hound::WavWriter<BufWriter<File>>,
    bits: u8,
    dither: Dither,
    channels: u32,
    /// samples since the header last got the length, and how many go between two updates
    since_header: usize,
    header_every: usize,
}

/// Seconds of sound between two updates of a WAV file's length in its header: if the app
/// or the PC goes down mid-recording, the file reads up to there (else its header says
/// it is empty, and players open it as such).
const WAV_HEADER_EVERY_S: usize = 10;

impl WavSink {
    fn create(path: &Path, bits: u8, channels: usize, sample_rate: u32) -> Result<Self, String> {
        let spec = hound::WavSpec {
            channels: channels as u16,
            sample_rate,
            bits_per_sample: bits as u16,
            sample_format: if bits == 32 {
                hound::SampleFormat::Float
            } else {
                hound::SampleFormat::Int
            },
        };
        Ok(Self {
            w: hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?,
            bits,
            dither: Dither::new(),
            channels: channels as u32,
            since_header: 0,
            header_every: sample_rate as usize * channels * WAV_HEADER_EVERY_S,
        })
    }

    fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        let cannot = |e: hound::Error| gachi_lang::tr!("rec.cant_write_recording", e);
        match self.bits {
            32 => samples
                .iter()
                .try_for_each(|&s| self.w.write_sample(s))
                .map_err(cannot)?,
            24 => samples
                .iter()
                .try_for_each(|&s| self.w.write_sample(to_int(s, 24, 0.0)))
                .map_err(cannot)?,
            _ => {
                for &s in samples {
                    let d = self.dither.of(s);
                    self.w
                        .write_sample(to_int(s, 16, d) as i16)
                        .map_err(cannot)?;
                }
            }
        }
        self.since_header += samples.len();
        // (between whole frames only: a header in the middle of one would be refused)
        if self.since_header >= self.header_every && self.w.len().is_multiple_of(self.channels) {
            self.since_header = 0;
            self.w.flush().map_err(cannot)?;
        }
        Ok(())
    }

    fn finish(self) -> Result<(), String> {
        self.w.finalize().map_err(|e| e.to_string())
    }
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

use flacenc::bitsink::ByteSink;
use flacenc::component::{BitRepr, Stream};
use flacenc::error::{Verified, Verify};
use flacenc::source::{Context, Fill, FrameBuf};

/// Frames to a FLAC block (the format's usual size).
const FLAC_BLOCK: usize = 4096;
/// Places in a FLAC file's seek table: where a block starts, for players to jump by (they
/// search for the place otherwise, which some do slowly or badly). The table sits before
/// the sound, so its room is taken when the file is begun and filled in as it grows:
/// evenly over the whole length, every block of a short file, one in some dozens of a long.
const SEEK_POINTS: usize = 1024;

pub(crate) struct FlacSink {
    out: BufWriter<File>,
    cfg: Verified<flacenc::config::Encoder>,
    sample_rate: usize,
    /// one channel's samples of a block (see `as_they_are`)
    apart: Vec<i32>,
    /// the header as it stands (written first as a placeholder, again at the end)
    stream: Stream,
    buf: FrameBuf,
    ctx: Context,
    /// samples waiting for a full block
    pending: Vec<i32>,
    channels: usize,
    bits: u32,
    frame_no: usize,
    dither: Dither,
    /// blocks since the header last got the length, and how many go between two updates
    since_header: usize,
    header_every: usize,
    /// where each block starts, in bytes from the first one (for the seek table)
    starts: Vec<u64>,
    /// bytes of blocks written, and the frames in the last one
    written: u64,
    last_frames: usize,
}

impl FlacSink {
    fn create(path: &Path, bits: u8, channels: usize, sample_rate: u32) -> Result<Self, String> {
        let bits = bits as usize;
        let mut stream =
            Stream::new(sample_rate as usize, channels, bits).map_err(|e| e.to_string())?;
        stream
            .stream_info_mut()
            .set_block_sizes(FLAC_BLOCK, FLAC_BLOCK)
            .map_err(|e| e.to_string())?;
        let cfg = encoder_config()
            .into_verified()
            .map_err(|(_, e)| e.to_string())?;
        let mut out = BufWriter::new(File::create(path).map_err(|e| e.to_string())?);
        out.write_all(&header_bytes(&stream, &[], 0)?)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            out,
            cfg,
            sample_rate: sample_rate as usize,
            apart: Vec::with_capacity(FLAC_BLOCK),
            stream,
            buf: FrameBuf::with_size(channels, FLAC_BLOCK).map_err(|e| e.to_string())?,
            ctx: Context::new(bits, channels),
            pending: Vec::with_capacity(FLAC_BLOCK * channels * 2),
            channels,
            bits: bits as u32,
            frame_no: 0,
            dither: Dither::new(),
            since_header: 0,
            header_every: (sample_rate as usize * WAV_HEADER_EVERY_S)
                .div_ceil(FLAC_BLOCK)
                .max(1),
            starts: Vec::new(),
            written: 0,
            last_frames: FLAC_BLOCK,
        })
    }

    fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        for &s in samples {
            let d = if self.bits == 16 {
                self.dither.of(s)
            } else {
                0.0
            };
            self.pending.push(to_int(s, self.bits, d));
        }
        let block = FLAC_BLOCK * self.channels;
        let mut at = 0;
        while self.pending.len() - at >= block {
            self.encode(at, block)?;
            at += block;
            self.since_header += 1;
        }
        self.pending.drain(..at);
        if self.since_header >= self.header_every {
            self.since_header = 0;
            self.header_now()?;
        }
        Ok(())
    }

    /// The header again with the length so far, as a WAV file gets it (see
    /// `WAV_HEADER_EVERY_S`): if the app or the PC goes down mid-recording, the file says how
    /// long it is up to here. (The checksum comes only with the end: until then the header
    /// says "none", which players take.)
    fn header_now(&mut self) -> Result<(), String> {
        let info = self.stream.stream_info_mut();
        info.set_block_sizes(FLAC_BLOCK, FLAC_BLOCK)
            .map_err(|e| e.to_string())?;
        info.set_total_samples(self.ctx.total_samples());
        let header = header_bytes(&self.stream, &self.starts, self.last_frames)?;
        let end = self.out.stream_position().map_err(io)?;
        self.out.seek(SeekFrom::Start(0)).map_err(io)?;
        self.out.write_all(&header).map_err(io)?;
        self.out.seek(SeekFrom::Start(end)).map_err(io)?;
        self.out.flush().map_err(io)
    }

    /// Encodes `pending[at..at + len]` as one block and writes it.
    fn encode(&mut self, at: usize, len: usize) -> Result<(), String> {
        let bad = |e: &dyn std::fmt::Display| gachi_lang::tr!("rec.cant_convert_flac", e);
        (&mut self.buf, &mut self.ctx)
            .fill_interleaved(&self.pending[at..at + len])
            .map_err(|e| bad(&e))?;
        let mut frame = flacenc::encode_fixed_size_frame(
            &self.cfg,
            &self.buf,
            self.frame_no,
            self.stream.stream_info(),
        )
        .map_err(|e| bad(&e))?;
        let mut bytes = ByteSink::new();
        frame.write(&mut bytes).map_err(|e| bad(&e))?;
        // A block must not come out bigger than its samples stored as they are: the encoder
        // lets some through (see `encoder_config`), and some players stall or hang jumping
        // in a file with such blocks. Then the samples as they are.
        if bytes.as_slice().len() > len * self.bits as usize / 8 {
            frame = self.as_they_are(at, len).map_err(|e| bad(&e))?;
            bytes = ByteSink::new();
            frame.write(&mut bytes).map_err(|e| bad(&e))?;
        }
        self.frame_no += 1;
        self.stream.stream_info_mut().update_frame_info(&frame);
        self.starts.push(self.written);
        self.written += bytes.as_slice().len() as u64;
        self.last_frames = len / self.channels;
        self.out.write_all(bytes.as_slice()).map_err(io)
    }

    /// `pending[at..at + len]` as a block that stores every sample as it is (no prediction,
    /// nothing to go wrong): each channel by itself.
    fn as_they_are(
        &mut self,
        at: usize,
        len: usize,
    ) -> Result<flacenc::component::Frame, flacenc::error::VerifyError> {
        use flacenc::component::{
            ChannelAssignment, Frame, FrameHeader, FrameOffset, SubFrame, Verbatim,
        };
        let frames = len / self.channels;
        let header = FrameHeader::new(
            frames,
            ChannelAssignment::Independent(self.channels as u8),
            self.bits as usize,
            self.sample_rate,
            FrameOffset::Frame(self.frame_no as u32),
        )?;
        let mut subframes: Vec<SubFrame> = Vec::with_capacity(self.channels);
        for ch in 0..self.channels {
            self.apart.clear();
            self.apart.extend(
                self.pending[at..at + len]
                    .iter()
                    .skip(ch)
                    .step_by(self.channels),
            );
            subframes.push(Verbatim::new(&self.apart, self.bits as usize)?.into());
        }
        Frame::new(header, subframes.into_iter())
    }

    fn finish(mut self) -> Result<(), String> {
        // the last block is as long as what is left
        if !self.pending.is_empty() {
            let left = self.pending.len();
            self.buf = FrameBuf::with_size(self.channels, left / self.channels)
                .map_err(|e| e.to_string())?;
            self.encode(0, left)?;
        }
        let info = self.stream.stream_info_mut();
        // Every block is `FLAC_BLOCK` frames but the last, which does not count: the two
        // block sizes in the header must stay the same. Counting each frame had put the last
        // one's size in as the smallest, and a header whose two sizes differ says "blocks of
        // any size", in which a frame's number is read as a count of samples, not of blocks:
        // players that jump by those numbers landed in the wrong place (no sound after a
        // while in a DAW, no jumping in some players; playing from the start was fine)
        info.set_block_sizes(FLAC_BLOCK, FLAC_BLOCK)
            .map_err(|e| e.to_string())?;
        info.set_md5_digest(&self.ctx.md5_digest());
        info.set_total_samples(self.ctx.total_samples());
        // the header again, now with the length, the checksum and the whole seek table
        let header = header_bytes(&self.stream, &self.starts, self.last_frames)?;
        self.out
            .seek(SeekFrom::Start(0))
            .map_err(|e| e.to_string())?;
        self.out.write_all(&header).map_err(|e| e.to_string())?;
        self.out.flush().map_err(|e| e.to_string())
    }
}

/// The encoder's settings: as it comes, but each channel's coding is picked by the bits it
/// really takes, not by an estimate.
///
/// The estimate (the encoder's default for its simple predictors) does not know that the
/// encoder writes residuals with a parameter of 14 at most. Loud, noisy 24 bit sound needs
/// more: such blocks were estimated small, picked over storing the samples as they are, and
/// came out at over twice that size (a 4-minute test: 134 MB as FLAC, 69 MB as WAV; blocks
/// of 53 kB where the samples themselves are 24 kB). Some players stalled or hung when
/// jumping in such a file. Counted for real, far fewer blocks are; the ones that still are
/// (a difference between the channels takes a bit more per sample than a channel) are
/// caught where they are written (`FlacSink::encode`).
fn encoder_config() -> flacenc::config::Encoder {
    let mut cfg = flacenc::config::Encoder::default();
    cfg.subframe_coding.fixed.order_sel = flacenc::config::OrderSel::BitCount;
    cfg
}

/// What comes before the sound: "fLaC", the stream's description, and the seek table (see
/// `SEEK_POINTS`) for the blocks that start at `starts` (bytes from the first block); the
/// last of them holds `last_frames` frames. Always the same length, whatever is in it.
fn header_bytes(stream: &Stream, starts: &[u64], last_frames: usize) -> Result<Vec<u8>, String> {
    let mut bytes = ByteSink::new();
    stream.write(&mut bytes).map_err(|e| e.to_string())?;
    let mut out = bytes.as_slice().to_vec();
    // (the description is no longer the last thing before the sound: its mark says so)
    if out.len() != 42 {
        return Err("unexpected FLAC header".into());
    }
    out[4] &= 0x7f;
    // the table: a block of kind 3, the last one; 18 bytes a place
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
    Ok(out)
}

#[cfg(test)]
mod tests;
