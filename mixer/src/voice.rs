//! One playing sound: what plays, where it is in it, and the handle the game
//! changes it through.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::feed::{Feed, Tap, Tapped};
use crate::reel::{READ, Reel, Sound};
use crate::room::{Air, AirControl, Muffle, Room};
use crate::stage::{PAST, Placed, Spot, Stand};
use crate::wave::Wave;
use quasar_dsp::vbap::ramp_add;

use crate::head::SPEAKERS;
use crate::{BLOCK, RATE};

/// The slowest and fastest a sound plays.
pub const PITCH: std::ops::RangeInclusive<f32> = 0.05..=4.0;

pub(crate) fn load(bits: &AtomicU32) -> f32 {
    f32::from_bits(bits.load(Ordering::Relaxed))
}

pub(crate) fn store(bits: &AtomicU32, value: f32) {
    bits.store(value.to_bits(), Ordering::Relaxed);
}

/// What the game changes about a playing sound, and what it reads back.
/// Lock-free: the mixer reads it once per block.
#[derive(Debug)]
pub struct VoiceControl {
    level: AtomicU32,
    to: [AtomicU32; 3],
    air: AirControl,
    pitch: AtomicU32,
    priority: AtomicU32,
    /// The bus it plays into, by its id.
    bus: AtomicU32,
    /// The one channel of the sound it plays, from 1 on; 0 for all of it.
    channel: AtomicU32,
    /// Voices that hear the same reading of the sound; 0 when it has its own.
    company: AtomicU32,
    /// Seconds the end fades over.
    stop_fade: AtomicU32,
    stopping: AtomicBool,
    finished: AtomicBool,
    mixed: AtomicBool,
    /// Frames played, as `f64` bits.
    position: AtomicU64,
}

impl VoiceControl {
    pub fn new(placed: Placed, pitch: f32, priority: f32) -> Arc<Self> {
        Arc::new(Self {
            level: AtomicU32::new(placed.level.to_bits()),
            to: placed.to.map(|side| AtomicU32::new(side.to_bits())),
            air: AirControl::default(),
            pitch: AtomicU32::new(pitch.to_bits()),
            priority: AtomicU32::new(priority.to_bits()),
            bus: AtomicU32::new(0),
            channel: AtomicU32::new(0),
            company: AtomicU32::new(0),
            stop_fade: AtomicU32::new(0),
            stopping: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            mixed: AtomicBool::new(false),
            position: AtomicU64::new(0),
        })
    }

    pub fn place(&self, placed: Placed) {
        store(&self.level, placed.level);
        for (to, side) in self.to.iter().zip(placed.to) {
            store(to, side);
        }
    }

    pub fn placed(&self) -> Placed {
        Placed {
            level: load(&self.level),
            to: [0, 1, 2].map(|side| load(&self.to[side])),
        }
    }

    /// What is between the sound and the listener. Only a sound mixed to one
    /// channel ([`Start::mono`]) or that has one is heard through it.
    pub fn set_air(&self, air: Air) {
        self.air.set(air);
    }

    pub fn air(&self) -> Air {
        self.air.get()
    }

    pub fn set_pitch(&self, pitch: f32) {
        store(&self.pitch, pitch);
    }

    /// The pitch as it is played: within [`PITCH`].
    pub fn pitch(&self) -> f32 {
        let pitch = load(&self.pitch);
        if pitch.is_finite() {
            pitch.clamp(*PITCH.start(), *PITCH.end())
        } else {
            1.0
        }
    }

    /// How many times as loud as it is the sound counts when more sounds are
    /// audible than are mixed.
    pub fn set_priority(&self, priority: f32) {
        store(&self.priority, priority);
    }

    /// Play into the bus `id` ([`BusControl::new`](crate::BusControl::new)),
    /// or into the desk's first while there is no such bus.
    pub fn set_bus(&self, id: u32) {
        self.bus.store(id, Ordering::Relaxed);
    }

    pub fn bus(&self) -> u32 {
        self.bus.load(Ordering::Relaxed)
    }

    /// Play only this channel of the sound, from 1 on, or all of it at 0. A
    /// voice that plays in a [`Feed`] fades from the one to the other; one with
    /// a reading of its own plays all of the sound, whatever is asked here.
    pub fn set_channel(&self, channel: u32) {
        self.channel.store(channel, Ordering::Relaxed);
    }

    pub fn channel(&self) -> u32 {
        self.channel.load(Ordering::Relaxed)
    }

    pub(crate) fn set_company(&self, voices: usize) {
        self.company.store(voices as u32, Ordering::Release);
    }

    /// How many voices started together in one [`Feed`], this one included; 0
    /// for one with a reading of its own.
    pub fn company(&self) -> usize {
        self.company.load(Ordering::Acquire) as usize
    }

    /// What the sound is ranked by when more are audible than are mixed.
    pub(crate) fn score(&self) -> f32 {
        let loud = load(&self.level).max(self.air().room);
        let score = loud * load(&self.priority);
        if score.is_finite() { score } else { 0.0 }
    }

    /// End, fading out over `seconds` (or as long as it takes not to click).
    pub fn stop(&self, seconds: f32) {
        store(&self.stop_fade, seconds);
        self.stopping.store(true, Ordering::Release);
    }

    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    /// Whether the sound has ended (or could never start).
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    pub fn finish(&self) {
        self.mixed.store(false, Ordering::Relaxed);
        self.finished.store(true, Ordering::Release);
    }

    /// Whether the sound was mixed in the last block. One that was not plays
    /// on unheard and keeps its place.
    pub fn is_mixed(&self) -> bool {
        self.mixed.load(Ordering::Relaxed)
    }

    /// Seconds played so far, at the sound's own speed. A loop counts on.
    pub fn seconds(&self) -> f64 {
        f64::from_bits(self.position.load(Ordering::Relaxed)) / f64::from(RATE)
    }
}

/// How a sound starts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Start {
    pub looping: bool,
    /// Both channels of a stereo sound mixed to one, for a sound that has a
    /// place: its own left and right are not the listener's.
    pub mono: bool,
    /// Seconds to fade in.
    pub fade_in: f32,
    /// Seconds into the sound to start at.
    pub from: f64,
}

/// Seconds a change of level takes when no fade is asked for: long enough
/// not to click, short enough to follow a turning head.
const RAMP: f32 = 0.012;

/// The largest change of level per block for a full swing over `seconds`.
pub(crate) fn per_block(seconds: f32) -> f32 {
    let seconds = if seconds.is_finite() { seconds } else { 0.0 };
    BLOCK as f32 / (seconds.max(RAMP) * RATE as f32)
}

pub(crate) fn approach(current: f32, target: f32, step: f32) -> f32 {
    if (target - current).abs() <= step {
        target
    } else {
        current + step.copysign(target - current)
    }
}

/// Room the mixer lends each voice and feed in turn.
pub(crate) struct Scratch {
    pub samples: [f32; READ],
    /// A block for the left and the right ear.
    ears: [[f32; BLOCK]; 2],
    delayed: [[f32; BLOCK]; 2],
    tapped: Tapped,
}

impl Default for Scratch {
    fn default() -> Self {
        Self {
            samples: [0.0; READ],
            ears: [[0.0; BLOCK]; 2],
            delayed: [[0.0; BLOCK]; 2],
            tapped: Tapped::default(),
        }
    }
}

/// Where a voice has its sound from.
enum Source {
    Own(Reel),
    /// A reading it shares.
    Feed(Box<Tap>),
}

/// A playing sound, owned by the mixer.
pub struct Voice {
    pub(crate) control: Arc<VoiceControl>,
    source: Source,
    start: Start,
    now: Moment,
    muffle: Muffle,
    /// The end of its last block, for the ear that gets it later.
    past: Box<[f32; PAST]>,
    /// The bus it is in: one it is to change is left silent first.
    pub(crate) bus: u32,
    /// Chosen to be heard.
    pub(crate) heard: bool,
    begun: bool,
}

/// How a voice sounds at the edge of a block; within one it goes evenly from
/// one to the next.
#[derive(Clone, Copy)]
struct Moment {
    level: f32,
    /// Where it comes from, and what that comes to.
    to: [f32; 3],
    spot: Spot,
    air: Air,
    /// The fade in, and the fade out at a stop.
    fade: f32,
    /// Fades as the voice is heard or no more.
    heard: f32,
}

impl Moment {
    fn loudness(&self) -> f32 {
        self.fade * self.heard
    }

    /// How loud it is in an ear as it is.
    fn ear(&self, ear: usize) -> f32 {
        self.spot.ears[ear] * self.level * self.loudness()
    }

    /// How loud it is on one of the speakers around the head.
    fn on(&self, speaker: u8) -> f32 {
        let shares = self.spot.around.iter();
        let share: f32 = shares.filter(|on| on.0 == speaker).map(|on| on.1).sum();
        share * self.level * self.loudness()
    }
}

/// What became of a voice in a block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Step {
    /// It was added to the mix.
    Mixed,
    /// It plays on unheard.
    Unheard,
    Ended,
}

impl Voice {
    /// A voice of a sound with one or two channels, all of which it plays. A
    /// [`Feed`] is for one with more, or for one of them.
    pub fn new(control: Arc<VoiceControl>, sound: Sound, start: Start) -> Self {
        let reel = Reel::new(sound, start.looping, start.from);
        Self::with(control, Source::Own(reel), start)
    }

    /// A voice that hears a feed with others.
    pub(crate) fn tapping(control: Arc<VoiceControl>, tap: Tap, start: Start) -> Self {
        Self::with(control, Source::Feed(Box::new(tap)), start)
    }

    fn with(control: Arc<VoiceControl>, source: Source, start: Start) -> Self {
        Self {
            now: Moment {
                level: 0.0,
                to: [0.0; 3],
                spot: Spot::default(),
                air: Air::CLEAR,
                // A plain start begins at its level: its attack is the sound's.
                fade: if start.fade_in > RAMP { 0.0 } else { 1.0 },
                heard: 0.0,
            },
            muffle: Muffle::default(),
            past: Box::new([0.0; PAST]),
            bus: control.bus(),
            control,
            source,
            start,
            heard: false,
            begun: false,
        }
    }

    /// The feed it hears, if it has no sound of its own.
    pub(crate) fn tap(&mut self) -> Option<&mut Tap> {
        match &mut self.source {
            Source::Own(_) => None,
            Source::Feed(tap) => Some(tap),
        }
    }

    /// Whether anything of it was heard in the last block.
    pub(crate) fn was_heard(&self) -> bool {
        self.now.heard > 0.0
    }

    /// Go where the game wants the sound. Whether it is there.
    pub(crate) fn follow_bus(&mut self) -> bool {
        let wanted = self.control.bus();
        if !self.begun || self.now.heard <= 0.0 {
            self.bus = wanted;
        }
        self.bus == wanted
    }

    /// Where it is on `stand`, which took another's place.
    pub(crate) fn stand_on(&mut self, stand: &Stand) {
        self.now.spot = stand.spot(self.now.to);
    }

    /// Play one block, added to `mix` when the voice is heard, and to `room`
    /// as far as it fills it, at `bus` times its level. One that hears a
    /// `feed` takes its share of the block that one has just played.
    pub(crate) fn play(
        &mut self,
        mix: &mut Wave,
        (room, bus): (&mut Room, f32),
        stand: &Stand,
        feed: Option<&Feed>,
        scratch: &mut Scratch,
    ) -> Step {
        let step = self.advance(mix, (room, bus), stand, feed, scratch);
        self.control
            .mixed
            .store(step == Step::Mixed, Ordering::Relaxed);
        let position = match &self.source {
            Source::Own(reel) => reel.position(),
            Source::Feed(_) => feed.map_or(0.0, Feed::position),
        };
        self.control
            .position
            .store(position.to_bits(), Ordering::Relaxed);
        if step == Step::Ended {
            self.control.finish();
        }
        step
    }

    fn advance(
        &mut self,
        mix: &mut Wave,
        (room, bus): (&mut Room, f32),
        stand: &Stand,
        feed: Option<&Feed>,
        scratch: &mut Scratch,
    ) -> Step {
        let stopping = self.control.is_stopping();
        let placed = self.control.placed();
        if !self.begun {
            // The first block has nothing to come from.
            self.now.level = placed.level;
            self.now.to = placed.to;
            self.now.spot = stand.spot(placed.to);
            self.now.air = self.control.air();
            self.now.heard = if self.heard { 1.0 } else { 0.0 };
        }
        let from = self.now;
        let air = self.control.air();
        let glide = |now: f32, to: f32| approach(now, to, per_block(0.0));
        let mut to = Moment {
            air: Air {
                middle: glide(from.air.middle, air.middle),
                high: glide(from.air.high, air.high),
                room: glide(from.air.room, air.room),
            },
            level: glide(from.level, placed.level),
            to: from.to,
            spot: from.spot,
            fade: if stopping {
                approach(from.fade, 0.0, per_block(load(&self.control.stop_fade)))
            } else {
                approach(from.fade, 1.0, per_block(self.start.fade_in))
            },
            heard: approach(
                from.heard,
                if self.heard { 1.0 } else { 0.0 },
                per_block(0.0),
            ),
        };
        let unheard = !self.heard && from.heard <= 0.0;
        let over = match &self.source {
            Source::Own(reel) => reel.at_end(),
            Source::Feed(_) => feed.is_none_or(Feed::is_over),
        };
        if over || (stopping && (unheard || !self.begun || from.fade <= 0.0)) {
            return Step::Ended;
        }
        if unheard {
            let ends = match &mut self.source {
                Source::Own(reel) => {
                    reel.pass(self.control.pitch());
                    reel.at_end()
                }
                Source::Feed(_) => feed.is_none_or(Feed::ends),
            };
            self.begun = true;
            self.now = Moment { heard: 0.0, ..to };
            return if ends { Step::Ended } else { Step::Unheard };
        }

        // Only now: it is not looked for while nobody hears the sound.
        if placed.to != from.to {
            to.to = placed.to;
            to.spot = stand.spot(placed.to);
        }

        // The block as it is played, or nothing decoded here yet.
        let [left, right] = &mut scratch.ears;
        let played = match &mut self.source {
            Source::Own(reel) => reel
                .play(self.control.pitch(), from.heard > 0.0)
                .map(|turn| {
                    reel.copy(&turn, 0, left, &mut scratch.samples);
                    let is_stereo = reel.channels() == 2;
                    if is_stereo {
                        reel.copy(&turn, 1, right, &mut scratch.samples);
                    }
                    if is_stereo && self.start.mono {
                        for (l, r) in left.iter_mut().zip(&*right) {
                            *l = 0.5 * (*l + r);
                        }
                    }
                    (!is_stereo || self.start.mono, reel.at_end())
                }),
            Source::Feed(tap) => feed.filter(|feed| feed.has_played()).map(|feed| {
                tap.hear(feed, [&mut *left, &mut *right], &mut scratch.tapped);
                (tap.is_mono(), feed.ends())
            }),
        };
        let Some((is_mono, ends)) = played else {
            if self.begun {
                self.now = Moment { heard: 0.0, ..to };
            }
            return Step::Unheard;
        };
        let ramp = |start: f32, end: f32| {
            let slope = (end - start) / BLOCK as f32;
            move |frame: usize| start + slope * frame as f32
        };
        if is_mono {
            self.muffle.play(left, from.air, to.air);
            let sent = [&from, &to].map(|m| m.air.room * m.loudness() * bus);
            if sent != [0.0; 2] {
                let gain = ramp(sent[0], sent[1]);
                for (i, (out, sample)) in room.sent.iter_mut().zip(&*left).enumerate() {
                    *out += sample * gain(i);
                }
                room.fed = true;
            }
        }
        for (ear, out) in mix.ears.iter_mut().enumerate() {
            let samples = if ear == 0 || is_mono { &*left } else { &*right };
            let gains = (from.ear(ear), to.ear(ear));
            if gains != (0.0, 0.0) {
                ramp_add(out, samples, gains.0, gains.1);
            }
        }
        if is_mono && stand.is_around() {
            self.play_around(mix, stand, (&from, &to), left, &mut scratch.delayed);
        }
        self.begun = true;
        self.now = to;
        if (stopping && to.fade <= 0.0) || ends {
            Step::Ended
        } else {
            Step::Mixed
        }
    }

    /// Add a block to the speakers around the head.
    fn play_around(
        &mut self,
        mix: &mut Wave,
        stand: &Stand,
        (from, to): (&Moment, &Moment),
        block: &[f32; BLOCK],
        [delayed, spare]: &mut [[f32; BLOCK]; 2],
    ) {
        let mut samples = [0.0; PAST + BLOCK];
        samples[..PAST].copy_from_slice(&*self.past);
        samples[PAST..].copy_from_slice(block);
        self.past.copy_from_slice(&samples[BLOCK..]);
        // The speakers it goes to, and those it comes from that are not among
        // them.
        let shares = |moment: &Moment| {
            moment
                .spot
                .around
                .map(|(speaker, gain)| (gain > 0.0, speaker))
        };
        let (before, after) = (shares(from), shares(to));
        let left = before.into_iter().filter(|on| !after.contains(on));
        let speakers = after.into_iter().chain(left);
        let mut on = [(0, (0.0, 0.0)); 6];
        let mut count = 0;
        for (_, speaker) in speakers.filter(|on| on.0) {
            let gains = (from.on(speaker), to.on(speaker));
            if gains != (0.0, 0.0) {
                on[count] = (usize::from(speaker), gains);
                count += 1;
            }
        }
        if count == 0 {
            return;
        }
        for ear in 0..2 {
            stand.delayed(&samples, (&from.spot, &to.spot), ear, delayed, spare);
            for (speaker, gains) in &on[..count] {
                mix.add_around(ear * SPEAKERS + speaker, delayed, *gains);
            }
        }
    }
}
