//! The device list, and the device opened outside a room: the level preview, the
//! test tone, the driver's control panel.

use super::*;

/// (async, on a thread that may wait: a plain command runs on the main thread, and this
/// loads every ASIO driver there is: a slow or hanging one froze the window for up to 16 s)
#[tauri::command]
pub async fn list_devices() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(list_devices_now)
        .await
        .map_err(|e| e.to_string())
}

pub(super) fn list_devices_now() -> Value {
    // `inputs` = input channel count, so the UI can offer every channel / pair / mic+loopback mix;
    // `outputs` likewise, for the pair the mix is played on
    let map = |host| {
        // (the listing first: the first driver's channels come from it)
        let devices = engine_devices(host);
        let default_inputs = gachi_engine::device::default_input_channels(host);
        // "system default" on ASIO is the first driver that has inputs and outputs (the one
        // the engine opens: a DAC's driver, outputs alone, may come before the interface's):
        // borrow its channels and their names
        let first = devices
            .iter()
            .find(|d| d.has_input && d.has_output)
            .or_else(|| {
                devices
                    .iter()
                    .find(|d| d.has_input && d.inputs == default_inputs)
            });
        let default_inputs = first.map_or(default_inputs, |d| d.inputs);
        let default_names = first.map(|d| d.input_names.clone()).unwrap_or_default();
        let (default_outputs, default_out_names) = first
            .map(|d| (d.outputs, d.output_names.clone()))
            .unwrap_or_default();
        let mut list = vec![
            json!({ "id": "", "label": gachi_lang::tr!("app.default_asio_device"), "inputs": default_inputs, "inputNames": default_names, "outputs": default_outputs, "outputNames": default_out_names }),
        ];
        list.extend(devices.into_iter().map(|d| {
            // a driver with one direction only (a DAC's): said under the list, before a
            // room is tried with it
            let warn = one_way(d.has_input, d.has_output);
            json!({ "id": d.id, "label": d.label, "inputs": d.inputs, "inputNames": d.input_names, "outputs": d.outputs, "outputNames": d.output_names, "warn": warn })
        }));
        list
    };
    // ASIO only: no ASIO driver installed → no devices (the UI shows how to get one)
    let devices = if gachi_engine::device::ASIO_AVAILABLE {
        map(HostChoice::Asio)
    } else {
        vec![]
    };
    let has_asio = devices.len() > 1; // more than the "first driver" entry
    json!({ "devices": if has_asio { devices } else { vec![] }, "hasAsio": has_asio })
}

/// What to tell of a driver that has no inputs, or no outputs: gachi opens one driver for
/// both (ASIO loads one at a time).
fn one_way(has_input: bool, has_output: bool) -> Option<String> {
    if !has_input {
        Some(gachi_lang::tr!("room.asio_no_inputs"))
    } else if !has_output {
        Some(gachi_lang::tr!("room.asio_no_outputs"))
    } else {
        None
    }
}

/// The settings screen's own audio engine (outside a room): feeds the input meter and the
/// test tone, and lets you hear yourself if monitoring is on. Nothing is sent anywhere.
pub struct Preview {
    pub(super) engine: gachi_engine::Engine,
    pub(super) task: tauri::async_runtime::JoinHandle<()>,
    /// opened only to read the device's format and latency for the home screen (see
    /// `probe_device`): closes itself unless the settings screen takes it over
    pub(super) probe: bool,
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) struct Nowhere;

impl gachi_engine::PacketSink for Nowhere {
    fn send(&mut self, _: &gachi_engine::Frame) {}
}

/// Opening the device, closing it (see `close_preview`) and asking its driver wait on the
/// driver: seconds with some, and for as long as one hangs. The runtime is told each time
/// (as for a room's device), so that its other tasks are not held up on this thread
/// meanwhile. The preview stays held by whoever does it: nothing else opens the device.
pub(super) fn open_preview(app: &AppHandle, settings: &Settings) -> Result<Preview, String> {
    let engine = tokio::task::block_in_place(|| {
        gachi_engine::Engine::start(settings.engine_config(), Box::new(Nowhere))
    })
    .map_err(|e| {
        tracing::warn!(device = %settings.device, "audio device (settings preview): {e}");
        session::open_error(settings, &e)
    })?;
    if let Some(n) = crate::session::device_note(settings, &engine.info) {
        session::notice(app, n);
    }
    let ui = app.state::<AppState>().self_ui.lock().unwrap().clone();
    let p = &engine.self_params;
    p.input_gain.store(ui.input_gain());
    p.muted.store(ui.muted, Ordering::Relaxed);
    p.monitor.store(ui.monitor, Ordering::Relaxed);
    p.monitor_gain
        .store(gachi_engine::db_to_gain(ui.monitor_db));
    p.own_on.store(ui.own, Ordering::Relaxed);
    let app2 = app.clone();
    let task = tauri::async_runtime::spawn(async move {
        // (twice a second: the figures, and every fourth time the driver. The meters are asked
        // for by the page, see `take_levels`; in DAW mode this runs for as long as the home
        // screen is up, and woke 30 times a second to do nothing 14 times out of 15)
        let mut iv = tokio::time::interval(std::time::Duration::from_millis(500));
        // (the first tick comes at once: the device has not run a block yet)
        iv.tick().await;
        let mut n = 0u32;
        let mut seen = (0u32, 0u32);
        let mut hung = false;
        loop {
            let mut restart = false;
            iv.tick().await;
            n = n.wrapping_add(1);
            let state = app2.state::<AppState>();
            let guard = state.preview.lock().await;
            let Some(p) = guard.as_ref() else { return };
            let e = &p.engine;
            {
                // the device's real format (ASIO: whatever its driver runs)
                let (i, o) = e.real_buffers();
                let _ = app2.emit("stats", {
                    let (lat_in, lat_out, reported) = e.device_latency_ms();
                    json!({
                        "peers": [],
                        "localMs": e.local_latency_ms(),
                        "bufferFrames": i.max(o),
                        "packetFrames": e.packet_frames(),
                        "sampleRate": e.info.sample_rate,
                        "plugin": e.plugin_connected(),
                        "pluginWaiting": e.plugin_waiting(),
                        "latency": { "inMs": lat_in, "outMs": lat_out, "reported": reported },
                    })
                });
            }
            // a new rate/buffer in the driver panel, or the device stopped: reopen
            if n.is_multiple_of(4) || n == 2 {
                match tokio::task::block_in_place(|| e.driver_check()) {
                    // the driver hangs: reopening would hang too. Say so once
                    gachi_engine::DriverCheck::NoAnswer => {
                        if !hung {
                            hung = true;
                            session::notice(&app2, session::driver_hung());
                        }
                    }
                    check => {
                        hung = false;
                        if check == gachi_engine::DriverCheck::Changed || e.is_broken(&mut seen) {
                            restart = true;
                        }
                    }
                }
            }
            if restart {
                let settings = state.settings.lock().unwrap().clone();
                drop(guard);
                tauri::async_runtime::spawn(restart_preview_after_change(app2.clone(), settings));
                return;
            }
        }
    });
    Ok(Preview {
        engine,
        task,
        probe: false,
    })
}

/// Lets go of the preview's device, if there is one (see `open_preview`).
pub(crate) fn close_preview(preview: Option<Preview>) {
    if let Some(p) = preview {
        tokio::task::block_in_place(|| drop(p));
    }
}

/// Opens the ASIO driver's own control panel (buffer size, sample rate). The settings screen
/// has the driver open (its preview engine); changes made there are picked up by the usual
/// driver check and the device reopened.
#[tauri::command]
pub async fn open_control_panel() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(gachi_engine::open_asio_control_panel)
        .await
        .map_err(|e| e.to_string())?
}

/// Opens/closes the preview engine. Ignored while in a room (the room's engine is used).
/// Asking for it while it runs keeps it as it is (DAW mode keeps it up on the home screen
/// so the plugin can connect: reopening would cut the plugin off for a moment).
#[tauri::command]
pub async fn set_preview(app: AppHandle, on: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut preview = state.preview.lock().await;
    if on && preview.is_some() {
        // the settings screen keeps what a home-screen probe opened
        if let Some(p) = preview.as_mut() {
            p.probe = false;
        }
        return Ok(());
    }
    // a home-screen probe closes itself once it has read the device: closing it now would
    // cut it off before that (at start the app asks for both at once)
    if !on && preview.as_ref().is_some_and(|p| p.probe) {
        return Ok(());
    }
    close_preview(preview.take()); // close first: ASIO devices open only once
    if on && state.session.lock().await.is_none() && !state.entering() {
        let settings = state.settings.lock().unwrap().clone();
        *preview = Some(open_preview(&app, &settings)?);
    }
    Ok(())
}

/// Home screen (no room, settings closed, ASIO): the device is closed there so other
/// programs can have it, so whatever its control panel changed meanwhile (buffer size, a
/// safe mode) goes unseen. Opens it for a moment: its preview sends the format and, after
/// a driver check, the latency the driver reports; then it is closed again. Does nothing
/// when the device is busy (another program has it) or already open.
#[tauri::command]
pub async fn probe_device(app: AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    {
        let mut preview = state.preview.lock().await;
        // (asked while holding the preview: a join that starts now waits for it and closes
        // what is opened here; one that started before is seen)
        if preview.is_some() || state.entering() || state.session.lock().await.is_some() {
            return Ok(());
        }
        let settings = state.settings.lock().unwrap().clone();
        if settings.daw_mode() {
            return Ok(());
        }
        match open_preview(&app, &settings) {
            Ok(mut p) => {
                p.probe = true;
                *preview = Some(p);
            }
            Err(e) => {
                tracing::debug!("device probe: {e}");
                return Ok(());
            }
        }
    }
    // stats go out every 0.5 s; the driver is asked again at 1 s: the one at 1.5 s has it
    tokio::time::sleep(std::time::Duration::from_millis(1700)).await;
    let mut preview = state.preview.lock().await;
    if preview.as_ref().is_some_and(|p| p.probe) {
        close_preview(preview.take());
    }
    Ok(())
}

/// The device changed under the settings screen (driver panel, unplugged): open it again.
pub(super) async fn restart_preview_after_change(app: AppHandle, settings: Settings) {
    restart_preview(&app, &settings).await;
    session::notice(&app, gachi_lang::tr!("app.audio_device_settings"));
}

/// Device settings changed while the settings screen is open outside a room.
pub(super) async fn restart_preview(app: &AppHandle, settings: &Settings) {
    let state = app.state::<AppState>();
    let mut preview = state.preview.lock().await;
    let old = preview.take();
    if old.is_some() {
        close_preview(old);
        match open_preview(app, settings) {
            Ok(p) => *preview = Some(p),
            Err(e) => session::notice(app, e),
        }
    }
}

/// 1.5 s of 1 kHz on the output. Outside a room, opens the device just for the tone.
#[tauri::command]
pub async fn play_test_tone(app: AppHandle) -> Result<(), String> {
    const SECS: f32 = 1.5;
    let state = app.state::<AppState>();
    // in a room: on the room's engine (none for the moment its device is being reopened)
    if let Some(s) = state.session.lock().await.as_ref() {
        if let Some(e) = s.engine.as_ref() {
            e.play_test_tone(SECS);
        }
        return Ok(());
    }
    // The preview is held for as long as the tone's own engine lives: whoever opens the
    // device next (a room being entered, the settings, the home screen's reading of it)
    // waits here for the tone to end. Left free, a room made during the tone found the
    // driver taken and did not open (and before engines refused that: the program crashed).
    let preview = state.preview.lock().await;
    if let Some(p) = preview.as_ref() {
        p.engine.play_test_tone(SECS);
        return Ok(());
    }
    if state.entering() || state.session.lock().await.is_some() {
        return Ok(());
    }
    let cfg = state.settings.lock().unwrap().engine_config();
    tauri::async_runtime::spawn_blocking(move || {
        let engine = gachi_engine::Engine::start(cfg, Box::new(Nowhere))
            .map_err(|e| gachi_lang::tr!("app.cant_open_audio", e))?;
        engine.play_test_tone(SECS);
        std::thread::sleep(std::time::Duration::from_secs_f32(SECS + 0.2));
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| e.to_string())??;
    drop(preview);
    Ok(())
}
