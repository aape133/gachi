//! Our own audio device while in the room: checking it, reopening it, recording.

use super::*;

/// Shown when the ASIO driver stops answering.
pub fn driver_hung() -> String {
    gachi_lang::tr!("room.audio_driver_not")
}

/// A track's name in a recording's file names: the name, and the instrument if one is given.
pub(super) fn track_label(p: &Profile) -> String {
    let inst = p.instrument.trim();
    if inst.is_empty() {
        p.name.clone()
    } else {
        format!("{} ({inst})", p.name)
    }
}

/// A recording's folder and what its files' names start with:
/// `2026-11-16 0903 금요일 합주 [2N4FW8]` and `금요일 합주 0903 - `. The date first, so that
/// the folders sort by time; the room's name and code, to tell one room's from another's
/// (rooms left unnamed all have the same name); and the name and time in every file too,
/// so that a file taken out of its folder (into a DAW) still says which recording it is from.
pub(super) fn recording_names(
    room: &str,
    code: &str,
    at: crate::clock::LocalTime,
) -> (String, String) {
    let room = gachi_engine::safe_name(room);
    // (a code is six plain characters: see `joined_room`, `clean_room_state`. Whatever
    // else it were, it names no folder but the recording's own)
    let code = gachi_engine::safe_name(code);
    (
        format!("{} {} {room} [{code}]", at.date(), at.hhmm()),
        format!("{room} {} - ", at.hhmm()),
    )
}

pub(super) fn sample_format(settings: &Settings) -> SampleFormat {
    if settings.quality == "pcm16" {
        SampleFormat::Pcm16
    } else {
        SampleFormat::Pcm24
    }
}

/// The device we got is not the one picked in the settings (it could not be opened, and the
/// system default was used instead).
pub fn device_note(settings: &Settings, info: &gachi_engine::StreamInfo) -> Option<String> {
    if settings.daw_mode() {
        return None; // no device of our own
    }
    let wanted = settings.device.trim();
    (!wanted.is_empty() && info.input_device != wanted && info.output_device != wanted).then(|| {
        let used = &info.output_device;
        gachi_lang::tr!("room.couldnt_open_wanted", wanted, used)
    })
}

/// Opens the ASIO device. We send uncompressed PCM (24 or 16 bit): no codec, no codec delay.
/// Our mute and gain are on it before its first block (it sends from there).
pub(super) fn start_engine(net: &Net, settings: &Settings, ui: &SelfUi) -> Result<Engine, String> {
    let sender = net.sender_with(sample_format(settings));
    let own = Arc::new(gachi_engine::SelfParams::default());
    super::views::set_self_params(&own, ui);
    Engine::start_shared(settings.engine_config(), Box::new(sender), own).map_err(|e| {
        tracing::warn!(device = %settings.device, daw = settings.daw_mode(), "audio device: {e}");
        open_error(settings, &e)
    })
}

/// What to tell the user when the ASIO device (or, in DAW mode, the bridge) does not open.
pub fn open_error(settings: &Settings, e: &gachi_engine::EngineError) -> String {
    if settings.daw_mode() {
        return gachi_lang::tr!("room.cant_open_vst", e);
    }
    // the driver hands out samples in a format we cannot read (64 bit float: few drivers
    // do): closing other programs would not help, so that is not the advice
    if e.format_not_readable() {
        return gachi_lang::tr!("room.asio_format_not");
    }
    // a driver with one direction only (a DAC's): nor would it there
    match e {
        gachi_engine::EngineError::NoInputs => return gachi_lang::tr!("room.asio_no_inputs"),
        gachi_engine::EngineError::NoOutputs => return gachi_lang::tr!("room.asio_no_outputs"),
        _ => {}
    }
    gachi_lang::tr!("room.cant_open_asio", e)
}

/// Settings that need the audio engine reopened when they change.
pub const ENGINE_KEYS: &[&str] = &[
    "device",
    "inputChannel",
    "quality",
    "packetSize",
    "connection",
];

/// What a reopen takes out of the session (see [`Session::reopen_begin`]).
pub(super) struct Reopen {
    old: Option<Engine>,
    rec: Option<Result<gachi_engine::RecordingFiles, String>>,
    sender: gachi_net::UdpSender,
}

/// Reopens the room's audio device with `settings`, without holding the session while the
/// driver closes and opens (seconds, with some): until it has, the faders, the chat and
/// leaving the room used to wait for it. Returns what became of a recording that was
/// running, and what to tell of the device (or why it did not open: the room then goes on
/// without sound of ours).
pub async fn reopen(
    app: &AppHandle,
    settings: Settings,
    self_ui: SelfUi,
) -> (
    Option<(u64, Result<RecordingResult, String>)>,
    Result<String, String>,
) {
    let state = app.state::<AppState>();
    // one at a time (a driver opened twice at once took the program down), and none under
    // way when a new room opens the device (see `AppState::device_gate`)
    let _gate = state.device_gate.lock().await;
    let (id, taken, own, saving) = {
        let mut guard = state.session.lock().await;
        let Some(s) = guard.as_mut() else {
            return (None, Err(gachi_lang::tr!("room.audio_device_not")));
        };
        // (a recording taken out is being written out from here, before the lock is let go)
        let saving = crate::commands::Saving::begin();
        (s.id, s.reopen_begin(&settings), s.own.clone(), saving)
    };
    let opening = settings.clone();
    let (rec, opened) = tauri::async_runtime::spawn_blocking(move || {
        let saving = saving;
        let Reopen { old, rec, sender } = taken;
        // close first: ASIO drivers can only be opened once (and nothing of ours goes out
        // while the files are written out)
        drop(old);
        let rec = rec.map(|files| files.and_then(|f| f.finish()));
        if let Some(r) = &rec {
            saving.ended(r);
        }
        // (the room's mute and faders, on the new engine from its first block: also what is
        // set while it opens. The room hears it at once)
        let opened = Engine::start_shared(opening.engine_config(), Box::new(sender), own).map_err(|e| {
            tracing::warn!(device = %opening.device, daw = opening.daw_mode(), "audio device: {e}");
            open_error(&opening, &e)
        });
        (rec, opened)
    })
    .await
    .unwrap_or_else(|e| (None, Err(e.to_string())));
    // (said with its room: see `recording_event`)
    let rec = rec.map(|r| (id, r));
    let mut guard = state.session.lock().await;
    match guard.as_mut() {
        Some(s) if s.id == id => {
            s.reopening = false;
            // what was set while there was no engine to set it on (the mute button, a fader,
            // another input channel) is in what the app keeps: the newest of it goes in
            let self_ui = state.self_ui.lock().map(|u| u.clone()).unwrap_or(self_ui);
            let routing = state
                .settings
                .lock()
                .map(|now| {
                    (
                        crate::settings::parse_input(&now.input_channel),
                        crate::settings::parse_output(&now.output_channel),
                    )
                })
                .ok();
            let said = opened.map(|engine| s.reopen_finish(engine, &settings, &self_ui));
            if let (Ok(_), Some((input, output)), false) = (&said, routing, settings.daw_mode()) {
                s.set_input_live(input);
                s.set_output_live(output);
            }
            (rec, said)
        }
        // the room was left meanwhile (or another one entered): this engine is nobody's
        _ => {
            drop(guard);
            let _ = tauri::async_runtime::spawn_blocking(move || drop(opened)).await;
            (rec, Err(gachi_lang::tr!("room.audio_device_not")))
        }
    }
}

/// The device broke or its driver's settings changed (see `Session::check_audio`): reopen
/// it and say what came of it.
pub(super) async fn reopen_after_check(app: AppHandle, changed: bool) {
    let (settings, self_ui) = {
        let state = app.state::<AppState>();
        let settings = state.settings.lock().unwrap().clone();
        let self_ui = state.self_ui.lock().unwrap().clone();
        (settings, self_ui)
    };
    let (rec, opened) = reopen(&app, settings, self_ui).await;
    let recorded = rec.is_some();
    if let Some((session, rec)) = rec {
        let _ = app.emit("recording", crate::commands::recording_event(rec, session));
    }
    match opened {
        Ok(summary) => {
            if recorded {
                notice(&app, gachi_lang::tr!("room.audio_device_reconnected"));
            }
            notice(
                &app,
                if changed {
                    gachi_lang::tr!("room.audio_device_settings", summary)
                } else {
                    gachi_lang::tr!("room.audio_device_stopped", summary)
                },
            );
        }
        Err(e) => notice(&app, gachi_lang::tr!("room.audio_device_stopped_please", e)),
    }
}

impl Session {
    /// What we tell the others about our setup.
    /// The audio device broke (unplugged, driver reset, callbacks stopped): reopen it with
    /// the current settings, at most every 5 s, and say so once it works again.
    /// `Some(changed)`: the device is to be reopened now (see [`reopen_after_check`]), and
    /// whether because the driver's settings changed.
    pub(super) fn check_audio(&mut self, app: &AppHandle) -> Option<bool> {
        if self.reopening {
            return None;
        }
        let (broken, changed) = match &self.engine {
            Some(e) => match e.driver_check() {
                // the driver hangs: reopening would only wait on it too. Say so once and
                // keep the app working (leaving the room still works)
                DriverCheck::NoAnswer => {
                    if !self.driver_hung {
                        self.driver_hung = true;
                        notice(app, driver_hung());
                    }
                    return None;
                }
                check => {
                    self.driver_hung = false;
                    // a driver whose own figures never match what it runs (a wrapper that
                    // hands out blocks of another size than it names) says "changed" after
                    // every reopen: followed twice in a row, then left alone, instead of
                    // reopening the device every 2 s for as long as the room lasts
                    let mut changed = check == DriverCheck::Changed;
                    if !changed {
                        self.changed_in_row = 0;
                    } else if self.changed_in_row >= 2 {
                        if self.changed_in_row == 2 {
                            self.changed_in_row = 3;
                            tracing::warn!("the driver keeps reporting other settings than it runs: no longer reopening for it");
                        }
                        changed = false;
                    } else {
                        self.changed_in_row += 1;
                    }
                    (changed || e.is_broken(&mut self.cb_seen), changed)
                }
            },
            // our last reopen failed (still unplugged?): keep trying
            None => (self.reopen_at.is_some(), false),
        };
        // a new rate/buffer from the driver panel: follow it right away
        if changed {
            self.reopen_at = None;
        }
        if !broken
            || self
                .reopen_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
        {
            return None;
        }
        self.reopen_at = Some(Instant::now());
        tracing::warn!("audio device stopped working; reopening");
        self.cb_seen = (0, 0);
        // (said here: the reopening itself starts a moment later, and the next look at the
        // device must not ask for another one meanwhile)
        self.reopening = true;
        Some(changed)
    }

    /// New input channels without reopening the device.
    pub fn set_input_live(&self, input: gachi_engine::InputChannels) {
        if let Some(e) = &self.engine {
            e.set_input(input);
        }
    }

    /// Other outputs of the device for the mix, without reopening it.
    pub fn set_output_live(&self, pair: (usize, usize)) {
        if let Some(e) = &self.engine {
            e.set_output(pair);
        }
    }

    /// Our own input + output latency (ms): what the ASIO driver reports (its buffer plus
    /// safety offset and USB transfer), else the callback sizes.
    pub fn local_ms(&self) -> f32 {
        let (i, o) = self.device_latency();
        (i + o) as f32 / self.sample_rate as f32 * 1000.0
    }

    /// (input, output) latency in frames: the driver's report, else the callbacks.
    pub(super) fn device_latency(&self) -> (u32, u32) {
        self.engine
            .as_ref()
            .map_or((self.buffer_size, self.buffer_size), |e| e.device_latency())
    }

    /// (input, output) frames per audio callback, as the device really runs.
    pub(super) fn real_buffers(&self) -> (u32, u32) {
        self.engine
            .as_ref()
            .map_or((self.buffer_size, self.buffer_size), |e| e.real_buffers())
    }

    pub fn my_audio(&self) -> AudioInfo {
        AudioInfo {
            // what our input really takes (the others count it in their totals)
            input_ms: self.device_latency().0 as f32 / self.sample_rate as f32 * 1000.0,
            sample_rate: self.sample_rate,
            link: self.link,
            daw: self.engine.as_ref().is_some_and(|e| e.is_daw()),
        }
    }

    /// Our audio setup, to the room.
    pub fn announce_status(&self) {
        self.broadcast(&PeerMsg::Status {
            audio: self.my_audio(),
            safety: gachi_net::crypto::SAFETY_VERSION,
        });
    }

    /// New name/instrument, to the room.
    pub fn announce_profile(&mut self, profile: Profile) {
        self.my_profile = profile.clone();
        self.broadcast(&PeerMsg::Profile { profile });
    }

    /// Reopening the audio device with new settings, first half: the engine and a running
    /// recording are taken out, to be closed and opened anew without the session held (see
    /// [`reopen`]). The network side (routes, punching, stats) is untouched; until
    /// [`Session::reopen_finish`] the room goes on without sound of ours.
    pub(super) fn reopen_begin(&mut self, settings: &Settings) -> Reopen {
        self.reopening = true;
        let rec = self.engine.as_mut().and_then(|e| e.stop_recording_begin());
        let old = self.engine.take();
        for p in self.peers.values_mut() {
            p.handle = None;
        }
        Reopen {
            old,
            rec,
            sender: self.net.sender_with(sample_format(settings)),
        }
    }

    /// Second half: the new engine goes in, each peer's audio is attached to its mixer
    /// (also of those who came in meanwhile). Returns what to tell the user of the device.
    pub(super) fn reopen_finish(
        &mut self,
        engine: Engine,
        settings: &Settings,
        self_ui: &SelfUi,
    ) -> String {
        self.fallback_note = device_note(settings, &engine.info);
        self.sample_rate = engine.info.sample_rate;
        self.buffer_size = engine.info.buffer_size.unwrap_or(settings.buffer_size);
        self.packet_frames = settings.packet_size;
        let summary = gachi_lang::tr!(
            "audio.summary",
            device = engine.info.output_device,
            rate = self.sample_rate,
            buffer = self.buffer_size,
            ms = format!("{:.1}", engine.local_latency_ms()),
            note = self
                .fallback_note
                .as_ref()
                .map(|n| format!(". {n}"))
                .unwrap_or_default()
        );
        let engine = self.engine.insert(engine);
        for (&id, p) in self.peers.iter_mut() {
            let (tx, handle) = engine.add_peer(id);
            self.net.set_peer_output(id, tx);
            p.handle = Some(handle);
            Self::apply_peer(p);
        }
        let ids: Vec<PeerId> = self.peers.keys().copied().collect();
        for id in ids {
            self.apply_peer_rate(id); // our rate may have changed
        }
        self.apply_self(self_ui);
        self.apply_jitter_settings(settings);
        self.apply_metronome();
        self.announce_status();
        summary
    }

    /// Starts per-track recording into Documents/gachi/녹음/<date time room [code]> (see
    /// `recording_names`), of the tracks picked on the cards.
    pub fn start_recording(
        &mut self,
        dir: PathBuf,
        prefix: String,
        format: gachi_engine::RecFormat,
        mix: bool,
    ) -> Result<(), String> {
        let engine = self
            .engine
            .as_mut()
            .ok_or_else(|| gachi_lang::tr!("room.audio_device_not"))?;
        engine.start_recording(
            dir,
            gachi_engine::RecOptions {
                prefix,
                format,
                mix,
            },
            self.rec_names.clone(),
        )
    }

    /// A recording started now: its folder's name and its files' (see `recording_names`).
    pub fn recording_names_now(&self) -> (String, String) {
        recording_names(
            &self.room_state.name,
            &self.room_state.code,
            crate::clock::LocalTime::now(),
        )
    }

    pub fn stop_recording(&mut self) -> Option<Result<RecordingResult, String>> {
        self.engine.as_mut()?.stop_recording()
    }

    /// Stops the recording; its files are finished by the caller, without the session held
    /// (see `gachi_engine::RecordingFiles`).
    pub fn stop_recording_begin(&mut self) -> Option<Result<gachi_engine::RecordingFiles, String>> {
        self.engine.as_mut()?.stop_recording_begin()
    }

    /// The recording cannot be written (a full disk, a drive pulled out): stop it now and
    /// give what became of it, to be told to the user. Waiting until they stop it
    /// themselves, an hour on, left them playing to a recording that was not being made.
    pub fn recording_failed(&mut self) -> Option<Result<RecordingResult, String>> {
        self.engine.as_ref()?.recording_error()?;
        self.stop_recording()
    }

    /// Our own track's name in recordings, from our name and instrument.
    pub fn set_my_track(&self, profile: &Profile) {
        self.rec_names
            .lock()
            .unwrap()
            .insert(SELF_TRACK, track_label(profile));
    }
}
