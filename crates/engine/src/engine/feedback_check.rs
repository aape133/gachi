//! The thread that listens for your own sound coming back through the others (a
//! microphone hearing the speakers).

use super::*;

/// The feedback check: two taps the audio threads fill (what we send, the others' mix we
/// play), read by a thread of its own. Gives the thread and the taps' writing ends.
pub(super) fn start_feedback_check(
    feedback: &Arc<AtomicBool>,
    stop: &Arc<AtomicBool>,
) -> (
    Option<thread::JoinHandle<()>>,
    rtrb::Producer<f32>,
    rtrb::Producer<f32>,
) {
    let (fb_sent, fb_sent_rx) = rtrb::RingBuffer::new(FB_RING);
    let (fb_played, fb_played_rx) = rtrb::RingBuffer::new(FB_RING);
    let (feedback, stop) = (feedback.clone(), stop.clone());
    let thread = thread::Builder::new()
        .name("gachi-feedback".into())
        .spawn(move || feedback_check(fb_sent_rx, fb_played_rx, &feedback, &stop))
        .ok();
    (thread, fb_sent, fb_played)
}

/// Each 12 kHz tap's ring: 2 s, enough between two checks.
pub(super) const FB_RING: usize = 24_000;

/// Once a second: does what we send contain the others' mix we played? Off the audio
/// threads (a check costs a few ms of one core).
pub(super) fn feedback_check(
    mut sent_rx: rtrb::Consumer<f32>,
    mut played_rx: rtrb::Consumer<f32>,
    flag: &AtomicBool,
    stop: &AtomicBool,
) {
    use crate::feedback::{best_match, Verdict, HISTORY};
    let mut sent: std::collections::VecDeque<f32> =
        std::collections::VecDeque::with_capacity(HISTORY * 2);
    let mut played = sent.clone();
    let mut verdict = Verdict::default();
    let mut ticks = 0u32;
    while !stop.load(Relaxed) {
        thread::sleep(Duration::from_millis(100));
        // drain both at the same moment, so their ends line up (within a callback)
        while let Ok(v) = sent_rx.pop() {
            sent.push_back(v);
        }
        while let Ok(v) = played_rx.pop() {
            played.push_back(v);
        }
        for q in [&mut sent, &mut played] {
            while q.len() > HISTORY {
                q.pop_front();
            }
        }
        ticks += 1;
        if !ticks.is_multiple_of(10) || sent.len() < HISTORY || played.len() < HISTORY {
            continue;
        }
        let m = best_match(sent.make_contiguous(), played.make_contiguous());
        let was = flag.load(Relaxed);
        let now = verdict.update(m);
        if now != was {
            tracing::warn!(
                on = now,
                ?m,
                "feedback: the others' sound {} what we send",
                if now { "comes back in" } else { "no longer in" }
            );
        }
        flag.store(now, Relaxed);
    }
}
