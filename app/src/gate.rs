//! The host's connection to the connection server (Cloudflare Worker): it keeps the room
//! code open and receives join requests, which the host answers.
//!
//! Only the host holds this connection, and only while the code is turned on. Everyone
//! else is done with the server once they are in. When the host leaves with the code on,
//! the next host takes the code over with the `host_key` shared inside the room.

use crate::session::notice;
use crate::signal::{self, Endpoint};
use crate::AppState;
use gachi_net::joinseal::{self, JoinKey};
use gachi_proto::signal::{ErrorKind, FromWorker, ToWorker};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::mpsc::UnboundedSender;

/// The key newcomers seal their join requests to while we host (memory only; new each
/// time the app starts).
pub static JOIN_KEY: LazyLock<JoinKey> = LazyLock::new(JoinKey::generate);

/// While alive, the code stays open. Dropping it closes the connection; the server then
/// keeps the code ~30 s for a takeover (say `close` first to end it right away).
pub struct Gate {
    tx: UnboundedSender<ToWorker>,
    task: JoinHandle<()>,
    /// which connection this is (see `serve`)
    id: u64,
    /// tells `serve` whose room it is, once it is put in one (see [`Gate::serve_for`])
    start: Option<tokio::sync::oneshot::Sender<u64>>,
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Gate {
    pub fn send(&self, msg: ToWorker) {
        let _ = self.tx.send(msg);
    }

    /// The connection is the room `session`'s from now on (it is put in it): what the
    /// server sends is taken from here. Until then it waits: a join request, a new key or
    /// "your code is taken" that came for a connection still being opened was taken for
    /// whatever room there was then.
    pub fn serve_for(&mut self, session: u64) {
        if let Some(start) = self.start.take() {
            let _ = start.send(session);
        }
    }
}

/// Whether a connection (`gate`) opened for the room `session` is still that room's: the
/// room is the one there now (`now`) and has it (`its`). One that is not was replaced (a
/// new code, the code turned off and on), or its room left for another: what it still
/// brings is not that room's.
pub(crate) fn serves(session: u64, gate: u64, now: u64, its: Option<u64>) -> bool {
    session == now && its == Some(gate)
}

/// See [`serves`].
fn still_serves(s: &crate::session::Session, session: u64, gate: u64) -> bool {
    serves(session, gate, s.id(), s.gate.as_ref().map(|g| g.id))
}

pub struct Opened {
    pub code: String,
    pub host_key: String,
    pub gate: Gate,
}

/// Opens a new code (`code: None`) or reopens / takes over one.
///
/// The connection to the server is made here, when a room needs it, and not before: one
/// kept ready on the home screen made opening a room ~1.5 s quicker, but every start of the
/// app then left a connection, and an object on the server, that most of the time nobody
/// used.
pub async fn open(
    app: &AppHandle,
    server: &str,
    code: Option<String>,
    host_key: Option<String>,
    max_peers: u8,
    members: u8,
    locked: bool,
) -> Result<Opened, (ErrorKind, String)> {
    // a new code is picked by the server at random, without looking whether a room has it
    // (looking would leave something behind for every code looked at). Should it be taken,
    // which takes luck, ask again
    let tries = if code.is_none() { 3 } else { 1 };
    let mut last = (ErrorKind::BadRequest, String::new());
    for _ in 0..tries {
        match open_once(
            app,
            server,
            code.clone(),
            host_key.clone(),
            max_peers,
            members,
            locked,
        )
        .await
        {
            Err((ErrorKind::CodeTaken, m)) => last = (ErrorKind::CodeTaken, m),
            r => return r,
        }
    }
    Err(last)
}

async fn open_once(
    app: &AppHandle,
    server: &str,
    code: Option<String>,
    host_key: Option<String>,
    max_peers: u8,
    members: u8,
    locked: bool,
) -> Result<Opened, (ErrorKind, String)> {
    let started = Instant::now();
    let hello = ToWorker::HostOpen {
        code: code.clone(),
        host_key,
        max_peers,
        members,
        join_key: gachi_proto::to_hex(&JOIN_KEY.public),
        join_kem: Some(gachi_proto::to_hex(JOIN_KEY.kem_public())),
        locked,
    };
    let url = Endpoint::parse(server).host_url(code.as_deref());
    let (tx, mut rx) = signal::connect(&url).await.map_err(|e| {
        (
            ErrorKind::BadRequest,
            gachi_lang::tr!("code.cant_reach_server", e),
        )
    })?;
    let _ = tx.send(hello);
    let (code, host_key) = match tokio::time::timeout(Duration::from_secs(8), rx.recv()).await {
        Ok(Some(FromWorker::Opened { code, host_key })) => (code, host_key),
        Ok(Some(FromWorker::Error { kind, message })) => {
            return Err((kind, crate::refusal::localize(kind, &message)))
        }
        Ok(_) => {
            return Err((
                ErrorKind::BadRequest,
                gachi_lang::tr!("code.lost_connection_server"),
            ))
        }
        Err(_) => return Err((ErrorKind::Timeout, gachi_lang::tr!("app.no_answer_server"))),
    };
    tracing::info!(
        ms = started.elapsed().as_millis() as u64,
        "room code opened"
    );
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (start, started) = tokio::sync::oneshot::channel();
    let task = tauri::async_runtime::spawn(serve(app.clone(), rx, id, started));
    Ok(Opened {
        code,
        host_key,
        gate: Gate {
            tx,
            task,
            id,
            start: Some(start),
        },
    })
}

/// Answers join requests until the connection ends; then tries to get the code back. Only
/// while the connection (`gate`) is the room's it was put in (see [`serves`]): from a
/// connection replaced, or one whose room was left for another, nothing changes the room
/// there now (its code, its key, who is let in) and it is not taken back.
async fn serve(
    app: AppHandle,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<FromWorker>,
    gate: u64,
    started: tokio::sync::oneshot::Receiver<u64>,
) {
    // (put in no room: the connection was let go before)
    let Ok(session) = started.await else { return };
    // the room password stretched into a key (slow: done once per code and password)
    let mut pw_cache: Option<((String, String), joinseal::PasswordKeys)> = None;
    while let Some(msg) = rx.recv().await {
        let state = app.state::<AppState>();
        if let FromWorker::JoinRequest { join, .. } = &msg {
            let room = {
                let guard = state.session.lock().await;
                let Some(s) = guard.as_ref().filter(|s| still_serves(s, session, gate)) else {
                    return;
                };
                s.room_state
                    .password
                    .clone()
                    .map(|p| (s.room_state.code.clone(), p))
            };
            if let (Some(room), true) = (room, join.pw) {
                if pw_cache.as_ref().is_none_or(|(r, _)| *r != room) {
                    let (code, pw) = room.clone();
                    let key = tauri::async_runtime::spawn_blocking(move || {
                        joinseal::PasswordKeys::of(&code, &pw)
                    })
                    .await;
                    if let Ok(key) = key {
                        pw_cache = Some((room, key));
                    }
                }
            }
        }
        let mut guard = state.session.lock().await;
        let Some(s) = guard.as_mut().filter(|s| still_serves(s, session, gate)) else {
            return;
        };
        match msg {
            FromWorker::JoinRequest { req, join } => {
                // only the key for this room's current code and password
                let room = s
                    .room_state
                    .password
                    .clone()
                    .map(|p| (s.room_state.code.clone(), p));
                let pw = pw_cache
                    .as_ref()
                    .filter(|(r, _)| Some(r) == room.as_ref())
                    .map(|(_, k)| k);
                let admission = s.admit_sealed(&app, &join, pw);
                if let Some(g) = &s.gate {
                    g.send(ToWorker::Admit { req, admission });
                }
            }
            FromWorker::Error { kind, message } => {
                tracing::warn!(?kind, "connection server: {message}");
                if kind == ErrorKind::CodeTaken {
                    // another device of ours took the code over (or it expired): stop here
                    s.gate = None;
                    notice(&app, message);
                    return;
                }
            }
            FromWorker::Rekeyed { host_key } => {
                // the room learns the code's new key (the member put out does not)
                if host_key.len() == 32 && host_key.bytes().all(|b| b.is_ascii_hexdigit()) {
                    s.room_state.host_key = Some(host_key);
                    s.broadcast_room_state();
                }
            }
            FromWorker::Opened { .. }
            | FromWorker::Welcome { .. }
            | FromWorker::Nearby { .. }
            | FromWorker::Host { .. } => {}
        }
    }
    // the connection dropped (network hiccup): take the code back while we still can
    let ours = {
        let state = app.state::<AppState>();
        let guard = state.session.lock().await;
        guard
            .as_ref()
            .is_some_and(|s| still_serves(s, session, gate))
    };
    if ours {
        tracing::warn!("connection server link lost");
        tauri::async_runtime::spawn(take_over(app.clone(), session, Some(gate)));
    }
}

/// We are the host of the room `session` and its code should be open, but we hold no
/// connection (`dropped`: the one that did dropped): open one with the room's `host_key`.
/// Retries for ~25 s (the server keeps the code 30 s). If the code is gone or taken, opens a
/// new one and tells the room. Not for another room than `session` (it was left meanwhile),
/// nor once the room has a connection again (the code turned off and on meanwhile).
pub fn take_over(
    app: AppHandle,
    session: u64,
    dropped: Option<u64>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    // boxed: open → serve → take_over → open would otherwise be an infinitely sized future
    Box::pin(take_over_inner(app, session, dropped))
}

/// Whether the room there now is still `session` (what is said about its code is not for
/// another one).
async fn same_room(app: &AppHandle, session: u64) -> bool {
    let state = app.state::<AppState>();
    let guard = state.session.lock().await;
    guard.as_ref().is_some_and(|s| s.id() == session)
}

async fn take_over_inner(app: AppHandle, session: u64, dropped: Option<u64>) {
    let state = app.state::<AppState>();
    let deadline = Instant::now() + Duration::from_secs(25);
    let mut wait = Duration::from_millis(300);
    loop {
        let (server, code, key, max, members, locked, ticket) = {
            let mut guard = state.session.lock().await;
            let Some(s) = guard.as_mut().filter(|s| s.id() == session) else {
                return;
            };
            // (cut off from the room: it has another host by now, and its code is theirs.
            // Reopening it here would take it away from them)
            if !s.is_host || !s.room_state.open || s.cut_off {
                return;
            }
            match &s.gate {
                // the connection that dropped: let it go
                Some(g) if Some(g.id) == dropped => s.gate = None,
                // the room has one again (the code turned off and on meanwhile)
                Some(_) => return,
                None => {}
            }
            let locked = s.room_state.password.is_some();
            (
                s.server.clone(),
                s.room_state.code.clone(),
                s.room_state.host_key.clone(),
                s.room_state.max_peers,
                s.seated_count(),
                locked,
                s.ask_gate(),
            )
        };
        match open(&app, &server, Some(code.clone()), key, max, members, locked).await {
            Ok(o) => {
                install(&app, o, ticket).await;
                return;
            }
            Err((ErrorKind::CodeTaken, _)) => {
                // the code expired and someone else has it now: a new code for this room
                match open(&app, &server, None, None, max, members, locked).await {
                    Ok(o) => {
                        let new = o.code.clone();
                        if install(&app, o, ticket).await {
                            let new = gachi_proto::code::display(&new);
                            notice(&app, gachi_lang::tr!("code.room_code_changed", new));
                        }
                    }
                    Err((_, e)) => {
                        if same_room(&app, session).await {
                            notice(&app, gachi_lang::tr!("code.couldnt_reopen_room", e));
                        }
                    }
                }
                return;
            }
            Err((_, e)) if Instant::now() > deadline => {
                if same_room(&app, session).await {
                    notice(&app, gachi_lang::tr!("code.couldnt_reopen_room_code", e));
                }
                return;
            }
            Err(_) => {
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(Duration::from_secs(4));
            }
        }
    }
}

/// Stores a freshly opened connection in the session and tells the room, if it is still
/// the one asked for by `ticket` (see `Session::ask_gate`); whether it was.
///
/// Opening takes a moment, and the room may have moved on meanwhile: left for another
/// (whose code, host or not, then became this one), its code turned off, opened anew, or
/// its host now someone else. Taken anyway, the answer put the old room's code into the
/// new one, or turned a code back on that the host had just turned off.
pub async fn install(app: &AppHandle, o: Opened, ticket: crate::session::GateTicket) -> bool {
    let state = app.state::<AppState>();
    let mut guard = state.session.lock().await;
    if !guard.as_ref().is_some_and(|s| s.wants_gate(ticket)) {
        tracing::info!("a room code's connection came after it was no longer wanted");
        // the code turned off meanwhile: off at the server too (a code still wanted by a
        // newer request, or a room left, is left to that request, or to whoever takes the
        // room over; the connection just ends)
        let off = guard
            .as_ref()
            .is_some_and(|s| s.is_host && !s.room_state.open && s.gate.is_none());
        drop(guard);
        if off {
            o.gate.send(ToWorker::Close);
            // (a moment for it to go out before the connection is dropped)
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        return false;
    }
    let Some(s) = guard.as_mut() else {
        return false;
    };
    s.room_state.code = o.code;
    s.room_state.host_key = Some(o.host_key);
    s.room_state.open = true;
    let mut gate = o.gate;
    gate.serve_for(s.id());
    s.gate = Some(gate);
    // (a code we took over from the last host counts from now, too)
    s.code_since = Some(Instant::now());
    s.broadcast_room_state();
    let _ = app.emit("room", s.room_view());
    true
}

/// Host: turn the code on/off, change the room size, or swap to a new code.
pub async fn configure(
    app: AppHandle,
    open_code: Option<bool>,
    max_peers: Option<u8>,
    new_code: bool,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    // apply what needs no network first
    let (server, code, key, max, members, want_open, reconnect, locked, ticket) = {
        let mut guard = state.session.lock().await;
        let s = guard
            .as_mut()
            .ok_or_else(|| gachi_lang::tr!("code.not_room"))?;
        if !s.is_host {
            return Err(gachi_lang::tr!("code.only_host_change"));
        }
        if let Some(n) = max_peers {
            // never below the people already here
            s.room_state.max_peers =
                n.clamp(s.member_count().max(2), s.room_cap().max(s.member_count()));
            if let Some(g) = &s.gate {
                g.send(ToWorker::Capacity {
                    max_peers: s.room_state.max_peers,
                    members: s.seated_count(),
                });
            }
        }
        let want_open = open_code.unwrap_or(s.room_state.open);
        let close_now = (!want_open || new_code) && s.gate.is_some();
        if close_now {
            if let Some(g) = s.gate.take() {
                g.send(ToWorker::Close); // forget the old code right away
            }
        }
        s.room_state.open = want_open && s.gate.is_some() && !new_code;
        // a code turned off is forgotten by the server, which takes the key it is reopened
        // with: that would be the old one, which members who have left since still have.
        // Without one, the server picks a new key
        if new_code || !want_open {
            s.room_state.host_key = None;
        }
        let reconnect = want_open && (s.gate.is_none());
        // (the code turned on, off or anew: what an earlier request still brings is not taken)
        let ticket = (open_code.is_some() || new_code).then(|| s.ask_gate());
        s.broadcast_room_state();
        let _ = app.emit("room", s.room_view());
        let code = (!new_code).then(|| s.room_state.code.clone());
        let locked = s.room_state.password.is_some();
        (
            s.server.clone(),
            code,
            s.room_state.host_key.clone(),
            s.room_state.max_peers,
            s.seated_count(),
            want_open,
            reconnect,
            locked,
            ticket,
        )
    };
    if !want_open || !reconnect {
        return Ok(());
    }
    let ticket = match ticket {
        Some(t) => t,
        None => match state.session.lock().await.as_mut() {
            Some(s) => s.ask_gate(),
            None => return Ok(()),
        },
    };
    match open(&app, &server, code, key, max, members, locked).await {
        Ok(o) => {
            install(&app, o, ticket).await;
            Ok(())
        }
        Err((ErrorKind::CodeTaken, _)) => {
            // our old code is in use elsewhere now: open with a new one
            let o = match open(&app, &server, None, None, max, members, locked).await {
                Ok(o) => o,
                Err((_, e)) => return failed(&app, ticket, e).await,
            };
            let new = o.code.clone();
            if install(&app, o, ticket).await {
                let new = gachi_proto::code::display(&new);
                notice(&app, gachi_lang::tr!("code.another_room_has", new));
            }
            Ok(())
        }
        Err((_, e)) => failed(&app, ticket, e).await,
    }
}

/// Opening the code failed: said (`Err`) if the request is still wanted. One no longer
/// wanted is not: the room may be another by now.
async fn failed(
    app: &AppHandle,
    ticket: crate::session::GateTicket,
    e: String,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let guard = state.session.lock().await;
    match guard.as_ref().is_some_and(|s| s.wants_gate(ticket)) {
        true => Err(e),
        false => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::serves;

    /// A connection is the room's it was put in, as long as that room is there and has it:
    /// not once it is replaced, nor in another room (whatever connection that one has).
    #[test]
    fn a_connection_serves_its_own_room_only() {
        assert!(serves(3, 7, 3, Some(7)));
        assert!(!serves(3, 7, 3, Some(8)), "replaced by a new code");
        assert!(!serves(3, 7, 3, None), "the code turned off");
        assert!(!serves(3, 7, 4, Some(7)), "another room");
        assert!(!serves(3, 7, 4, None));
    }
}
