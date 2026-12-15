//! A room: making, joining and leaving one, and everything done in it.

use super::*;

/// `req`: the page's number for the request, in its `connect-step` events (see
/// `session::start`).
#[tauri::command]
pub async fn create_room(
    app: AppHandle,
    opts: CreateOpts,
    req: Option<u64>,
) -> Result<RoomView, String> {
    let gen = app
        .state::<AppState>()
        .join_gen
        .fetch_add(1, Ordering::SeqCst)
        + 1;
    // (no longer than the password box takes when joining: a longer one could not be typed in)
    let password: String = opts.password.chars().take(session::PASSWORD_MAX).collect();
    let password = (!password.is_empty()).then_some(password);
    let name = if opts.name.trim().is_empty() {
        session::new_room_name()
    } else {
        opts.name
    };
    session::start(
        app,
        Intent::Create {
            name,
            max_peers: opts.max_peers,
            password,
        },
        gen,
        req,
    )
    .await
}

/// Errors come back as `{ kind, message }`; kind `password_required` / `wrong_password`
/// makes the UI ask for the room password and call again with it; `temporary` (the server
/// or the host out of reach for now) is tried again when getting back into a room, and
/// `not_found` tells that the room is gone.
#[tauri::command]
pub async fn join_room(
    app: AppHandle,
    code: String,
    password: Option<String>,
    req: Option<u64>,
) -> Result<RoomView, Value> {
    let fail = |kind: &str, message: &str| json!({ "kind": kind, "message": message });
    let code = code::normalize(&code)
        .ok_or_else(|| fail("bad_code", &gachi_lang::tr!("app.doesnt_look_like")))?;
    let gen = app
        .state::<AppState>()
        .join_gen
        .fetch_add(1, Ordering::SeqCst)
        + 1;
    let password = password.filter(|p| !p.is_empty());
    session::start(app, Intent::Join { code, password }, gen, req)
        .await
        .map_err(|e| {
            if let Some(m) = e.strip_prefix(session::ERR_TEMPORARY) {
                return fail("temporary", m);
            }
            if let Some(m) = e.strip_prefix(session::ERR_NOT_FOUND) {
                return fail("not_found", m);
            }
            match e.as_str() {
                session::ERR_PASSWORD_REQUIRED => {
                    fail(&e, &gachi_lang::tr!("app.room_has_password"))
                }
                session::ERR_WRONG_PASSWORD => fail(&e, &gachi_lang::tr!("app.wrong_password")),
                _ => fail("other", &e),
            }
        })
}

#[tauri::command]
pub fn cancel_join(state: State<'_, AppState>) {
    state.join_gen.fetch_add(1, Ordering::SeqCst);
}

/// Leaving, before anything else: not one more packet of our sound goes to the room. The
/// page goes home once this has answered, `true` when nothing more of ours goes out (see
/// `Net::stop_audio`); `leave_room` follows, which may take seconds. `session`: only that
/// room (see `RoomView::session`), not one entered since.
#[tauri::command]
pub async fn stop_sending(app: AppHandle, session: Option<u64>) -> bool {
    let state = app.state::<AppState>();
    let room = state.session.lock().await;
    room.as_ref()
        .filter(|s| is_it(s, session))
        .is_none_or(quiet)
}

/// `s` is the room asked for (`session`: see `RoomView::session`; none: whichever there is).
fn is_it(s: &Session, session: Option<u64>) -> bool {
    session.is_none_or(|id| id == s.id())
}

/// Stops our sound to the room for good: at the network, for every engine of the room's (one
/// a device reopen is starting too), copies on lossy links included. It used to be the
/// mute alone, which fades out: some 28 packets of what we played after pressing leave
/// still went out. (The mute stays, for what the engine still makes meanwhile.)
fn quiet(s: &Session) -> bool {
    s.own.muted.store(true, Ordering::Relaxed);
    s.net.stop_audio()
}

/// Leaves the room. A recording under way is finished first, as the record button does:
/// what came of it (`recording_json`, or null without one) is the answer, once its files
/// are written out. `session`: only that room (see `RoomView::session`): the page lets go
/// of one whose answer came after it asked for another, or cancelled, and must not take
/// the newer one with it.
#[tauri::command]
pub async fn leave_room(app: AppHandle, session: Option<u64>) -> Result<Value, String> {
    let state = app.state::<AppState>();
    // not one more packet of ours goes to the room from here (as `stop_sending`, which the
    // page asks first): the device gate, the driver and the files may each take seconds
    if let Some(s) = state.session.lock().await.as_ref() {
        if is_it(s, session) {
            quiet(s);
        }
    }
    // Nothing opens the audio device until the room's engine has let go of it. The page asks
    // for the settings' preview the moment a room is left with the settings open (a room that
    // ended under them: closed by its host, put out, the connection lost) and in DAW mode;
    // that came while the room's engine was still closing, and two engines on one ASIO
    // driver took the program down: the driver's thread wrote into buffers just freed.
    // (`set_preview` and `probe_device` take this lock first, and wait here.)
    // (and a reopening of the room's own device under way is waited out: it would hand its
    // new engine to a room that is gone, and hold the driver meanwhile)
    let _gate = state.device_gate.lock().await;
    let _no_preview = state.preview.lock().await;
    // (a recording of the room's is being written out from here, before its lock is let go)
    let saving = super::Saving::begin();
    let old = {
        let mut room = state.session.lock().await;
        if room.as_ref().is_some_and(|s| is_it(s, session)) {
            room.take()
        } else {
            None
        }
    };
    // the recording's last part in (as its stop button does), the room let go (stops audio,
    // tells the others, closes the socket and the signaling connection), then the files
    // written out. Off the async runtime: letting go of the device waits on its driver
    // (seconds, if it hangs), and writing out a long recording takes seconds
    let rec = tauri::async_runtime::spawn_blocking(move || {
        let mut old = old;
        let rec = old.as_mut().and_then(|s| s.stop_recording_begin());
        drop(old);
        let rec = rec.map(|files| files.and_then(|f| f.finish()));
        if let Some(r) = &rec {
            saving.ended(r);
        }
        rec
    })
    .await
    .unwrap_or_else(|e| Some(Err(e.to_string())));
    Ok(rec.map_or(Value::Null, super::recording::recording_json))
}

/// Host: puts a member out of the room (and keeps them out).
#[tauri::command]
pub async fn kick_peer(app: AppHandle, id: String) -> Result<(), String> {
    let id: u16 = id.parse().map_err(|_| "bad peer id")?;
    let state = app.state::<AppState>();
    let mut guard = state.session.lock().await;
    guard.as_mut().ok_or("not in a room")?.kick(&app, id)
}

#[tauri::command]
pub async fn set_peer(app: AppHandle, id: String, patch: PeerPatch) -> Result<(), String> {
    let id: u16 = id.parse().map_err(|_| "bad peer id")?;
    let state = app.state::<AppState>();
    let mut guard = state.session.lock().await;
    let s = guard.as_mut().ok_or("not in a room")?;
    {
        let p = s.peers.get_mut(&id).ok_or("unknown peer")?;
        let ui = &mut p.ui;
        if let Some(v) = patch.volume {
            ui.volume_db = v.clamp(FADER_MIN_DB, FADER_MAX_DB)
        }
        if let Some(v) = patch.pan {
            ui.pan = v.clamp(-100.0, 100.0)
        }
        if let Some(v) = patch.mute {
            ui.mute = v
        }
        if let Some(v) = patch.solo {
            ui.solo = v
        }
        if let Some(v) = patch.rec {
            ui.rec = v
        }
        if let Some(v) = patch.jitter_auto {
            ui.jitter_auto = v
        }
        if let Some(v) = patch.jitter_packets {
            // (as high as the automatic size goes: "+" on a buffer the automatic sizing had
            // set past 12 packets made it smaller)
            ui.jitter_packets = v.clamp(1, session::MAX_TARGET_PACKETS as u32)
        }
        Session::apply_peer(p);
    }
    s.update_jitter_targets();
    let _ = app.emit("stats", json!({ "peers": s.views() }));
    Ok(())
}

#[tauri::command]
pub async fn set_self(app: AppHandle, patch: SelfPatch) -> Result<(), String> {
    let state = app.state::<AppState>();
    let ui = {
        let mut g = state.self_ui.lock().unwrap();
        if let Some(v) = patch.gain {
            g.gain_db = v.clamp(-24.0, 24.0)
        }
        // (what is sent is not made louder by its fader: over 0 dB it would break up, and the
        // input's gain is for that)
        if let Some(v) = patch.level {
            g.level_db = v.clamp(FADER_MIN_DB, 0.0)
        }
        if let Some(v) = patch.muted {
            g.muted = v
        }
        if let Some(v) = patch.monitor {
            g.monitor = v
        }
        if let Some(v) = patch.monitor_db {
            g.monitor_db = v.clamp(FADER_MIN_DB, FADER_MAX_DB)
        }
        if let Some(v) = patch.own {
            g.own = v
        }
        if let Some(v) = patch.rec {
            g.rec = v
        }
        g.clone()
    };
    if let Some(s) = state.session.lock().await.as_ref() {
        s.apply_self(&ui);
    }
    Ok(())
}

#[tauri::command]
pub async fn set_master(app: AppHandle, db: f32) -> Result<(), String> {
    let state = app.state::<AppState>();
    let ui = {
        let mut g = state.self_ui.lock().unwrap();
        g.master_db = db.clamp(FADER_MIN_DB, FADER_MAX_DB);
        g.clone()
    };
    if let Some(s) = state.session.lock().await.as_ref() {
        s.apply_self(&ui);
    }
    Ok(())
}

#[tauri::command]
pub async fn set_metronome(
    app: AppHandle,
    on: bool,
    bpm: f32,
    beats: Option<u8>,
    count_in: Option<u8>,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut guard = state.session.lock().await;
    let s = guard.as_mut().ok_or("not in a room")?;
    // the host sets the start on its clock and tells everyone (us included, via an event)
    s.request_metronome(&app, on, bpm, beats.unwrap_or(4), count_in.unwrap_or(0));
    Ok(())
}

/// The meters since they were last asked for: the room's, else the settings screen's (its
/// device open outside a room), else nothing.
///
/// Asked for by the page, about 30 times a second while it shows them, instead of sent to
/// it: an event is a script run in the page, and WebView2 kept something of each one (in a
/// room the page grew by some 30 KB a second, about 100 MB an hour). An answer to a command
/// is not a script. A page that cannot be seen does not ask.
///
/// Never waits: with the room or the device busy (a tick of theirs, a device reopening)
/// there is nothing this time, and the peaks stay for the next.
#[tauri::command]
pub fn take_levels(state: State<'_, AppState>) -> Option<Value> {
    if let Ok(guard) = state.session.try_lock() {
        if let Some(s) = guard.as_ref() {
            return Some(s.levels());
        }
    } else {
        return None;
    }
    let guard = state.preview.try_lock().ok()?;
    let e = &guard.as_ref()?.engine;
    let inputs = e.input_meters.take(e.info.input_channels as usize);
    Some(
        json!({ "self": e.self_meter.take(), "master": e.master_meter.take(), "peers": {}, "inputs": inputs }),
    )
}

/// Host: turn the code on/off, change the room size, or switch to a new code.
#[tauri::command]
pub async fn set_room(
    app: AppHandle,
    open: Option<bool>,
    max_peers: Option<u8>,
    new_code: Option<bool>,
) -> Result<(), String> {
    crate::gate::configure(app, open, max_peers, new_code.unwrap_or(false)).await
}

/// The page is in the room (it has the answer to `create_room` or `join_room`, and its
/// screen is the room's): tell it the room as it is now, as a `room` event. The page sets
/// its list of people by it.
///
/// An answer and the events travel to the page on their own ways, in no order between
/// them, and an event of a room the page is not in yet is nothing to it. Someone
/// introduced while the answer was on its way (two people coming in at the same moment;
/// everyone coming back after a room was lost) was heard and had no card, for as long as
/// the room lasted; someone gone in that moment kept one. Events among themselves do
/// arrive in order, and this one is sent with the room held: whatever happened before it
/// is in it, whatever happens after it follows it. `session`: only that room.
#[tauri::command]
pub async fn room_now(app: AppHandle, session: Option<u64>) {
    let state = app.state::<AppState>();
    let room = state.session.lock().await;
    if let Some(s) = room.as_ref().filter(|s| is_it(s, session)) {
        let _ = app.emit("room", s.room_view());
    }
}

#[tauri::command]
pub async fn send_chat(app: AppHandle, text: String) -> Result<(), String> {
    let state = app.state::<AppState>();
    let guard = state.session.lock().await;
    let s = guard.as_ref().ok_or("not in a room")?;
    s.send_chat(&text); // peer to peer, encrypted; the server never sees chat
    Ok(())
}

/// Rooms open on our network (same public address and subnet), for the home screen.
#[tauri::command]
pub async fn nearby_rooms(
    state: State<'_, AppState>,
) -> Result<Vec<gachi_proto::signal::NearbyRoom>, String> {
    use gachi_proto::signal::FromWorker;
    let server = state.settings.lock().unwrap().server.clone();
    let lan = session::lan_prefix();
    // (no router to recognise each other by: nothing is nearby)
    let Some(gw) = gachi_net::router_key() else {
        return Ok(Vec::new());
    };
    let url = crate::signal::Endpoint::parse(&server).nearby_url(lan.as_deref(), Some(&gw));
    let (_tx, mut rx) = crate::signal::connect(&url).await?;
    match tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await {
        Ok(Some(FromWorker::Nearby { rooms })) => Ok(rooms),
        Ok(Some(FromWorker::Error { kind, message })) => {
            Err(crate::refusal::localize(kind, &message))
        }
        _ => Err(gachi_lang::tr!("app.no_answer_server")),
    }
}
