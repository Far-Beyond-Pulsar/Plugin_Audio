//! What the running sessions play and why a sound is not heard, for the
//! editor's mixer.
//!
//! A session says so only while someone watches: a sound more or less then
//! costs nothing here.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Instant;

use pulsar_world_registry::ViewPose;
use quasar_audio::{BusControl, MixControl, MixerHandle, MixerStats, desk};

use crate::component::{Place, Sound};
use crate::engine::OutputMonitor;
use crate::mixing::Mixing;

/// Milliseconds a session goes on telling after it was last asked.
const WATCHED: u64 = 1_000;
/// Milliseconds between two tellings.
const EVERY: u64 = 100;

static CLOCK: LazyLock<Instant> = LazyLock::new(Instant::now);
static SESSIONS: Mutex<Vec<Weak<LiveSession>>> = Mutex::new(Vec::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now() -> u64 {
    // From 1 on: 0 is never.
    CLOCK.elapsed().as_millis() as u64 + 1
}

/// The sessions that play, the oldest first.
pub fn sessions() -> Vec<Arc<LiveSession>> {
    let mut sessions = lock(&SESSIONS);
    sessions.retain(|session| session.strong_count() > 0);
    sessions.iter().filter_map(Weak::upgrade).collect()
}

/// A running session as the editor sees it.
pub struct LiveSession {
    mixer: MixerHandle,
    output: Arc<OutputMonitor>,
    asked: AtomicU64,
    told: AtomicU64,
    shown: Mutex<Arc<Snapshot>>,
}

/// What a session plays at a moment.
#[derive(Clone, Default)]
pub struct Snapshot {
    /// Most sounds that are mixed at once.
    pub most_heard: usize,
    /// In the order of the mixer's file.
    pub buses: Vec<(String, Arc<BusControl>)>,
    pub mixes: Vec<(String, Arc<MixControl>)>,
    pub sounds: Vec<PlayingSound>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlayingSound {
    pub asset: String,
    /// Of a sound graph: the recordings that play now.
    pub made_of: Vec<String>,
    /// The channel of it that plays, from 1 on; 0 for all.
    pub channel: u32,
    /// The name of the object it belongs to; `None` for a script's own.
    pub object: Option<String>,
    pub bus: String,
    pub looping: bool,
    /// Seconds it has played.
    pub seconds: f64,
    /// How loud it is where the listener is, bus and all, in decibels.
    pub level: f32,
    /// Decibels that what is in between takes from it.
    pub behind: f32,
    pub state: State,
}

/// Why a sound is heard or not.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Heard,
    /// Its file is being read.
    Loading,
    /// The file has only so many channels.
    NoChannel(usize),
    /// Its own volume is 0.
    NoVolume,
    /// Metres from the listener, and metres it is heard up to.
    OutOfRange(f32, f32),
    /// It is near enough, but nothing of it gets through or around the walls.
    BehindWalls,
    /// A saved mix holds the bus.
    BusPaused(String),
    /// This bus lets nothing through: it is muted, or its fader is down.
    BusSilent(String),
    /// Louder sounds took every place.
    Crowded,
}

impl LiveSession {
    pub(crate) fn new(mixer: MixerHandle, output: Arc<OutputMonitor>) -> Arc<Self> {
        let session = Arc::new(Self {
            mixer,
            output,
            asked: AtomicU64::new(0),
            told: AtomicU64::new(0),
            shown: Mutex::default(),
        });
        lock(&SESSIONS).push(Arc::downgrade(&session));
        session
    }

    /// What it plays, a tenth of a second old at most while it runs. The
    /// first time, nothing yet.
    pub fn watch(&self) -> Arc<Snapshot> {
        self.asked.store(now(), Ordering::Relaxed);
        Arc::clone(&lock(&self.shown))
    }

    pub fn stats(&self) -> MixerStats {
        self.mixer.stats()
    }

    pub fn mixer(&self) -> &MixerHandle {
        &self.mixer
    }

    /// The session's output device: its latency and the speaker test.
    pub fn output(&self) -> &OutputMonitor {
        &self.output
    }

    /// Whether it is time to [`tell`](Self::tell).
    pub(crate) fn is_watched(&self) -> bool {
        let (now, asked) = (now(), self.asked.load(Ordering::Relaxed));
        asked > 0 && now < asked + WATCHED && now >= self.told.load(Ordering::Relaxed) + EVERY
    }

    pub(crate) fn tell(&self, snapshot: Snapshot) {
        self.told.store(now(), Ordering::Relaxed);
        *lock(&self.shown) = Arc::new(snapshot);
    }
}

/// What the state of a sound follows from.
pub(crate) struct Seen<'a> {
    pub sound: &'a Sound,
    /// Its level, without the bus.
    pub gain: f32,
    pub listener: Option<&'a ViewPose>,
    pub is_mixed: bool,
    pub is_loading: bool,
    /// How many channels its file has, once that is known.
    pub channels: Option<usize>,
}

/// How loud it is in decibels, and why it is heard or not.
pub(crate) fn state(seen: &Seen<'_>, mixing: &Mixing) -> (f32, State) {
    let file = &mixing.file;
    // From its bus to the first.
    let at = file.bus(&seen.sound.bus).unwrap_or(0);
    let mut path = vec![at];
    while let Some(parent) = file.parent(path[path.len() - 1])
        && !path.contains(&parent)
    {
        path.push(parent);
    }
    let silent = |at: &&usize| mixing.bus(**at).heard_at() <= quasar_audio::mixer::INAUDIBLE;
    let bus = mixing.bus(at);
    let level = desk::decibels(seen.gain * bus.heard_at());
    let name = |at: usize| {
        file.buses
            .get(at)
            .map_or(String::new(), |bus| bus.name.clone())
    };
    let state = if seen.is_loading {
        State::Loading
    } else if let Some(channels) = seen.channels
        && seen.sound.channel as usize > channels
    {
        State::NoChannel(channels)
    } else if bus.is_paused() {
        State::BusPaused(name(at))
    } else if seen.is_mixed {
        State::Heard
    } else if seen.sound.volume <= 0.0 {
        State::NoVolume
    } else if let Some((distance, reach)) = out_of_range(seen) {
        if distance < reach {
            State::BehindWalls
        } else {
            State::OutOfRange(distance, reach)
        }
    } else if let Some(at) = path.iter().rev().find(silent) {
        State::BusSilent(name(*at))
    } else {
        State::Crowded
    };
    (level, state)
}

fn out_of_range(seen: &Seen<'_>) -> Option<(f32, f32)> {
    if seen.gain > quasar_audio::mixer::INAUDIBLE {
        return None;
    }
    let (position, reach) = match seen.sound.place {
        Place::Point {
            position,
            max_distance,
            ..
        } => (position, max_distance),
        Place::Zone {
            position,
            radius,
            fade,
        } if radius > 0.0 => (position, radius + fade),
        _ => return None,
    };
    Some((crate::spatial::distance(seen.listener?, position), reach))
}
