//! DAW mode: no device of our own; the VST3 plugin's blocks stand in for the callbacks.

use super::*;

/// Frames waiting from the plugin beyond which we skip to the newest (back from a stall:
/// send what the player plays now, not 85 ms of backlog).
#[cfg(windows)]
pub(super) const STALE_BACKLOG: usize = 4096;

/// No block for this long (or three blocks' time, if longer) is the DAW having stopped
/// processing (its transport, a dialog, a plugin scan), not a late block: see
/// `OutputProcessor::after_stall`.
#[cfg(windows)]
const STALL: Duration = Duration::from_millis(100);

/// How long without a block of `frames` is a stop of the DAW (see [`STALL`]).
#[cfg(windows)]
fn stall_after(frames: u32, rate: u32) -> Duration {
    STALL.max(Duration::from_secs_f64(
        3.0 * frames as f64 / rate.max(1) as f64,
    ))
}

#[cfg(not(windows))]
pub(super) fn start_bridge(
    _: &EngineConfig,
    _: Box<dyn PacketSink>,
    _: rtrb::Consumer<Cmd>,
    _: rtrb::Producer<Garbage>,
    _: Shared,
) -> Result<(Owner, StreamInfo), EngineError> {
    Err(EngineError::Unsupported(gachi_lang::tr!(
        "audio.daw_mode_works"
    )))
}

/// DAW mode: opens the bridge and runs the same input/output processing on our own thread,
/// once per block the plugin hands over. Format: the DAW's, as the plugin reported it (48 kHz
/// / 64 until a plugin connects; a different rate then reopens the engine, like a driver
/// change would).
#[cfg(windows)]
pub(super) fn start_bridge(
    cfg: &EngineConfig,
    sink: Box<dyn PacketSink>,
    cmd_rx: rtrb::Consumer<Cmd>,
    garbage_tx: rtrb::Producer<Garbage>,
    shared: Shared,
) -> Result<(Owner, StreamInfo), EngineError> {
    let end = Arc::new(
        gachi_bridge::AppEnd::create(&gachi_bridge::name())
            .map_err(|e| EngineError::Unsupported(bridge_error(&e)))?,
    );
    let (rate, block) = end.format();
    let sample_rate = if rate == 0 { 48_000 } else { rate };
    let block = if block == 0 { 64 } else { block };
    let params = shared.self_params.clone();
    // the plugin hands over stereo: sent as it comes (no channel choice in DAW mode)
    let stereo = InputChannels::Stereo(0, 1);
    params.input_map.store(stereo.encode(), Relaxed);
    let cfg = EngineConfig {
        input: stereo,
        ..cfg.clone()
    };
    // (a block is at most `CHUNK` frames and a packet at least 8: every packet of a block fits)
    let (hold_tx, hold_rx) = rtrb::RingBuffer::<Frame>::new(CHUNK / 8);
    let (input, output) = processors(
        &cfg,
        Box::new(Held(hold_tx)),
        cmd_rx,
        garbage_tx,
        shared,
        (sample_rate, 2, 2, block),
        false,
    );
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let (end, stop) = (end.clone(), stop.clone());
        thread::Builder::new()
            .name("gachi-bridge".into())
            .spawn(move || {
                run_bridge(
                    &end,
                    sample_rate,
                    input,
                    output,
                    &stop,
                    &params,
                    hold_rx,
                    sink,
                )
            })
            .map_err(|e| EngineError::Thread(e.to_string()))?
    };
    let name = gachi_lang::tr!("audio.daw_gachi_plugin");
    let info = StreamInfo {
        sample_rate,
        buffer_size: Some(block),
        input_device: name.clone(),
        output_device: name,
        input_channels: 2,
        // the DAW's own driver latency is the DAW's to know: blocks only
        driver_latency: None,
    };
    Ok((
        Owner::Bridge {
            stop,
            thread: Some(thread),
            end,
        },
        info,
    ))
}

/// The bridge thread: wait for a block from the plugin, send it (input processing), mix the
/// same number of frames (output processing) and hand the mix straight back, so the plugin
/// can play it in the same DAW block.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
pub(super) fn run_bridge(
    end: &gachi_bridge::AppEnd,
    sample_rate: u32,
    mut input: InputProcessor,
    mut output: OutputProcessor,
    stop: &AtomicBool,
    params: &SelfParams,
    mut held: rtrb::Consumer<Frame>,
    mut sink: Box<dyn PacketSink>,
) {
    // (until this thread ends: see `gachi_bridge::ProAudio`)
    let priority = gachi_bridge::ProAudio::join();
    if !priority.joined() {
        tracing::info!("MMCSS unavailable for the bridge thread");
    }
    let mut up = vec![0f32; CHUNK * 2];
    let mut down = vec![0f32; CHUNK * 2];
    let mut last_block: Option<Instant> = None;
    while !stop.load(Relaxed) {
        // (muted, or your own sound switched off in the app: the plugin plays none of it)
        let own = !params.muted.load(Relaxed) && params.own_on.load(Relaxed);
        end.set_own_gain(if own { params.monitor_gain.load() } else { 0.0 });
        if !end.wait(50) && end.up_available() == 0 {
            // no block (no plugin, or the DAW stopped processing it): what the app asks for
            // still happens. A recording stopped here waited for a block that never came,
            // failed, and kept the next one from starting. (One started or ended in a stop
            // of the DAW keeps time with the clock: see `RecClock`)
            let (_, block) = end.format();
            output.apply_commands_between(last_block.map(|last| output::Between {
                last,
                stall: stall_after(block, sample_rate),
                rate: sample_rate,
            }));
            continue;
        }
        let (rate, _) = end.format();
        if rate != 0 && rate != sample_rate {
            // the DAW runs another rate than this engine (a plugin at 44.1 kHz came to an
            // app waiting at 48): its blocks, sent and recorded as ours, played at the wrong
            // pitch and speed until the engine was opened anew at it (`driver_check`). Not
            // taken meanwhile: the plugin plays its own sound
            end.skip_up_to_latest(0);
            output.apply_commands();
            last_block = None;
            continue;
        }
        if end.up_available() > STALE_BACKLOG {
            // the newest block only: keeping 43 ms of it sent that much old sound to the
            // room at once, a burst every receiver then had to work off
            let (_, block) = end.format();
            end.skip_up_to_latest((block as usize).clamp(16, CHUNK));
        }
        loop {
            let n = end.read_up(&mut up);
            if n == 0 {
                break;
            }
            // (counted as one of the DAW's blocks, as the plugin reported it: a late
            // wake-up reads several at once. Counted as read, that backlog stayed the
            // "block size" for the rest of the session, and with it a higher floor for
            // every jitter buffer, an earlier metronome and longer delays shown)
            let (_, block) = end.format();
            let frames = if block > 0 {
                (block as usize).min(n)
            } else {
                n
            } as u32;
            // the first block after a stop of the DAW: what was asked for in the stop
            // happens as of then, what came from the others meanwhile is old, and the
            // recording has a gap to fill (see `block_after`)
            let now = Instant::now();
            if let Some(last) = last_block.replace(now) {
                // (in the engine's frames, which the recording counts in)
                let stall = stall_after(frames, sample_rate);
                if output.block_after(last, now, frames as u64, sample_rate, stall) {
                    tracing::info!(gap = ?(now - last), "the DAW processes again");
                }
            }
            let t = input.cb.load.begin();
            input.cb.record(frames);
            input.process(&up[..n * 2]);
            let took_in = crate::load::CallbackLoad::now().saturating_sub(t);
            let t = output.cb.load.begin();
            output.cb.record(frames);
            output.process(&mut down[..n * 2]);
            output.rec_clock.block(now);
            output.cb.load.end(t);
            end.write_down(&down[..n * 2]);
            // the mix is on its way: now the block's packets (their time counts as input)
            let t = crate::load::CallbackLoad::now();
            while let Ok(f) = held.pop() {
                sink.send(&f);
            }
            input
                .cb
                .load
                .record(took_in + crate::load::CallbackLoad::now().saturating_sub(t));
        }
    }
}

/// The input processing's sink in DAW mode: the block's packets wait here until the mix has
/// gone back to the plugin, then `run_bridge` sends them. The plugin waits only a moment for
/// the mix (a quarter of the block, 167 µs at 32 frames), and sending to a full room of 15
/// takes 80-100 µs, twice that with copies for lossy links (measured: gachi-net's
/// `send_cost`): sent first, as a device's input callback does, the mix would miss that
/// wait. The packets leave in the same block, some tens of µs later.
#[cfg(windows)]
pub(super) struct Held(rtrb::Producer<Frame>);

#[cfg(windows)]
impl PacketSink for Held {
    fn send(&mut self, frame: &Frame) {
        let _ = self.0.push(*frame);
    }
}

/// A bridge error as the player reads it.
fn bridge_error(e: &gachi_bridge::Error) -> String {
    use gachi_bridge::Error;
    match e {
        Error::NotRunning => gachi_lang::tr!("daw.gachi_app_not"),
        Error::Busy => gachi_lang::tr!("daw.gachi_plugin_another"),
        Error::Version { theirs, ours } => gachi_lang::tr!("daw.gachi_app_plugin", theirs, ours),
        Error::BadMagic => gachi_lang::tr!("daw.gachi_link_area"),
        Error::Os(code) => gachi_lang::tr!("daw.system_error_code", code),
        // (no bridge on this system: the app does not offer DAW mode there)
        Error::Unsupported => e.to_string(),
    }
}
