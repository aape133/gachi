//! One room session: UDP transport + audio engine + the room itself (members, host,
//! metronome, code), and the background tasks that keep the UI updated.
//!
//! The connection server is only used to get in: the host keeps a connection to it while
//! the code is on (see `gate`), newcomers only until they are admitted. Everything else
//! (chat, introductions, metronome, room settings) goes peer to peer.

use crate::settings::Settings;
use crate::view::{Breakdown, ConnView, PeerUi, PeerView, RoomView, SelfUi};
use crate::{gate, link, signal, AppState};
use gachi_engine::{db_to_gain, DriverCheck, Engine, PeerHandle, RecordingResult, SELF_TRACK};
use gachi_net::crypto::{Cipher, PeerKey};
use gachi_net::{Gathered, Net, NetConfig, NetEvent};
use gachi_proto::audio::SampleFormat;
use gachi_proto::peer::{clip_chat, PeerMsg, RoomState};
use gachi_proto::signal::{
    Admission, AudioInfo, ErrorKind, FromWorker, JoinRequest, Link, PeerInfo, Profile, RoomInfo,
    SealedJoin, SealedWelcome, ToWorker, Welcome,
};
use gachi_proto::PeerId;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Emitter, Manager};

mod device;
mod messages;
mod metronome;
mod room;
mod start;
mod statlog;
#[cfg(test)]
mod tests;
mod tuning;
mod views;

pub use room::GateTicket;

pub use device::*;
pub use metronome::*;
pub use room::*;
pub use start::*;
pub(crate) use tuning::MAX_TARGET_PACKETS;
use tuning::*;

pub enum Intent {
    Create {
        name: String,
        max_peers: u8,
        password: Option<String>,
    },
    Join {
        code: String,
        password: Option<String>,
    },
}

/// `start` errors that the UI handles specially (it asks for the room password).
pub const ERR_PASSWORD_REQUIRED: &str = "password_required";

pub const ERR_WRONG_PASSWORD: &str = "wrong_password";

/// Marks a `start` error as one of the moment, not for good: the connection server or the
/// host out of reach, or asking to be tried again later. The page tries again after a while
/// when it is getting back into a room it dropped out of (`commands::join_room` takes the
/// mark off and gives the kind `temporary`).
pub const ERR_TEMPORARY: &str = "temporary\u{0}";

/// Marks a `start` error as "no such room" (closed, or its code turned off): kind
/// `not_found`.
pub const ERR_NOT_FOUND: &str = "not_found\u{0}";

pub struct PeerEntry {
    pub info: PeerInfo,
    /// which safety code it shows, once it has said (see `PeerMsg::Status`)
    pub safety: Option<u8>,
    pub handle: Option<PeerHandle>,
    pub ui: PeerUi,
    /// the peer's address once punching got through
    pub route: Option<SocketAddr>,
    /// when they were let into the room (as we heard of it)
    pub added: Instant,
    /// went silent (no goodbye); cleared when we hear from them again
    pub lost: bool,
    /// when it went silent
    pub lost_since: Option<Instant>,
    /// our own internet was down when it went silent
    pub lost_offline: bool,
    /// automatic jitter target in ms, held: rises at once, comes down slowly (see
    /// `hold_auto`). Kept in time, not packets: the peer's packet size can differ from ours
    /// and change while it plays.
    pub auto_ms: f32,
    pub raised_at: Instant,
    pub lowered_at: Instant,
    /// the packets the delay shown counts as waiting, while that is not the target (see
    /// `tuning::shown_waiting`)
    pub waiting: Option<f32>,
    /// the stream has been measured since it (re)started: the target followed the
    /// measurement directly once
    pub settled: bool,
    /// `PeerNetStats::restarts` we have seen (a new one means: settle again)
    pub restarts_seen: u32,
    /// we send this peer every packet twice (it reported loss), since when
    pub copies_since: Option<Instant>,
    /// with copies on: since when its reports have been clean
    pub clean_since: Option<Instant>,
    /// its loss figures we have told it (`PeerNetStats::loss_windows`): no report without
    /// a new one (see `Session::send_link_reports`)
    pub reported_loss: u32,
    /// the loss it reported when the copies were switched on (percent)
    pub copies_before: f32,
    /// reports in a row, with copies on, that were clearly worse than that
    pub copies_worse: u8,
    /// copies made it worse: not again before this
    pub copies_blocked: Option<Instant>,
    /// with copies on: how long its reports must be clean before they go off again
    pub copies_hold: Duration,
    /// when it last reported a little loss of our audio (see `COPIES_REPEAT_WITHIN`)
    pub last_loss: Option<Instant>,
    /// chat messages taken from it since when (see `CHAT_MAX`)
    pub chats: (Instant, u8),
}

/// The room metronome. `start_us` is beat 0 on `owner`'s clock (the host who set it);
/// `local_us` caches it converted to our clock, for when that host has left.
#[derive(Clone, Copy, Debug)]
pub struct Metro {
    bpm: f32,
    beats: u8,
    start_us: u64,
    owner: PeerId,
    local_us: Option<i64>,
    /// bars counted in from `start_us` before bar 1
    count_in: u8,
}

pub struct Session {
    // field order = drop order: stop audio before the socket it sends on
    /// `None` while restarting, or if the device could not be reopened
    pub engine: Option<Engine>,
    /// our own sound's controls (mute, gain, ...): one set for the room, handed to each
    /// engine it opens (see `Engine::start_shared`), so that they hold while it has none
    pub own: Arc<gachi_engine::SelfParams>,
    pub net: Net,
    /// host only, while the code is on: our connection to the connection server
    pub gate: Option<gate::Gate>,
    /// everyone went silent because *we* lost the internet (see `is_cut_off`). The room goes
    /// on without us: we do not become its host, do not touch its code, and ask the UI to
    /// join again (`rejoin_asked`: once).
    pub cut_off: bool,
    /// said in this room: someone behind our router uses the port we use (see
    /// `diagnose::shared_port_behind_one_router`)
    same_port_told: bool,
    rejoin_asked: bool,
    /// code, size, password, host key… (the host's word; shared in the room)
    pub room_state: RoomState,
    pub me: PeerId,
    /// host = the member with the lowest id (earliest to join); everyone works it out alike
    pub is_host: bool,
    pub started_at: u64,
    pub peers: BTreeMap<PeerId, PeerEntry>,
    /// connection server address (from the settings)
    pub server: String,
    my_profile: Profile,
    /// our addresses (they can grow, e.g. when the router maps a port)
    my_candidates: Vec<SocketAddr>,
    /// our link, as looked at every 2 s (see [`Session::recheck_link`])
    link: Link,
    /// a link seen once that differs from `link`: taken when the next look sees it too
    link_seen: Option<Link>,
    /// in a room over Wi-Fi: Windows' background scan off and streaming mode on, until the
    /// session ends or the link is no longer Wi-Fi (dropping it puts both back)
    quiet_wifi: Option<gachi_net::wifi::QuietWifi>,
    metronome: Option<Metro>,
    /// last tempo and beats, kept while the metronome is off (so turning it back on, or
    /// the screen after turning it off, keeps the user's tempo instead of 120)
    last_tempo: (f32, u8),
    /// click volume 0–100 (local setting)
    pub metronome_volume: f32,
    /// track names for recordings (id → name; [`SELF_TRACK`] is me)
    rec_names: Arc<Mutex<HashMap<PeerId, String>>>,
    sample_rate: u32,
    buffer_size: u32,
    packet_frames: u16,
    /// why we are not sending what the settings asked for (shown after a restart)
    fallback_note: Option<String>,
    global_jitter: Option<u32>,
    /// what a bad moment per 30 s is worth in delay (ms): the automatic jitter buffer's
    /// leaning, from the settings (see `gachi_net::buffer_level`)
    jitter_worth: f32,
    /// host: list the room for people on the same network (settings: showNearby)
    pub show_nearby: bool,
    /// the network adapters not connected through (settings: adaptersOff)
    adapters_off: Vec<String>,
    /// the input buffer (ms) we last told the room
    announced_in_ms: f32,
    /// audio callback counts at the last health check (to notice a stalled device)
    cb_seen: (u32, u32),
    /// host: the members last told to the connection server (see `Session::seated_count`)
    told_seats: u8,
    /// host: requests for the code's connection made so far (see `Session::ask_gate`)
    gate_asks: u64,
    /// beat 0 of the metronome on our clock as the screen last had it (see
    /// `Session::follow_metronome`)
    metro_shown: Option<i64>,
    /// the ASIO driver stopped answering (told the user once)
    driver_hung: bool,
    /// driver checks in a row that said "changed" (each followed by a reopen)
    changed_in_row: u8,
    /// when we last tried to reopen a broken device
    reopen_at: Option<Instant>,
    /// the device is being reopened (see [`reopen`]): no engine meanwhile, and no second
    /// reopen asked for
    reopening: bool,
    /// which session this is (a reopen that comes back to another one drops its engine;
    /// the page lets go of a room by it: see `RoomView::session`)
    id: u64,
    /// host: recent join attempts with a wrong password (limits guessing)
    bad_tries: Vec<Instant>,
    /// host: since when the code has been on (see `CODE_OPEN_FOR`)
    pub code_since: Option<Instant>,
    /// host: members just put out, still here for a moment so the message reaches them
    kicked: Vec<(PeerId, Instant)>,
    /// the room's safety code as last made (see `Session::safety_code`)
    safety: Arc<std::sync::Mutex<SafetyCode>>,
    /// the figures since the log's last summary of them (see `statlog`)
    stat_log: statlog::StatLog,
    tasks: Vec<JoinHandle<()>>,
}

/// The safety code of one set of members: made on a thread of its own (it is slow on
/// purpose), `None` until it is there.
#[derive(Default)]
struct SafetyCode {
    members: Vec<(PeerId, [u8; 32])>,
    code: Option<String>,
    /// made since the room was last told
    fresh: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        // the net layer says bye to everyone. A host with others still here leaves the code
        // to the server, which keeps it ~30 s for the next host; a host leaving an empty room
        // closes it, so it does not linger on the nearby list or take join requests
        if let Some(g) = self.gate.take() {
            if leaving_closes_code(self.is_host, self.peers.len()) {
                g.send(ToWorker::Close); // queued: the writer sends it before closing the socket
            }
        }
        // the figures since the last summary, before the room is gone
        if self.stat_log.any() {
            for line in self.stat_log.summary(Instant::now()) {
                tracing::info!(target: "gachi::summary", "{line} (left the room)");
            }
        }
        self.tasks.iter().for_each(|t| t.abort());
    }
}

/// Awaits `fut`, but gives up within ~0.1 s once the join is cancelled.
async fn unless_cancelled<F: std::future::Future>(
    fut: F,
    cancelled: &impl Fn() -> bool,
) -> Result<F::Output, String> {
    tokio::pin!(fut);
    loop {
        tokio::select! {
            out = &mut fut => return Ok(out),
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if cancelled() {
                    return Err("cancelled".to_string());
                }
            }
        }
    }
}

/// A peer's key as the net layer takes it (with its AES support), once the room told us.
fn peer_key(info: &PeerInfo) -> Option<PeerKey> {
    info.key.map(|public| PeerKey {
        public,
        aes: info.aes,
    })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A system message in the chat panel.
pub fn notice(app: &AppHandle, text: String) {
    let _ = app.emit("notice", json!({ "text": text }));
}

/// Why a sealed join request is not let in (see [`open_join`]).
#[derive(Debug, PartialEq)]
struct NotOpened {
    kind: ErrorKind,
    message: &'static str,
    /// a wrong password was given: counts towards the room's limit of wrong tries
    wrong_try: bool,
}

impl Session {
    /// One code for the whole room from everyone's public key (see `room_safety_code`).
    /// `None` until every member's key is known, and for the moment the code takes to make
    /// after the members changed (it is made on a thread of its own; the ticker tells the
    /// room when it is there, see `safety_code_ready`).
    pub fn safety_code(&self) -> Option<String> {
        let mut members = vec![(self.me, self.net.public_key)];
        for (&id, p) in &self.peers {
            members.push((id, p.info.key?));
        }
        members.sort_by_key(|m| m.0);
        let mut made = self.safety.lock().unwrap_or_else(|e| e.into_inner());
        if made.members != members {
            *made = SafetyCode {
                members: members.clone(),
                code: None,
                fresh: false,
            };
            let slot = self.safety.clone();
            let _ = std::thread::Builder::new()
                .name("gachi-safety".into())
                .spawn(move || {
                    let code = gachi_net::crypto::room_safety_code(&members);
                    let mut made = slot.lock().unwrap_or_else(|e| e.into_inner());
                    // (the members changed meanwhile: another thread is making theirs)
                    if made.members == members {
                        made.code = Some(code);
                        made.fresh = true;
                    }
                });
        }
        made.code.clone()
    }

    /// Whether a safety code has been made that the room has not been told of yet.
    fn safety_code_ready(&self) -> bool {
        let mut made = self.safety.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut made.fresh)
    }

    /// Members whose version shows another safety code (the versions up to 0.8): their
    /// screen cannot be compared with ours.
    fn safety_behind(&self) -> Vec<String> {
        self.peers
            .values()
            .filter(|p| {
                p.safety
                    .is_some_and(|v| v < gachi_net::crypto::SAFETY_VERSION)
            })
            .map(|p| p.info.profile.name.clone())
            .collect()
    }
}
