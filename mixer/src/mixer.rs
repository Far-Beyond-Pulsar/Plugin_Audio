//! Every playing sound into one stereo signal.
//!
//! The mixer holds all sounds of a session, heard or not. Each block it
//! ranks them by how loud they are where the listener is and mixes the
//! loudest; the others only keep their place, which costs next to nothing.
//! So a sound that is far away, or crowded out, comes back exactly where it
//! would be, and no sound is ever refused because others play.
//!
//! The [`Mixer`] runs on the device's thread: it never waits, allocates or
//! frees. Sounds reach it, and ended ones leave it, through wait-free queues
//! held by the [`MixerHandle`]. So does its [`Desk`]: the buses the sounds
//! play into on their way out.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use quasar_core::spsc::{SpscConsumer, SpscProducer, spsc_channel};
use quasar_dsp::{AudioBuffer, OutputMeter, OutputSafety, OutputSafetyConfig};

use crate::desk::{Desk, Wave};
use crate::room::{Room, RoomControl};
use crate::voice::{Scratch, Step, Voice};
use crate::{BLOCK, RATE};

/// Level under which a sound is not worth mixing: -80 dB.
pub const INAUDIBLE: f32 = 1.0e-4;
/// How much louder an unheard sound must be to take a heard one's place, so
/// two equal ones do not trade it every block.
const TAKES_OVER: f32 = 1.25;

/// What the mixer works with that is made elsewhere. What it replaces goes
/// back the same way, to be freed there.
enum Part {
    Desk(Box<Desk>),
    Tap(SpscProducer<[f32; 2]>),
}

/// The game's end of the parts' queues.
struct Parts {
    new: SpscProducer<Part>,
    replaced: SpscConsumer<Part>,
    /// The last desk made while there was no room: nothing mixes.
    waiting: Option<Box<Desk>>,
}

impl Parts {
    /// More than are ever changed in a block.
    const MOST: usize = 8;

    fn sweep(&mut self) {
        while self.replaced.pop().is_some() {}
        if let Some(desk) = self.waiting.take() {
            self.set_desk(desk);
        }
    }

    fn set_desk(&mut self, desk: Box<Desk>) {
        if let Err(Part::Desk(desk)) = self.new.push(Part::Desk(desk)) {
            self.waiting = Some(desk);
        }
    }
}

struct Shared {
    held: AtomicBool,
    most_heard: AtomicUsize,
    playing: AtomicUsize,
    mixed: AtomicUsize,
    /// Share of a block's time its mixing took, as `f32` bits.
    load: AtomicU32,
    room: RoomControl,
}

/// What the mixer is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MixerStats {
    /// Sounds playing, heard or not.
    pub playing: usize,
    /// Sounds mixed in the last block.
    pub mixed: usize,
    /// Share of the time a block lasts that mixing it took, lately.
    pub load: f32,
    /// The loudest sample put out so far.
    pub peak: f32,
    /// Every sound is silent where it is ([`MixerHandle::hold`]).
    pub held: bool,
}

/// Where the game reaches the mixer from, on any thread but the mixer's.
#[derive(Clone)]
pub struct MixerHandle {
    /// The locks are between the game's threads; the mixer takes none.
    new: Arc<Mutex<SpscProducer<Voice>>>,
    ended: Arc<Mutex<SpscConsumer<Voice>>>,
    parts: Arc<Mutex<Parts>>,
    shared: Arc<Shared>,
    meter: Arc<OutputMeter>,
    most_playing: usize,
}

impl MixerHandle {
    /// Start `voice`. One too many (see [`Mixer::new`]) ends at once, and
    /// `false` is returned.
    pub fn play(&self, voice: Voice) -> bool {
        self.sweep();
        let refused = {
            let mut new = self.new.lock().unwrap_or_else(PoisonError::into_inner);
            let playing = self.shared.playing.load(Ordering::Relaxed) + new.len();
            if playing < self.most_playing {
                new.push(voice).err()
            } else {
                Some(voice)
            }
        };
        if let Some(voice) = &refused {
            voice.control.finish();
        }
        refused.is_none()
    }

    /// Free the sounds that have ended, and what the mixer no longer uses.
    pub fn sweep(&self) {
        self.parts().sweep();
        let mut ended = self.ended.lock().unwrap_or_else(PoisonError::into_inner);
        while ended.pop().is_some() {}
    }

    fn parts(&self) -> MutexGuard<'_, Parts> {
        self.parts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Play through `desk` from the next block on.
    pub fn set_desk(&self, desk: Desk) {
        let mut parts = self.parts();
        parts.sweep();
        parts.set_desk(Box::new(desk));
    }

    /// The left and right samples put out from now on, for a meter: up to
    /// `frames` of them wait to be taken, and what finds no room is lost. It
    /// replaces the one before. `None` while nothing mixes.
    pub fn tap(&self, frames: usize) -> Option<SpscConsumer<[f32; 2]>> {
        let (tap, tapped) = spsc_channel(frames);
        let mut parts = self.parts();
        parts.sweep();
        parts.new.push(Part::Tap(tap)).is_ok().then_some(tapped)
    }

    /// While held every sound is silent and keeps its place.
    pub fn hold(&self, held: bool) {
        self.shared.held.store(held, Ordering::Relaxed);
    }

    pub fn is_held(&self) -> bool {
        self.shared.held.load(Ordering::Relaxed)
    }

    /// How long sound stays in the room the listener is in: seconds until it
    /// is 60 dB down, for low, middle and high pitches. How much of each
    /// sound fills it is the sound's ([`Air::room`](crate::Air::room)).
    pub fn set_room(&self, decay: [f32; 3]) {
        self.shared.room.set_decay(decay);
    }

    /// Mix at most this many sounds at once.
    pub fn set_most_heard(&self, count: usize) {
        self.shared.most_heard.store(count, Ordering::Relaxed);
    }

    pub fn stats(&self) -> MixerStats {
        MixerStats {
            playing: self.shared.playing.load(Ordering::Relaxed),
            mixed: self.shared.mixed.load(Ordering::Relaxed),
            load: f32::from_bits(self.shared.load.load(Ordering::Relaxed)),
            peak: self.meter.peak(),
            held: self.is_held(),
        }
    }
}

/// See the module.
pub struct Mixer {
    new: SpscConsumer<Voice>,
    ended: SpscProducer<Voice>,
    parts: SpscConsumer<Part>,
    replaced: SpscProducer<Part>,
    desk: Box<Desk>,
    tap: Option<SpscProducer<[f32; 2]>>,
    shared: Arc<Shared>,
    voices: Vec<Voice>,
    /// Audible sounds as (rank, index), to choose from.
    ranks: Vec<(f32, u32)>,
    mix: Wave,
    room: Box<Room>,
    scratch: Box<Scratch>,
    limiter: OutputSafety,
    out: AudioBuffer,
}

impl Mixer {
    /// A mixer that can hold `most_playing` sounds, heard or not, with a desk
    /// of one bus that changes nothing. All its memory is made here.
    pub fn new(most_playing: usize) -> (Self, MixerHandle) {
        let (new, incoming) = spsc_channel(most_playing);
        let (outgoing, ended) = spsc_channel(most_playing);
        let (new_parts, parts) = spsc_channel(Parts::MOST);
        let (replaced, replaced_parts) = spsc_channel(2 * Parts::MOST);
        let shared = Arc::new(Shared {
            held: AtomicBool::new(false),
            most_heard: AtomicUsize::new(usize::MAX),
            playing: AtomicUsize::new(0),
            mixed: AtomicUsize::new(0),
            load: AtomicU32::new(0),
            room: RoomControl::default(),
        });
        let limiter = OutputSafety::new(
            RATE as f32,
            OutputSafetyConfig {
                lookahead_ms: 1.0,
                ..OutputSafetyConfig::default()
            },
        );
        let handle = MixerHandle {
            new: Arc::new(Mutex::new(new)),
            ended: Arc::new(Mutex::new(ended)),
            parts: Arc::new(Mutex::new(Parts {
                new: new_parts,
                replaced: replaced_parts,
                waiting: None,
            })),
            shared: Arc::clone(&shared),
            meter: Arc::clone(limiter.meter()),
            most_playing,
        };
        let mixer = Self {
            new: incoming,
            ended: outgoing,
            parts,
            replaced,
            desk: Box::new(Desk::new(Vec::new(), Vec::new(), Vec::new())),
            tap: None,
            shared,
            voices: Vec::with_capacity(most_playing),
            ranks: Vec::with_capacity(most_playing),
            mix: [[0.0; BLOCK]; 2],
            room: Box::new(Room::new()),
            scratch: Box::default(),
            limiter,
            out: AudioBuffer::new(2, BLOCK as u16),
        };
        (mixer, handle)
    }

    /// Mix the next [`BLOCK`] frames: the left and the right ear's.
    pub fn block(&mut self) -> [&[f32]; 2] {
        let began = Instant::now();
        self.play(true);
        for (channel, mix) in self.mix.iter().enumerate() {
            self.out.channel_mut(channel as u16).copy_from_slice(mix);
        }
        self.limiter.process(&mut self.out);
        if let Some(tap) = &mut self.tap {
            for (left, right) in self.out.channel(0).iter().zip(self.out.channel(1)) {
                let _ = tap.push([*left, *right]);
            }
        }
        let load = began.elapsed().as_secs_f32() * RATE as f32 / BLOCK as f32;
        let before = f32::from_bits(self.shared.load.load(Ordering::Relaxed));
        // A second's memory or so: the figure is for people.
        let load = before + (load - before) * 0.02;
        self.shared.load.store(load.to_bits(), Ordering::Relaxed);
        [self.out.channel(0), self.out.channel(1)]
    }

    /// Let the time of one block pass with nothing heard: there is no device.
    pub fn pass(&mut self) {
        self.play(false);
    }

    /// Take the parts that were sent.
    fn refit(&mut self) {
        while self.replaced.len() < self.replaced.capacity()
            && let Some(part) = self.parts.pop()
        {
            let before = match part {
                Part::Desk(mut desk) => {
                    desk.follow(&mut self.desk);
                    Some(Part::Desk(std::mem::replace(&mut self.desk, desk)))
                }
                Part::Tap(tap) => self.tap.replace(tap).map(Part::Tap),
            };
            if let Some(before) = before {
                // There is room: it was looked for.
                let _ = self.replaced.push(before);
            }
        }
    }

    /// The next block of every sound into `mix`.
    fn play(&mut self, heard: bool) {
        self.refit();
        self.desk.begin(self.shared.held.load(Ordering::Relaxed));
        while self.voices.len() < self.voices.capacity()
            && let Some(voice) = self.new.pop()
        {
            self.voices.push(voice);
        }
        self.choose(if heard {
            self.shared.most_heard.load(Ordering::Relaxed)
        } else {
            0
        });
        let mut mixed = 0;
        let mut at = 0;
        while at < self.voices.len() {
            let voice = &mut self.voices[at];
            let place = self.desk.place(voice.bus);
            if !self.desk.goes(place) {
                at += 1;
                continue;
            }
            let level = self.desk.level_at(place);
            let step = self.desk.feed(place, |wave| {
                let step = voice.play(wave, (&mut self.room, level), &mut self.scratch);
                (step, step != Step::Unheard)
            });
            match step {
                Step::Mixed => mixed += 1,
                Step::Unheard => {}
                Step::Ended => {
                    // With no room to send it back, it ends again next block.
                    let ended = self.voices.swap_remove(at);
                    if let Err(voice) = self.ended.push(ended) {
                        self.voices.push(voice);
                        let last = self.voices.len() - 1;
                        self.voices.swap(at, last);
                    } else {
                        continue;
                    }
                }
            }
            at += 1;
        }
        self.desk.feed(0, |wave| {
            let rings = self.room.play(&self.shared.room, wave);
            ((), rings)
        });
        self.mix = [[0.0; BLOCK]; 2];
        self.desk.mix(&mut self.mix);
        self.shared.mixed.store(mixed, Ordering::Relaxed);
        self.shared
            .playing
            .store(self.voices.len(), Ordering::Relaxed);
    }

    /// Mark the `most` loudest audible sounds as heard.
    fn choose(&mut self, most: usize) {
        self.ranks.clear();
        for (index, voice) in self.voices.iter_mut().enumerate() {
            let place = self.desk.place(voice.bus);
            let rank = voice.control.score() * self.desk.heard_at(place);
            if voice.follow_bus() && rank > INAUDIBLE && self.desk.goes(place) {
                let rank = if voice.heard { rank * TAKES_OVER } else { rank };
                self.ranks.push((rank, index as u32));
            }
            voice.heard = false;
        }
        if self.ranks.len() > most {
            if most > 0 {
                self.ranks
                    .select_nth_unstable_by(most - 1, |a, b| b.0.total_cmp(&a.0));
            }
            self.ranks.truncate(most);
        }
        for (_, index) in &self.ranks {
            self.voices[*index as usize].heard = true;
        }
    }
}
