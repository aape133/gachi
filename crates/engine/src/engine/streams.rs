//! Opening the device: which one, in which format, and the two callbacks on it.

use super::*;

/// The device's own format: its current sample rate (set in the interface's control
/// panel) and its own buffer. We never ask for others:
/// many USB drivers restart the whole device when an app does, which also scrambles their
/// Windows playback/loopback routing for every other program.
pub(super) fn pick_config(
    device: &cpal::Device,
    input: bool,
) -> Result<(cpal::StreamConfig, cpal::SampleFormat), EngineError> {
    let default = if input {
        device.default_input_config()?
    } else {
        device.default_output_config()?
    };
    let mut config = default.config();
    config.buffer_size = cpal::BufferSize::Default;
    Ok((config, default.sample_format()))
}

/// State shared between the engine handle and the callbacks.
pub(super) struct Shared {
    pub(super) self_params: Arc<SelfParams>,
    pub(super) self_meter: Arc<Meter>,
    pub(super) master_meter: Arc<Meter>,
    pub(super) input_meters: Arc<ChannelMeters>,
    pub(super) metronome: Arc<MetronomeParams>,
    pub(super) input_cb: Arc<CallbackStats>,
    pub(super) output_cb: Arc<CallbackStats>,
    pub(super) failed: Arc<AtomicU8>,
    pub(super) origin: Instant,
    /// 12 kHz mono taps for the feedback check: what we send, and the others' mix we play
    pub(super) fb_sent: rtrb::Producer<f32>,
    pub(super) fb_played: rtrb::Producer<f32>,
}

/// Opens what the sound comes and goes through: the bridge to the DAW plugin, or the ASIO
/// device, on the shared ASIO thread.
pub(super) fn open(
    cfg: EngineConfig,
    sink: Box<dyn PacketSink>,
    cmd_rx: rtrb::Consumer<Cmd>,
    garbage_tx: rtrb::Producer<Garbage>,
    shared: Shared,
    limit: std::time::Duration,
) -> Result<(Owner, StreamInfo), EngineError> {
    if cfg.host == HostChoice::Daw {
        return start_bridge(&cfg, sink, cmd_rx, garbage_tx, shared);
    }
    // (a build without ASIO has the thread too, and finds no device on it)
    let opened = crate::host_thread::run_or_undo(
        limit,
        move |kept| {
            // (whoever opens one closes the other first; this is for the case that
            // slipped through: an error to show, where it was a crash)
            if kept.busy() {
                tracing::warn!("an engine was asked for while another has the ASIO driver");
                return Err(EngineError::Busy);
            }
            open_streams(&cfg, sink, cmd_rx, garbage_tx, shared)
                .map(|(i, o, info)| (kept.keep(vec![i, o]), info))
        },
        // opened after we stopped waiting (we said the driver did not answer): closed again
        |kept, opened| {
            if let Ok((id, _)) = opened {
                tracing::warn!("the ASIO device opened too late: closed again");
                kept.release(id);
            }
        },
    )
    .ok_or_else(|| EngineError::Thread(gachi_lang::tr!("audio.asio_driver_not")))??;
    Ok((Owner::Asio(opened.0), opened.1))
}

/// The first callbacks tell the real buffer size (the driver's own): waits for them
/// briefly, so what we report right after opening is not a guess.
pub(super) fn wait_for_first_callbacks(output_cb: &CallbackStats) {
    let t = Instant::now();
    while output_cb.count.load(Relaxed) <= WARMUP_CALLBACKS + 1
        && t.elapsed() < std::time::Duration::from_millis(300)
    {
        thread::sleep(std::time::Duration::from_millis(5));
    }
}

pub(super) fn open_streams(
    cfg: &EngineConfig,
    sink: Box<dyn PacketSink>,
    cmd_rx: rtrb::Consumer<Cmd>,
    garbage_tx: rtrb::Producer<Garbage>,
    shared: Shared,
) -> Result<(cpal::Stream, cpal::Stream, StreamInfo), EngineError> {
    let (in_dev, out_dev) = pick_devices(cfg)?;
    let (in_cfg, in_fmt) = pick_config(&in_dev, true)?;
    let (out_cfg, out_fmt) = pick_config(&out_dev, false)?;
    if in_cfg.sample_rate != out_cfg.sample_rate {
        // (only reachable without ASIO, in a dev build: an ASIO driver is one device for
        // both directions at one rate, and the app offers only ASIO or the DAW plugin)
        return Err(EngineError::Unsupported(gachi_lang::tr!(
            "audio.input_device_runs",
            input = in_cfg.sample_rate,
            output = out_cfg.sample_rate
        )));
    }

    // (a first guess for the metronome: the engine puts in the real latency once the
    // callbacks run; see `Engine::sync_metronome_latency`)
    let out_buffer = match out_cfg.buffer_size {
        cpal::BufferSize::Fixed(n) => n,
        cpal::BufferSize::Default => cfg.buffer_size,
    };
    let failed = shared.failed.clone();
    let (input, output) = processors(
        cfg,
        sink,
        cmd_rx,
        garbage_tx,
        shared,
        (
            out_cfg.sample_rate,
            in_cfg.channels as usize,
            out_cfg.channels as usize,
            out_buffer,
        ),
        true,
    );

    let in_stream = build_input(&in_dev, &in_cfg, in_fmt, input, failed.clone())?;
    let out_stream = build_output(&out_dev, &out_cfg, out_fmt, output, failed)?;
    in_stream.play()?;
    out_stream.play()?;

    let info = StreamInfo {
        sample_rate: in_cfg.sample_rate,
        buffer_size: match in_cfg.buffer_size {
            cpal::BufferSize::Fixed(n) => Some(n),
            cpal::BufferSize::Default => None,
        },
        input_device: crate::device::name_of(&in_dev).unwrap_or_default(),
        output_device: crate::device::name_of(&out_dev).unwrap_or_default(),
        input_channels: in_cfg.channels,
        // (on the ASIO thread with the streams running: what the driver says now)
        driver_latency: crate::device::asio_latencies(),
    };
    Ok((in_stream, out_stream, info))
}

/// The input and the output device the settings name (the first there is, for one not
/// named or not found).
pub(super) fn pick_devices(
    cfg: &EngineConfig,
) -> Result<(cpal::Device, cpal::Device), EngineError> {
    let host = asio_host().ok_or(EngineError::NoDevice("ASIO"))?;
    let in_dev = find_device(&host, cfg.input_device.as_deref(), true);
    let out_dev = find_device(&host, cfg.output_device.as_deref(), false);
    // ASIO: one driver serves both directions, and cpal kept the driver's stream state per
    // `Device` value. Opening the output on a second `Device` for the same driver rebuilt
    // the driver buffers without the inputs: the input then delivered only zeros. Use the
    // same `Device` for both. (cpal 0.18.2 says it has fixed this; one `Device` is right
    // either way.) Found on two drivers (one of them has one direction only), it is the
    // one that has both: see `one_driver`.
    let name = |d: &Option<cpal::Device>| d.as_ref().and_then(crate::device::name_of);
    let (i, o) = (name(&in_dev), name(&out_dev));
    let both = crate::device::one_driver(
        cfg.input_device.as_deref(),
        i.as_deref()
            .map(|n| (n, in_dev.as_ref().is_some_and(|d| d.supports_output()))),
        o.as_deref()
            .map(|n| (n, out_dev.as_ref().is_some_and(|d| d.supports_input()))),
    )?;
    if i != o {
        tracing::info!(input = ?i, output = ?o, ?both, "the input and the output were found on two drivers");
    }
    let dev = match both {
        crate::device::OneDriver::Input => in_dev,
        crate::device::OneDriver::Output => out_dev,
    }
    .ok_or(EngineError::NoDevice("input"))?;
    Ok((dev.clone(), dev))
}

/// The input and output processing, for a device or the DAW bridge. `format` = (sample
/// rate, input channels, output channels, output buffer frames). `local_monitor`: whether
/// software monitoring of your own input may be mixed in here (not in DAW mode: the plugin
/// passes your sound through itself, with no delay).
pub(super) fn processors(
    cfg: &EngineConfig,
    sink: Box<dyn PacketSink>,
    cmd_rx: rtrb::Consumer<Cmd>,
    garbage_tx: rtrb::Producer<Garbage>,
    shared: Shared,
    format: (u32, usize, usize, u32),
    local_monitor: bool,
) -> (InputProcessor, OutputProcessor) {
    let Shared {
        self_params,
        self_meter,
        master_meter,
        input_meters,
        metronome,
        input_cb,
        output_cb,
        origin,
        fb_sent,
        fb_played,
        ..
    } = shared;
    let (sample_rate, in_channels, out_channels, out_buffer) = format;
    // your own sound, frame by frame (interleaved stereo), input → output: same device,
    // same clock, same buffer switch: no packets and no jitter buffer in between
    let (monitor_tx, monitor_rx) = rtrb::RingBuffer::new(MONITOR_RING);
    // automatic: what fits the buffer asked for, until the callbacks show the real block
    let auto = cfg.packet_frames == 0;
    let packet_frames = if auto {
        auto_packet_frames(cfg.buffer_size as usize)
    } else {
        (cfg.packet_frames as usize).clamp(8, MAX_FRAMES)
    };
    input_cb.packet.store(packet_frames as u32, Relaxed);
    metronome.out_latency_us.store(
        (out_buffer as f64 * 1e6 / sample_rate.max(1) as f64) as u32,
        Relaxed,
    );
    let input = InputProcessor {
        channels: in_channels,
        map: cfg.input,
        map_code: cfg.input.encode(),
        gain: f32::NAN,
        glide: glide_step(sample_rate),
        packet_frames,
        auto,
        want: packet_frames,
        block: (0, 0),
        acc: Frame::EMPTY,
        acc_pos: 0,
        acc_ch: if cfg.input.is_mono() { 1 } else { 2 },
        seq: first_seq(),
        sink,
        monitor_tx,
        params: self_params.clone(),
        meter: self_meter,
        input_meters,
        scratch: vec![0.0; CHUNK * in_channels],
        cb: input_cb,
        fb: (crate::feedback::Decimator::new(sample_rate), fb_sent),
        limiter: crate::limiter::Limiter::new(sample_rate),
    };
    let output = OutputProcessor {
        channels: out_channels,
        cmd_rx,
        garbage_tx,
        peers: (0..MAX_PEERS).map(|_| None).collect(),
        monitor_rx,
        monitor_missing: 0,
        params: self_params,
        meter: master_meter,
        tone: ToneGen::new(sample_rate),
        metro: Metronome::new(sample_rate, origin),
        metro_params: metronome,
        rec: None,
        rec_clock: Default::default(),
        limiter: crate::limiter::Limiter::new(sample_rate),
        local_room: crate::limiter::Limiter::new(sample_rate),
        rec_mix: vec![0.0; CHUNK * 2],
        rec_limiter: crate::limiter::Limiter::new(sample_rate),
        master: f32::NAN,
        glide: glide_step(sample_rate),
        mix: vec![0.0; CHUNK * 2],
        scratch: vec![0.0; CHUNK * 2],
        out_scratch: vec![0.0; CHUNK * out_channels],
        cb: output_cb,
        local_monitor,
        monitor_level: f32::NAN,
        fb: (crate::feedback::Decimator::new(sample_rate), fb_played),
    };

    (input, output)
}

/// How the streams are (`Engine::failed`): running; broken (a stream error, a panic in a
/// callback: the session reopens the device); or asked by the driver to be started anew.
pub(super) const RUNNING: u8 = 0;

pub(super) const FAILED: u8 = 1;

pub(super) const RESTART: u8 = 2;

/// What cpal tells of a running stream (more since 0.18 than a stream that broke):
/// - a callback the driver says came too late, a priority not given: lived through;
/// - the driver wants its streams started anew (it sends a reset or resync request, or runs
///   another sample rate: the user changed something in its panel): not a failure. It is
///   followed the way a changed setting is (`Engine::driver_check`: once the panel is
///   closed, and not again and again for a driver that keeps asking);
/// - anything else: the stream is broken.
pub(super) fn err_handler(failed: Arc<AtomicU8>) -> impl FnMut(cpal::Error) + Send + 'static {
    move |e| match e.kind() {
        cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied => {
            tracing::debug!("audio stream: {e}");
        }
        cpal::ErrorKind::StreamInvalidated => {
            tracing::info!("audio stream: the driver asks to be started anew ({e})");
            let _ = failed.compare_exchange(RUNNING, RESTART, Relaxed, Relaxed);
        }
        _ => {
            tracing::error!("audio stream error: {e}");
            failed.store(FAILED, Relaxed);
        }
    }
}

pub(super) fn build_input(
    dev: &cpal::Device,
    cfg: &cpal::StreamConfig,
    fmt: cpal::SampleFormat,
    p: InputProcessor,
    failed: Arc<AtomicU8>,
) -> Result<cpal::Stream, EngineError> {
    fn typed<T>(
        dev: &cpal::Device,
        cfg: &cpal::StreamConfig,
        mut p: InputProcessor,
        failed: Arc<AtomicU8>,
    ) -> Result<cpal::Stream, EngineError>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        let (broke, mut dead) = (failed.clone(), false);
        Ok(dev.build_input_stream(
            *cfg,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                if dead {
                    return;
                }
                // a panic here would unwind into the driver's C callback and take the whole
                // app down: stop this stream instead and let the session reopen the device
                let run = std::panic::AssertUnwindSafe(|| {
                    let t = p.cb.load.begin();
                    let ch = p.channels;
                    p.cb.record((data.len() / ch) as u32);
                    for chunk in data.chunks(CHUNK * ch) {
                        let mut scratch = std::mem::take(&mut p.scratch);
                        for (o, &s) in scratch.iter_mut().zip(chunk) {
                            *o = f32::from_sample(s);
                        }
                        p.process(&scratch[..chunk.len()]);
                        p.scratch = scratch;
                    }
                    p.cb.load.end(t);
                });
                if std::panic::catch_unwind(run).is_err() {
                    dead = true;
                    broke.store(FAILED, Relaxed);
                }
            },
            err_handler(failed),
            None,
        )?)
    }
    match fmt {
        cpal::SampleFormat::F32 => typed::<f32>(dev, cfg, p, failed),
        cpal::SampleFormat::I32 => typed::<i32>(dev, cfg, p, failed),
        cpal::SampleFormat::I16 => typed::<i16>(dev, cfg, p, failed),
        // (3-byte 24 bit and 64 bit float: drivers cpal reads since 0.16 and 0.18)
        cpal::SampleFormat::I24 => typed::<cpal::I24>(dev, cfg, p, failed),
        cpal::SampleFormat::F64 => typed::<f64>(dev, cfg, p, failed),
        other => Err(EngineError::Unsupported(format!(
            "input sample format {other:?}"
        ))),
    }
}

pub(super) fn build_output(
    dev: &cpal::Device,
    cfg: &cpal::StreamConfig,
    fmt: cpal::SampleFormat,
    p: OutputProcessor,
    failed: Arc<AtomicU8>,
) -> Result<cpal::Stream, EngineError> {
    fn typed<T>(
        dev: &cpal::Device,
        cfg: &cpal::StreamConfig,
        mut p: OutputProcessor,
        failed: Arc<AtomicU8>,
    ) -> Result<cpal::Stream, EngineError>
    where
        T: SizedSample + FromSample<f32>,
    {
        let (broke, mut dead) = (failed.clone(), false);
        Ok(dev.build_output_stream(
            *cfg,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                if dead {
                    data.fill(T::EQUILIBRIUM);
                    return;
                }
                // (see the input callback: a panic must not reach the driver)
                let run = std::panic::AssertUnwindSafe(|| {
                    let t = p.cb.load.begin();
                    let ch = p.channels;
                    p.cb.record((data.len() / ch) as u32);
                    for chunk in data.chunks_mut(CHUNK * ch) {
                        let mut out = std::mem::take(&mut p.out_scratch);
                        let n = chunk.len();
                        p.process(&mut out[..n]);
                        for (o, &s) in chunk.iter_mut().zip(&out[..n]) {
                            *o = T::from_sample(s);
                        }
                        p.out_scratch = out;
                    }
                    p.cb.load.end(t);
                });
                if std::panic::catch_unwind(run).is_err() {
                    dead = true;
                    broke.store(FAILED, Relaxed);
                    data.fill(T::EQUILIBRIUM);
                }
            },
            err_handler(failed),
            None,
        )?)
    }
    match fmt {
        cpal::SampleFormat::F32 => typed::<f32>(dev, cfg, p, failed),
        cpal::SampleFormat::I32 => typed::<i32>(dev, cfg, p, failed),
        cpal::SampleFormat::I16 => typed::<i16>(dev, cfg, p, failed),
        cpal::SampleFormat::I24 => typed::<cpal::I24>(dev, cfg, p, failed),
        cpal::SampleFormat::F64 => typed::<f64>(dev, cfg, p, failed),
        other => Err(EngineError::Unsupported(format!(
            "output sample format {other:?}"
        ))),
    }
}
