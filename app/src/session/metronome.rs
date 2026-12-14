//! The room's metronome: the host sets it, everyone hears it on the same beat.

use super::*;

/// A time on our monotonic clock (`gachi_net::now_us`) as wall-clock time.
pub(super) fn mono_to_system(us: i64) -> SystemTime {
    // (a day at most either way: the time may come from a peer, and a wild one must not
    // overflow the clock arithmetic)
    const DAY_US: i64 = 86_400_000_000;
    let delta = us
        .saturating_sub(gachi_net::now_us() as i64)
        .clamp(-DAY_US, DAY_US);
    let now = SystemTime::now();
    if delta >= 0 {
        now + Duration::from_micros(delta as u64)
    } else {
        now - Duration::from_micros((-delta) as u64)
    }
}

/// Bars the metronome counts in at most.
pub(super) const MAX_COUNT_IN: u8 = 2;

/// Beat 0 is this far in the future when someone turns the metronome on, so every peer
/// has the message before the first click.
pub(super) const METRONOME_LEAD_US: u64 = 300_000;

/// Beat 0 at `local` on our clock (µs), moved on by whole bars to where our clock is not
/// negative (a message carries it unsigned), and the bars of count-in left after that. A
/// member who joined a metronome already going and then became host has its beat 0 before
/// its clock began: cut to 0, it moved every beat and bar of the room by the cut.
pub(super) fn bars_from_zero(local: i64, bpm: f32, beats: u8, count_in: u8) -> (u64, u8) {
    if local >= 0 {
        return (local as u64, count_in);
    }
    let bar = 60_000_000.0 / bpm.clamp(30.0, 300.0) as f64 * beats.max(1) as f64;
    let bars = (-local as f64 / bar).ceil();
    let start = (local as f64 + bars * bar).round().max(0.0) as u64;
    (start, count_in.saturating_sub(bars.min(255.0) as u8))
}

/// Volume slider (0–100) → click amplitude (perceptual-ish curve, 100 = 0.8).
pub fn metro_gain(volume: f32) -> f32 {
    let v = (volume / 100.0).clamp(0.0, 1.0);
    v * v * 0.8
}

impl Session {
    /// Turns the room metronome on/off (we are host): set it, apply it, tell everyone.
    /// `count_in`: bars to count in. Only when it is turned on: a change of tempo while it
    /// runs starts the beats anew, and must not count everybody in again each time.
    pub(super) fn set_room_metronome(
        &mut self,
        app: &AppHandle,
        on: bool,
        bpm: f32,
        beats: u8,
        count_in: u8,
        by: PeerId,
    ) {
        let bpm = if bpm.is_finite() {
            bpm.clamp(30.0, 300.0)
        } else {
            120.0
        };
        let beats = beats.clamp(1, 12);
        let start = gachi_net::now_us() + METRONOME_LEAD_US;
        let count_in = if self.metronome.is_none() {
            count_in.min(MAX_COUNT_IN)
        } else {
            0
        };
        let m = Metro {
            bpm,
            beats,
            start_us: start,
            owner: self.me,
            local_us: Some(start as i64),
            count_in,
        };
        self.last_tempo = (bpm, beats);
        self.metronome = on.then_some(m);
        self.broadcast(&self.metro_msg(&m, on, by));
        self.apply_metronome();
        self.emit_metronome(app, on, by);
    }

    /// Our metronome as a message on our own clock (we must be host).
    pub(super) fn metro_msg(&self, m: &Metro, on: bool, by: PeerId) -> PeerMsg {
        let start = self
            .metro_local_us(m)
            .unwrap_or(m.start_us.min(i64::MAX as u64) as i64)
            .max(0) as u64;
        PeerMsg::Metronome {
            on,
            bpm: m.bpm,
            beats: m.beats,
            start_us: start,
            by,
            count_in: m.count_in,
        }
    }

    /// Someone (maybe us) wants the metronome changed: the host decides and broadcasts.
    pub fn request_metronome(
        &mut self,
        app: &AppHandle,
        on: bool,
        bpm: f32,
        beats: u8,
        count_in: u8,
    ) {
        if self.is_host {
            self.set_room_metronome(app, on, bpm, beats, count_in, self.me);
        } else {
            self.send_to(
                self.host_id(),
                &PeerMsg::MetronomeRequest {
                    on,
                    bpm,
                    beats,
                    count_in,
                },
            );
        }
    }

    /// Beat 0 on our clock, if we can tell (needs a clock offset to the owner).
    pub(super) fn metro_local_us(&self, m: &Metro) -> Option<i64> {
        if m.owner == self.me {
            return Some(m.start_us as i64);
        }
        match self.net.stats(m.owner).and_then(|s| s.clock_offset_us) {
            Some(offset) => Some((m.start_us.min(i64::MAX as u64) as i64).saturating_sub(offset)),
            None => m.local_us,
        }
    }

    pub(super) fn emit_metronome(&mut self, app: &AppHandle, on: bool, by: PeerId) {
        self.metro_shown = self.metronome.and_then(|m| self.metro_local_us(&m));
        let (bpm, beats, start_ms) = match self.metronome {
            Some(m) => {
                let local = self
                    .metro_local_us(&m)
                    .unwrap_or(gachi_net::now_us() as i64);
                let ms = mono_to_system(local)
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                (m.bpm, m.beats, ms)
            }
            None => (self.last_tempo.0, self.last_tempo.1, 0),
        };
        let by_name = self.peers.get(&by).map(|p| p.info.profile.name.clone());
        let _ = app.emit(
            "metronome",
            json!({ "on": on, "bpm": bpm, "beats": beats, "startMs": start_ms, "byMe": by == self.me, "byName": by_name, "countIn": self.metronome.map_or(0, |m| m.count_in) }),
        );
    }

    /// The metronome again, as the clock offset to its owner now places it (it is measured
    /// on: drift, a new path): into the engine, and to the screen once its beat light would
    /// be off by more than a few ms (the click was followed, the light kept the beat 0 it
    /// was first told).
    pub fn follow_metronome(&mut self, app: &AppHandle) {
        if self.metronome.is_none() {
            return;
        }
        self.apply_metronome();
        let now = self.metronome.and_then(|m| self.metro_local_us(&m));
        let moved = match (now, self.metro_shown) {
            (Some(a), Some(b)) => (a - b).abs() > 3_000,
            (Some(_), None) => true,
            _ => false,
        };
        if moved {
            // (as our own word: the screen says nothing of who set it)
            self.emit_metronome(app, true, self.me);
        }
    }

    /// Pushes the room metronome into the engine (after a change, a clock-offset update or
    /// a restart). Waits quietly until we know our clock offset to the host.
    pub fn apply_metronome(&mut self) {
        let local = self.metronome.and_then(|m| self.metro_local_us(&m));
        if let (Some(m), Some(l)) = (self.metronome.as_mut(), local) {
            m.local_us = Some(l);
        }
        let Some(e) = &self.engine else { return };
        e.metronome.gain.store(metro_gain(self.metronome_volume));
        match (self.metronome, local) {
            (Some(m), Some(local)) => {
                e.metronome
                    .beats_per_bar
                    .store(m.beats as u32, Ordering::Relaxed);
                e.metronome
                    .count_in
                    .store(m.count_in as u32 * m.beats as u32, Ordering::Relaxed);
                e.set_metronome(true, m.bpm, mono_to_system(local))
            }
            (Some(_), None) => {} // no clock offset yet: start clicking once we have one
            (None, _) => e.set_metronome(false, 120.0, SystemTime::now()),
        }
    }
}
