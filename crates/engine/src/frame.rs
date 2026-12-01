use gachi_proto::audio::{MAX_CHANNELS, MAX_FRAMES};

pub const MAX_FRAME_SAMPLES: usize = MAX_FRAMES * MAX_CHANNELS;

/// One network packet worth of audio, fixed-size so it can move through
/// lock-free rings without allocating.
#[derive(Clone, Copy)]
pub struct Frame {
    pub seq: u32,
    pub channels: u8,
    pub frames: u16,
    /// when the packet arrived ([`now_us`]; 0: not told). The jitter buffer measures the
    /// delay by it as well as by the packets waiting (`JitterBuffer::push_at`).
    pub at_us: u64,
    pub data: [f32; MAX_FRAME_SAMPLES],
}

impl Frame {
    pub const EMPTY: Frame = Frame {
        seq: 0,
        channels: 2,
        frames: 0,
        at_us: 0,
        data: [0.0; MAX_FRAME_SAMPLES],
    };

    pub fn samples(&self) -> &[f32] {
        &self.data[..self.frames as usize * self.channels as usize]
    }
}

/// Microseconds on a clock that only goes forward, the same for every thread of the
/// program, and never 0 (0 means "not told"): what packets' arrivals and the reads of the
/// jitter buffer are timed on. No lock, no allocation: for the audio thread too.
pub fn now_us() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_micros() as u64
        + 1
}

impl Default for Frame {
    fn default() -> Self {
        Self::EMPTY
    }
}
