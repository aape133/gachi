//! Getting into a room: opening the device and the socket, creating or joining, and the
//! tasks that keep running while in it.

use super::*;

pub(super) fn stun_servers() -> Vec<String> {
    match std::env::var("GACHI_STUN") {
        Ok(v) => v
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Err(_) => gachi_net::stun::DEFAULT_SERVERS
            .iter()
            .map(|s| s.to_string())
            .collect(),
    }
}

/// Gets us into a room: gathers our addresses, then either opens a new code (create) or
/// asks the host through the connection server (join), then opens UDP + audio and starts
/// punching to everyone. Emits `connect-step` events for the UI, with the page's number
/// for the request (`req`): the steps of an older one, still under way, are not this one's.
pub async fn start(
    app: AppHandle,
    intent: Intent,
    gen: u64,
    req: Option<u64>,
) -> Result<RoomView, String> {
    let state = app.state::<AppState>();
    let settings = state.settings.lock().unwrap().clone();
    let self_ui = state.self_ui.lock().unwrap().clone();
    let step = |id: &str, st: &str, detail: String| {
        let _ = app.emit(
            "connect-step",
            json!({ "id": id, "state": st, "detail": detail, "req": req }),
        );
    };
    let cancelled = || state.join_gen.load(Ordering::SeqCst) != gen;
    if state.updating.load(Ordering::SeqCst) {
        return Err(gachi_lang::tr!("update.installing_now"));
    }

    // from here until this returns the audio device is ours to open: said before the
    // preview is closed, so that whoever would open one after that sees it
    struct Entering<'a>(&'a std::sync::atomic::AtomicU32);
    impl Drop for Entering<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    state.starting.fetch_add(1, Ordering::SeqCst);
    let _entering = Entering(&state.starting);

    // (a reopen of the old room's device under way: wait it out, so that it is not still
    // opening the driver when we do)
    let _device = state.device_gate.lock().await;
    // (cancelled, or taken over by a newer request, meanwhile: the room there is now, which
    // may be that newer one's, is not ours to let go. Two asked for at once reach the gate
    // in either order: the older one, coming second, let go of the newer one's room)
    if cancelled() {
        return Err(cancel_err());
    }
    // one session at a time, and the settings screen's preview must release the device
    let old = state.session.lock().await.take();
    drop(old);
    crate::commands::close_preview(state.preview.lock().await.take());
    // the cipher, as the settings have it now, for as long as this room lasts (no room of
    // ours is left: what we tell a room of us and what we pick by stay the same in one)
    gachi_net::crypto::set_software_only(settings.cipher == "software");

    // 1. our addresses (STUN) and keys, then the connection server
    step("signal", "doing", String::new());
    let t = Instant::now();
    let endpoint = signal::Endpoint::parse(&settings.server);
    if endpoint.insecure_remote() {
        notice(&app, gachi_lang::tr!("room.connection_server_not"));
    }
    let (gathered, my_link) = gather(&app, &settings, &cancelled).await?;
    if cancelled() {
        return Err(cancel_err());
    }
    let profile = settings.profile();
    let candidates_n = gathered.candidates.len();
    let mut gathered = Some(gathered);

    let (me, room_state, peers, gate, media) = match &intent {
        Intent::Create {
            name,
            max_peers,
            password,
        } => {
            let gathered = gathered.take().expect("gathered once");
            let (room_state, gate, media) = create_room(
                &app,
                &settings,
                (name, *max_peers, password),
                gathered,
                &step,
                &cancelled,
            )
            .await?;
            (1, room_state, Vec::new(), Some(gate), Some(media))
        }
        Intent::Join { code, password } => {
            let gathered = gathered.as_ref().expect("not taken on join");
            let back = state
                .seat
                .lock()
                .unwrap()
                .as_ref()
                .filter(|(c, _)| c == code)
                .map(|(_, t)| *t);
            let (me, room_state, peers) = join_room(
                &endpoint,
                (code, password, back),
                gathered,
                &profile,
                &cancelled,
            )
            .await?;
            // let in: should we not get through, or drop out later, this is who comes back
            remember_seat(&app, code, gathered.token);
            (me, room_state, peers, None, None)
        }
    };
    if cancelled() {
        return Err(cancel_err());
    }
    step("signal", "done", format!("{} ms", t.elapsed().as_millis()));

    // 2. UDP and audio (a new room opened them already, while waiting for its code)
    let (net, engine) = match media {
        Some(m) => m,
        None => tokio::task::block_in_place(|| {
            open_media(
                &step,
                gathered.take().expect("gathered once"),
                me,
                (&settings, &self_ui),
                candidates_n,
                peers.len(),
            )
        })?,
    };
    if let Some(n) = device_note(&settings, &engine.info) {
        notice(&app, n);
    }

    let created = matches!(intent, Intent::Create { .. });
    let mut session = new_session(
        (net, engine),
        gate,
        room_state,
        me,
        created,
        &settings,
        my_link,
    );
    session.sync_lobby();
    session.apply_self(&self_ui);
    for p in peers {
        session.add_peer(p);
    }
    // host = lowest id (the creator, or whoever has been here longest)
    session.is_host = session.host_id() == session.me;
    let host = session.host_id();
    for (&id, p) in session.peers.iter_mut() {
        p.info.is_host = id == host;
    }

    // 3. hole punching toward everyone already in the room
    punch(&app, &mut session, &step, &cancelled).await?;

    // 4. first RTT samples
    step("measure", "doing", String::new());
    if !session.peers.is_empty() {
        tokio::time::sleep(Duration::from_millis(600)).await;
    }
    step("measure", "done", first_delays(&session.views()));
    if cancelled() {
        return Err(cancel_err());
    }

    let view = session.room_view();
    // (the room is put in place with its lock held while its ticker is started: the ticker
    // ends when it finds no room, and started first it could look before the room was there
    // and leave a room that never hears of anybody)
    let mut place = state.session.lock().await;
    // (cancelled, or another room asked for, while that lock was waited for: the room is
    // let go here, not put in place for a page that no longer waits for it)
    if cancelled() {
        drop(place);
        let _ = tauri::async_runtime::spawn_blocking(move || drop(session)).await;
        return Err(cancel_err());
    }
    session
        .tasks
        .push(tauri::async_runtime::spawn(ticker(app.clone())));
    // the code's connection is this room's from here (see `Gate::serve_for`)
    let id = session.id;
    if let Some(g) = session.gate.as_mut() {
        g.serve_for(id);
    }
    *place = Some(session);
    drop(place);
    Ok(view)
}

fn cancel_err() -> String {
    "cancelled".to_string()
}

/// Step 1 of getting in: our addresses (STUN) and keys, on the port the settings fix or on
/// any; and what kind of link we are on.
async fn gather(
    app: &AppHandle,
    settings: &Settings,
    cancelled: &impl Fn() -> bool,
) -> Result<(Gathered, Link), String> {
    let servers = stun_servers();
    // the port the user forwarded on the router (settings), if any
    let wanted = settings
        .fixed_port
        .then_some(settings.port)
        .filter(|p| *p >= 1024);
    // the network adapters unticked in the settings: not connected through
    let off = settings.adapters_off.clone();
    let gathering = tauri::async_runtime::spawn_blocking(move || {
        let gather = |port| Gathered::gather_with(&servers, port, &off);
        let (g, taken) = match wanted {
            Some(port) => match gather(port) {
                Ok(g) => (g, None),
                // not to be had (see `fixed_port_notice`): any port this time, rather
                // than no room
                Err(e) => {
                    tracing::warn!(port, "the fixed port cannot be used: {e}");
                    (gather(0)?, Some((port, e.kind())))
                }
            },
            None => (gather(0)?, None),
        };
        Ok::<_, std::io::Error>((g, link::detect(&off), taken))
    });
    let (gathered, my_link, port_taken) = unless_cancelled(gathering, cancelled)
        .await?
        .map_err(|e| e.to_string())?
        .map_err(|e| gachi_lang::tr!("room.cant_open_network", e))?;
    if let Some((port, why)) = port_taken {
        notice(app, fixed_port_notice(port, why));
    }
    Ok((gathered, my_link))
}

/// What the user is told when the fixed port could not be had and the room is entered on
/// another one: by why the system refused it. In use (another program has it, or another
/// gachi on this PC), not allowed (on Windows: the number lies in a range the system keeps
/// for something else, a virtual machine's network for one, and no program has it), or
/// anything else. It used to say "another program" for all of them, and in the second
/// there is none to look for.
pub(super) fn fixed_port_notice(port: u16, why: std::io::ErrorKind) -> String {
    use std::io::ErrorKind;
    match why {
        ErrorKind::AddrInUse => gachi_lang::tr!("room.another_program_using", port),
        ErrorKind::PermissionDenied => gachi_lang::tr!("room.fixed_port_reserved", port),
        _ => gachi_lang::tr!("room.fixed_port_failed", port),
    }
}

/// A new room: asks the connection server for a code and, while that request travels,
/// opens UDP and audio. Gives the room as it starts out, the connection kept to the server,
/// and the network and engine opened.
async fn create_room(
    app: &AppHandle,
    settings: &Settings,
    (name, max_peers, password): (&str, u8, &Option<String>),
    gathered: Gathered,
    step: &impl Fn(&str, &str, String),
    cancelled: &impl Fn() -> bool,
) -> Result<(RoomState, gate::Gate, (Net, Engine)), String> {
    let candidates_n = gathered.candidates.len();
    let max = max_peers.clamp(2, gachi_proto::signal::ROOM_MAX);
    // the code request travels to a far server: open UDP and audio meanwhile
    let code_task = {
        let (app, server) = (app.clone(), settings.server.clone());
        let locked = password.is_some();
        tauri::async_runtime::spawn(async move {
            gate::open(&app, &server, None, None, max, 1, locked).await
        })
    };
    // (waits on the driver, for seconds with some: the runtime is told, so that its
    // other tasks are not held up on this thread meanwhile)
    let ui = app.state::<AppState>().self_ui.lock().unwrap().clone();
    let media = tokio::task::block_in_place(|| {
        open_media(step, gathered, 1, (settings, &ui), candidates_n, 0)
    });
    let o = match unless_cancelled(code_task, cancelled).await {
        Ok(done) => done.map_err(|e| e.to_string())?.map_err(|(_, e)| e)?,
        // the code may still open after this; nobody holds it, it is never listed
        // nearby, and the server forgets it after its grace period
        Err(e) => return Err(e),
    };
    let media = media?;
    let room_state = RoomState {
        banned: Vec::new(),
        code: o.code.clone(),
        name: clip_room_name(name),
        open: true,
        max_peers: max,
        password: password.clone(),
        host_key: Some(o.host_key.clone()),
        next_id: 2,
        age_ms: None,
    };
    Ok((room_state, o.gate, media))
}

/// The room we were let into (`code`) and our `token` in it, for when we come back in
/// (see `JoinRequest::back`).
pub(super) fn remember_seat(app: &AppHandle, code: &str, token: u32) {
    let code = gachi_proto::code::normalize(code).unwrap_or_else(|| code.to_string());
    *app.state::<AppState>().seat.lock().unwrap() = Some((code, token));
}

/// Joining: asks the host, through the connection server, to let us in (the request sealed
/// to the host's key, the password inside the key). Gives our id, the room as the host
/// describes it, and everyone in it. `back`: the token we had in this room, coming back in
/// (see `JoinRequest::back`).
async fn join_room(
    endpoint: &signal::Endpoint,
    (code, password, back): (&str, &Option<String>, Option<u32>),
    gathered: &Gathered,
    profile: &Profile,
    cancelled: &impl Fn() -> bool,
) -> Result<(PeerId, RoomState, Vec<PeerInfo>), String> {
    let url = endpoint.join_url(code);
    // (what is worth another try in a moment, for the page: see `ERR_TEMPORARY`)
    let for_now = |message: String| format!("{ERR_TEMPORARY}{message}");
    let (tx, mut rx) = unless_cancelled(signal::connect(&url), cancelled)
        .await?
        .map_err(|e| for_now(gachi_lang::tr!("room.cant_reach_connection", e)))?;
    let refused = |kind: ErrorKind, message: String| match kind {
        ErrorKind::PasswordRequired => ERR_PASSWORD_REQUIRED.to_string(),
        ErrorKind::WrongPassword => ERR_WRONG_PASSWORD.to_string(),
        ErrorKind::NotFound => format!(
            "{ERR_NOT_FOUND}{}",
            crate::refusal::localize(kind, &message)
        ),
        ErrorKind::RateLimited | ErrorKind::Timeout => {
            for_now(crate::refusal::localize(kind, &message))
        }
        // coming back: the seat that fills the room may be the one we left, which the host
        // lets go of within seconds (one on an older version does not know us by `back`,
        // nor does the connection server's count until the host has seen us go silent)
        ErrorKind::Full if back.is_some() => for_now(crate::refusal::localize(kind, &message)),
        _ => crate::refusal::localize(kind, &message),
    };
    // first the host's join key (and whether the room has a password)
    let (host_key, host_kem, locked) = match unless_cancelled(
        tokio::time::timeout(Duration::from_secs(10), rx.recv()),
        cancelled,
    )
    .await?
    {
        Ok(Some(FromWorker::Host {
            join_key,
            join_kem,
            locked,
        })) => {
            let key = gachi_proto::key_from_hex(&join_key).ok_or_else(host_key_bad)?;
            // (the host's ML-KEM key, from 0.11 on: see `joinseal`)
            let kem = match join_kem {
                Some(k) => Some(gachi_proto::from_hex(&k).ok_or_else(host_key_bad)?),
                None => None,
            };
            (key, kem, locked)
        }
        Ok(Some(FromWorker::Error { kind, message })) => return Err(refused(kind, message)),
        Ok(_) => return Err(for_now(server_gone())),
        Err(_) => {
            return Err(for_now(gachi_lang::tr!(
                "room.connection_server_not_answering"
            )))
        }
    };
    let password = match (locked, password) {
        (true, None) => return Err(ERR_PASSWORD_REQUIRED.into()),
        (true, Some(p)) => Some(p.clone()),
        (false, _) => None,
    };
    let join = JoinRequest {
        profile: profile.clone(),
        candidates: gathered.candidates.clone(),
        token: gathered.token,
        key: gathered.public_key,
        aes: gachi_net::crypto::aes_offered(),
        seats: gachi_proto::signal::ROOM_MAX,
        nat: Some(crate::diagnose::nat_kind(gathered.mapping, gathered.public)),
        back,
    };
    let sealed_with_kem = host_kem.is_some();
    let (sealed, answer_key) =
        seal_join(join, code.to_string(), password, host_key, host_kem).await?;
    let _ = tx.send(ToWorker::Join { join: sealed });
    let welcome = match unless_cancelled(
        tokio::time::timeout(Duration::from_secs(15), rx.recv()),
        cancelled,
    )
    .await?
    {
        Ok(Some(FromWorker::Welcome { welcome })) => welcome,
        Ok(Some(FromWorker::Error { kind, message })) => return Err(refused(kind, message)),
        Ok(_) => return Err(for_now(server_gone())),
        Err(_) => return Err(for_now(gachi_lang::tr!("room.host_not_answering"))),
    };
    drop(tx); // done with the connection server
              // only the host (who knows the password, if there is one) could seal this
    let welcome: Welcome = gachi_proto::from_hex(&welcome.sealed)
        .and_then(|b| answer_key.open(&b))
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(|| gachi_lang::tr!("room.couldnt_verify_hosts"))?;
    if welcome.kem && !sealed_with_kem {
        tracing::warn!("the connection server did not pass on the host's ML-KEM join key: the join request was sealed with X25519 alone");
    }
    Ok((welcome.you, joined_room(&welcome.room, code), welcome.peers))
}

/// The room as a newcomer has it from the host's welcome, until the host's first word of
/// its state. Nothing in it is taken as it comes: the name is cut to its length, the size
/// kept to what a room can be, and the code has to be a code. The code is shown on the
/// page, goes into the invite link and names the recordings' folder, and a host running
/// something else than this app could put anything there (markup, a path, text that is
/// cut in the middle of a character). The host may have made a new code since the one we
/// `came_by`: its code if it is one, else ours.
pub(super) fn joined_room(room: &RoomInfo, came_by: &str) -> RoomState {
    use gachi_proto::code::normalize;
    RoomState {
        banned: Vec::new(),
        code: normalize(&room.code)
            .or_else(|| normalize(came_by))
            .unwrap_or_default(),
        name: clip_room_name(&room.name),
        open: true,
        max_peers: room.max_peers.clamp(2, gachi_proto::signal::ROOM_MAX),
        password: None,
        host_key: None,
        next_id: 0,
        age_ms: None,
    }
}

/// Our join request sealed to the host's keys (the password goes into the key, never on the
/// wire), and the key the host's answer will be sealed with. Run off the async threads.
async fn seal_join(
    join: JoinRequest,
    code: String,
    password: Option<String>,
    host_key: [u8; 32],
    host_kem: Option<Vec<u8>>,
) -> Result<(SealedJoin, gachi_net::joinseal::OneKey), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let pw = password.map(|p| gachi_net::joinseal::password_key(&code, &p));
        let plain = serde_json::to_vec(&join).expect("JoinRequest serializes");
        let (eph, sealed, answer) =
            gachi_net::joinseal::seal_to(&host_key, host_kem.as_deref(), pw.as_ref(), &plain)?;
        let sj = SealedJoin {
            eph: gachi_proto::to_hex(&eph),
            pw: pw.is_some(),
            sealed: gachi_proto::to_hex(&sealed),
        };
        Some((sj, answer))
    })
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(host_key_bad)
}

/// The session as it is on entering: nobody else in it yet (see [`Session::add_peer`]).
fn new_session(
    (net, engine): (Net, Engine),
    gate: Option<gate::Gate>,
    room_state: RoomState,
    me: PeerId,
    created: bool,
    settings: &Settings,
    link: Link,
) -> Session {
    let sample_rate = engine.info.sample_rate;
    let buffer_size = engine.info.buffer_size.unwrap_or(settings.buffer_size);
    Session {
        own: engine.self_params.clone(),
        engine: Some(engine),
        my_candidates: net.candidates.clone(),
        net,
        gate,
        cut_off: false,
        same_port_told: false,
        rejoin_asked: false,
        room_state,
        me,
        is_host: created,
        started_at: now_ms(),
        peers: BTreeMap::new(),
        server: settings.server.clone(),
        my_profile: settings.profile(),
        link,
        link_seen: None,
        quiet_wifi: quiet_wifi(link),
        metronome: None,
        last_tempo: (120.0, 4),
        metronome_volume: settings.metronome_volume,
        rec_names: Arc::new(Mutex::new(HashMap::from([(
            SELF_TRACK,
            track_label(&settings.profile()),
        )]))),
        sample_rate,
        buffer_size,
        packet_frames: settings.packet_size,
        fallback_note: None,
        global_jitter: (settings.jitter_mode == "manual").then_some(settings.jitter_packets),
        jitter_worth: jitter_worth(settings),
        show_nearby: settings.show_nearby,
        adapters_off: settings.adapters_off.clone(),
        announced_in_ms: 0.0,
        safety: Arc::default(),
        cb_seen: (0, 0),
        told_seats: 1,
        gate_asks: 0,
        metro_shown: None,
        driver_hung: false,
        changed_in_row: 0,
        reopen_at: None,
        reopening: false,
        id: {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            NEXT.fetch_add(1, Ordering::Relaxed)
        },
        bad_tries: Vec::new(),
        code_since: created.then(Instant::now),
        kicked: Vec::new(),
        stat_log: statlog::StatLog::new(Instant::now()),
        tasks: Vec::new(),
    }
}

/// Step 3 of getting in: hole punching toward everyone already in the room, for as long as
/// the punch timeout at most.
async fn punch(
    app: &AppHandle,
    session: &mut Session,
    step: &impl Fn(&str, &str, String),
    cancelled: &impl Fn() -> bool,
) -> Result<(), String> {
    step("punch", "doing", String::new());
    let deadline = Instant::now() + NetConfig::DEFAULT_PUNCH_TIMEOUT + Duration::from_millis(500);
    while !session.all_connected() && Instant::now() < deadline {
        session.poll_net_events(app);
        if cancelled() {
            return Err(cancel_err());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let direct = session.peers.values().filter(|p| p.route.is_some()).count();
    // no path to the host (through whom the room's state comes), or to nobody at all: the
    // room would be joined in name only, and after a while (`NEVER_CAME`) the others would
    // be taken off our list, leaving us alone in it as its host. Not in, then; why, and
    // worth another try later (the punching is over: see `NetConfig::punch_timeout`)
    let unreached = session
        .peers
        .iter()
        .find(|(_, p)| p.info.is_host && p.route.is_none())
        .or_else(|| session.peers.iter().next().filter(|_| direct == 0))
        .map(|(&id, _)| id);
    if let Some(id) = unreached {
        let why = session
            .why_no_path(id)
            .unwrap_or_else(|| gachi_lang::tr!("room.host_not_answering"));
        return Err(format!("{ERR_TEMPORARY}{why}"));
    }
    let detail = if session.peers.is_empty() {
        gachi_lang::tr!("room.waiting")
    } else {
        let n = session.peers.len();
        gachi_lang::tr!("room.direct_n_direct", direct, n)
    };
    step("punch", "done", detail);
    Ok(())
}

/// The average of the first delays measured, for the last step ("-" with nobody there).
fn first_delays(views: &[PeerView]) -> String {
    if views.is_empty() {
        return "-".into();
    }
    let avg = views.iter().map(|v| v.total).sum::<f32>() / views.len() as f32;
    gachi_lang::tr!("room.average_avg_ms", avg = format!("{avg:.1}"))
}

/// ~2 Hz stats (immediately when a peer connects). (The meters are asked for by the page:
/// see `commands::take_levels`.)
pub(super) async fn ticker(app: AppHandle) {
    let mut iv = tokio::time::interval(Duration::from_millis(33));
    // held up for a while (reopening a device takes a second, the PC slept): go on from now.
    // Making up for every tick missed sent the meters dozens of times in a row, and after a
    // sleep thousands of times
    iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut n: u32 = 0;
    loop {
        iv.tick().await;
        n = n.wrapping_add(1);
        let state = app.state::<AppState>();
        let mut guard = state.session.lock().await;
        let Some(s) = guard.as_mut() else { return };
        let changed = s.poll_net_events(&app) | s.drop_silent_peers(&app) | s.close_old_code(&app);
        if let Some(e) = s.engine.as_mut() {
            e.collect_garbage();
        }
        if n.is_multiple_of(60) {
            // the figures: taken every 2 s, in the log as a summary every 5 minutes and at
            // once when something is heard; every 2 s in full when the full log is on (see
            // `statlog`)
            s.take_stats(crate::settings::VERBOSE_LOG.load(Ordering::Relaxed));
            // (asks the driver, which may wait on it. A reopen is a task of its own: the
            // session is let go while the driver closes and opens)
            if let Some(changed) = tokio::task::block_in_place(|| s.check_audio(&app)) {
                tauri::async_runtime::spawn(reopen_after_check(app.clone(), changed));
            }
            // (asks Windows for its network cards: a few ms)
            tokio::task::block_in_place(|| {
                s.recheck_link();
                s.refresh_adapters_off();
            });
            s.send_link_reports();
            // the device's real buffer is known once its callbacks ran: tell the room
            // (not always what was asked for)
            let now_ms = s.my_audio().input_ms;
            if (now_ms - s.announced_in_ms).abs() > 0.05 {
                s.announced_in_ms = now_ms;
                s.announce_status();
            }
        }
        if s.safety_code_ready() {
            let _ = app.emit("room", s.room_view());
        }
        if n.is_multiple_of(15) {
            if let Some(r) = tokio::task::block_in_place(|| s.recording_failed()) {
                let _ = app.emit("recording", crate::commands::recording_event(r, s.id()));
            }
        }
        if changed || n.is_multiple_of(15) {
            s.update_jitter_targets();
            // clock offsets to the host get better over the first seconds, and move on
            // with drift and new paths: follow them
            s.follow_metronome(&app);
            let _ = app.emit(
                "stats",
                json!({
                    "peers": s.views(),
                    "localMs": s.local_ms(),
                    "latency": s.engine.as_ref().map(|e| {
                        let (i, o, reported) = e.device_latency_ms();
                        json!({ "inMs": i, "outMs": o, "reported": reported })
                    }),
                    "bufferFrames": s.real_buffers().0.max(s.real_buffers().1),
                    "packetFrames": s.my_packet_frames(),
                    "sampleRate": s.sample_rate,
                    "plugin": s.engine.as_ref().and_then(|e| e.plugin_connected()),
                    "pluginWaiting": s.engine.as_ref().is_some_and(|e| e.plugin_waiting()),
                    "feedback": s.engine.as_ref().is_some_and(|e| e.feedback()),
                }),
            );
        }
    }
}

/// Opens our UDP socket (as peer `me`) and the audio device (with our mute and gain on it
/// from the start: `ui`).
pub(super) fn open_media(
    step: &impl Fn(&str, &str, String),
    gathered: Gathered,
    me: PeerId,
    (settings, ui): (&Settings, &SelfUi),
    candidates_n: usize,
    members: usize,
) -> Result<(Net, Engine), String> {
    step("exchange", "doing", String::new());
    let net_cfg = NetConfig {
        my_id: me,
        sample_rate: settings.sample_rate,
        packet_frames: settings.packet_size,
        format: sample_format(settings),
        punch_timeout: NetConfig::DEFAULT_PUNCH_TIMEOUT,
        upnp: settings.upnp,
        peer_timeout: NetConfig::DEFAULT_PEER_TIMEOUT,
    };
    let net =
        Net::start(gathered, net_cfg).map_err(|e| gachi_lang::tr!("room.cant_open_network", e))?;
    step(
        "exchange",
        "done",
        gachi_lang::tr!("room.candidates_n_addresses", candidates_n, members),
    );
    let engine = start_engine(&net, settings, ui)?;
    Ok((net, engine))
}

/// Our private IPv4 network as "a.b.c" (the /24), for the nearby-rooms list.
pub fn lan_prefix() -> Option<String> {
    let std::net::IpAddr::V4(v4) = gachi_net::lan_ip_now()? else {
        return None;
    };
    let [a, b, c, _] = v4.octets();
    v4.is_private().then(|| format!("{a}.{b}.{c}"))
}
