//! The figures in the log, short: every 2 s each person's figures are taken (not written),
//! and the log gets
//!
//! - every 5 minutes a summary: per person the delay, the network's round trip and spread,
//!   loss, and the dropouts heard (lowest/average/highest); our own callbacks' load;
//! - at once, when something is heard: dropouts or loss in the last 2 s, a person's route
//!   that changed (at most one line per person per [`TOLD_EVERY`]: what more there was
//!   goes into the summary);
//! - a last summary when the room is left.
//!
//! With the full log on, every 2 s the detail lines as well (see `Session::log_stats`).

use gachi_proto::PeerId;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// How often the summary is written.
pub const SUMMARY_EVERY: Duration = Duration::from_secs(5 * 60);
/// A person's trouble at most once in this long (with how much there was since).
pub const TOLD_EVERY: Duration = Duration::from_secs(30);
/// Loss (percent, in 2 s) worth a line of its own.
const LOSS_TOLD: f32 = 5.0;

/// One person's figures in one 2 s look.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PeerSample {
    /// the delay shown (ms)
    pub total_ms: f32,
    /// round trip (ms), once measured
    pub rtt_ms: Option<f32>,
    /// the network's spread (ms)
    pub spread_ms: f32,
    pub loss_pct: f32,
    /// the jitter buffer's counters as they stand (they only grow, but start over with a
    /// new stream)
    pub underruns: u32,
    pub concealed: u32,
    pub late: u32,
    /// the kind of route (`lan`, `public`, `v6`, …; "-" while there is none)
    pub route: &'static str,
    pub lost: bool,
}

/// Lowest, sum and highest of a figure, and how many.
#[derive(Clone, Copy, Debug, Default)]
struct Span {
    n: u32,
    min: f32,
    sum: f32,
    max: f32,
}

impl Span {
    fn add(&mut self, v: f32) {
        if self.n == 0 {
            (self.min, self.max) = (v, v);
        } else {
            self.min = self.min.min(v);
            self.max = self.max.max(v);
        }
        self.n += 1;
        self.sum += v;
    }

    /// `12.1/13.0/18.2` (lowest/average/highest), `-` with none
    fn show(&self) -> String {
        if self.n == 0 {
            return "-".into();
        }
        format!(
            "{:.1}/{:.1}/{:.1}",
            self.min,
            self.sum / self.n as f32,
            self.max
        )
    }
}

/// One person, since the last summary.
#[derive(Debug, Default)]
struct PeerTally {
    total: Span,
    rtt: Span,
    spread: Span,
    loss: Span,
    underruns: u32,
    concealed: u32,
    late: u32,
    /// looks in which they were silent
    lost: u32,
    /// the counters at the last look
    last: Option<PeerSample>,
    /// when trouble was last told, and what came since that was not
    told_at: Option<Instant>,
    untold: (u32, u32),
    /// the detail line written once, when they first had a route
    shown: bool,
}

/// What one 2 s look of ours found: how long our callbacks took, against the time one
/// buffer lasts (µs).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SelfSample {
    pub p99_us: f32,
    pub max_us: f32,
    pub budget_us: f32,
}

/// The figures since the last summary.
#[derive(Debug)]
pub struct StatLog {
    since: Instant,
    peers: BTreeMap<PeerId, PeerTally>,
    /// our callbacks: the share of a buffer's time the slowest 1 in 100 took (%), and the
    /// slowest one
    load_p99: Span,
    load_max: f32,
    /// looks in which a callback took longer than a buffer lasts
    over: u32,
}

/// What a look found that needs telling now.
#[derive(Debug, PartialEq)]
pub enum Told {
    /// dropouts (underruns), filled in sound (concealed) and loss heard from `id` since it
    /// was last told
    Trouble {
        id: PeerId,
        underruns: u32,
        concealed: u32,
        loss_pct: f32,
    },
    /// the route to `id` is of another kind now
    Route {
        id: PeerId,
        was: &'static str,
        now: &'static str,
    },
}

impl StatLog {
    pub fn new(now: Instant) -> Self {
        Self {
            since: now,
            peers: BTreeMap::new(),
            load_p99: Span::default(),
            load_max: 0.0,
            over: 0,
        }
    }

    pub fn add_self(&mut self, s: SelfSample) {
        if s.budget_us <= 0.0 {
            return;
        }
        self.load_p99.add(s.p99_us / s.budget_us * 100.0);
        let max = s.max_us / s.budget_us * 100.0;
        self.load_max = self.load_max.max(max);
        if max > 100.0 {
            self.over += 1;
        }
    }

    /// Takes one look at `id`. What needs telling now comes back (see [`Told`]).
    pub fn add_peer(&mut self, id: PeerId, s: PeerSample, now: Instant) -> Vec<Told> {
        let t = self.peers.entry(id).or_default();
        let mut told = Vec::new();
        if s.lost {
            t.lost += 1;
        } else {
            t.total.add(s.total_ms);
            if let Some(r) = s.rtt_ms {
                t.rtt.add(r);
            }
            t.spread.add(s.spread_ms);
            t.loss.add(s.loss_pct);
        }
        // (a counter lower than before: a new stream, counted from 0)
        let grew = |now: u32, before: Option<u32>| {
            now.saturating_sub(before.filter(|b| *b <= now).unwrap_or(0))
        };
        let (under, conc, late) = match t.last {
            Some(l) => (
                grew(s.underruns, Some(l.underruns)),
                grew(s.concealed, Some(l.concealed)),
                grew(s.late, Some(l.late)),
            ),
            // (the first look: what was counted before it is the start's)
            None => (0, 0, 0),
        };
        t.underruns += under;
        t.concealed += conc;
        t.late += late;
        if let Some(l) = t.last {
            if l.route != s.route && l.route != "-" && s.route != "-" {
                told.push(Told::Route {
                    id,
                    was: l.route,
                    now: s.route,
                });
            }
        }
        t.last = Some(s);
        t.untold.0 += under;
        t.untold.1 += conc;
        let trouble = t.untold.0 > 0 || (!s.lost && s.loss_pct >= LOSS_TOLD);
        let may = t
            .told_at
            .is_none_or(|at| now.duration_since(at) >= TOLD_EVERY);
        if trouble && may {
            told.push(Told::Trouble {
                id,
                underruns: t.untold.0,
                concealed: t.untold.1,
                loss_pct: s.loss_pct,
            });
            t.told_at = Some(now);
            t.untold = (0, 0);
        }
        told
    }

    /// True the first time for `id`: its detail line is to be written once.
    pub fn first_look(&mut self, id: PeerId) -> bool {
        let t = self.peers.entry(id).or_default();
        !std::mem::replace(&mut t.shown, true)
    }

    /// Someone left: what they had goes with the next summary's end.
    pub fn forget(&mut self, keep: impl Fn(PeerId) -> bool) {
        self.peers.retain(|id, _| keep(*id));
    }

    pub fn due(&self, now: Instant) -> bool {
        now.duration_since(self.since) >= SUMMARY_EVERY
    }

    /// The summary's lines (ours, then one per person), and from here on counted anew.
    pub fn summary(&mut self, now: Instant) -> Vec<String> {
        let mins = now.duration_since(self.since).as_secs_f32() / 60.0;
        let mut lines = vec![format!(
            "summary {mins:.1} min: self load_p99%={} load_max%={:.0} over_budget={} peers={}",
            self.load_p99.show(),
            self.load_max,
            self.over,
            self.peers.len()
        )];
        for (id, t) in &mut self.peers {
            lines.push(format!(
                "summary peer id={id} route={} delay_ms={} rtt_ms={} spread_ms={} loss%={} dropouts={} concealed={} late={} silent_looks={}",
                t.last.map_or("-", |l| l.route),
                t.total.show(),
                t.rtt.show(),
                t.spread.show(),
                t.loss.show(),
                t.underruns,
                t.concealed,
                t.late,
                t.lost
            ));
            let keep = (t.last, t.told_at, t.untold, t.shown);
            *t = PeerTally::default();
            (t.last, t.told_at, t.untold, t.shown) = keep;
        }
        (self.since, self.load_p99, self.load_max, self.over) = (now, Span::default(), 0.0, 0);
        lines
    }

    /// Anything to sum up (a look taken since the last summary).
    pub fn any(&self) -> bool {
        self.load_p99.n > 0 || self.peers.values().any(|t| t.total.n + t.lost > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(total: f32, underruns: u32) -> PeerSample {
        PeerSample {
            total_ms: total,
            rtt_ms: Some(10.0),
            spread_ms: 1.0,
            loss_pct: 0.0,
            underruns,
            concealed: underruns * 2,
            late: 0,
            route: "lan",
            lost: false,
        }
    }

    #[test]
    fn dropouts_are_told_at_once_then_at_most_every_30_s() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut log = StatLog::new(t0);
        // what was counted before the first look is not news
        assert!(log.add_peer(2, sample(20.0, 5), at(2)).is_empty());
        assert!(log.add_peer(2, sample(20.0, 5), at(4)).is_empty());
        let told = log.add_peer(2, sample(20.0, 7), at(6));
        assert_eq!(
            told,
            [Told::Trouble {
                id: 2,
                underruns: 2,
                concealed: 4,
                loss_pct: 0.0
            }]
        );
        // more soon after: held, then told with what came meanwhile
        assert!(log.add_peer(2, sample(20.0, 8), at(8)).is_empty());
        assert!(log.add_peer(2, sample(20.0, 9), at(20)).is_empty());
        let told = log.add_peer(2, sample(20.0, 9), at(36));
        assert_eq!(
            told,
            [Told::Trouble {
                id: 2,
                underruns: 2,
                concealed: 4,
                loss_pct: 0.0
            }]
        );
        // a stream started over counts from 0
        assert!(log.add_peer(2, sample(20.0, 1), at(80)).len() == 1);
        let lines = log.summary(at(300));
        assert!(lines[1].contains("dropouts=5 concealed=10"), "{lines:?}");
    }

    #[test]
    fn loss_and_a_new_kind_of_route_are_told() {
        let t0 = Instant::now();
        let mut log = StatLog::new(t0);
        let mut s = sample(20.0, 0);
        log.add_peer(3, s, t0);
        s.loss_pct = 8.0;
        s.route = "public";
        let told = log.add_peer(3, s, t0 + Duration::from_secs(2));
        assert_eq!(told.len(), 2, "{told:?}");
        assert_eq!(
            told[0],
            Told::Route {
                id: 3,
                was: "lan",
                now: "public"
            }
        );
    }

    #[test]
    fn the_summary_says_lowest_average_highest_and_starts_over() {
        let t0 = Instant::now();
        let mut log = StatLog::new(t0);
        assert!(!log.any());
        for (i, total) in [20.0, 30.0, 40.0].into_iter().enumerate() {
            log.add_peer(4, sample(total, 0), t0 + Duration::from_secs(2 * i as u64));
        }
        log.add_self(SelfSample {
            p99_us: 500.0,
            max_us: 1200.0,
            budget_us: 1000.0,
        });
        assert!(log.any());
        assert!(!log.due(t0 + Duration::from_secs(299)));
        assert!(log.due(t0 + SUMMARY_EVERY));
        let lines = log.summary(t0 + SUMMARY_EVERY);
        assert_eq!(
            lines[0],
            "summary 5.0 min: self load_p99%=50.0/50.0/50.0 load_max%=120 over_budget=1 peers=1"
        );
        assert!(
            lines[1].starts_with(
                "summary peer id=4 route=lan delay_ms=20.0/30.0/40.0 rtt_ms=10.0/10.0/10.0"
            ),
            "{}",
            lines[1]
        );
        assert!(!log.any());
        // the person stays known: the next look's counters go on from the last one's
        assert!(log
            .add_peer(4, sample(20.0, 0), t0 + SUMMARY_EVERY)
            .is_empty());
        assert!(log.first_look(4));
        assert!(!log.first_look(4));
        log.forget(|_| false);
        assert!(log.peers.is_empty());
    }
}
