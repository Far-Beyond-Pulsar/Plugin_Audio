//! One playing sound: what plays, where it is in it, and the handle the game
//! changes it through.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::desk::Wave;
use crate::feed::{Feed, Tap, Tapped};
use crate::reel::{READ, Reel, Sound};
use crate::room::{Air, AirControl, Muffle, Room};
use crate::{BLOCK, RATE};

/// How loud a sound is in the left and the right ear: linear amplitude.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StereoGain {
    pub left: f32,
    pub right: f32,
}

impl StereoGain {
    /// The same level in both ears (a sound with no place in the world).
    pub fn centred(volume: f32) -> Self {
        Self {
            left: volume,
            right: volume,
        }
    }

    /// The louder of the two, for ranking voices.
    pub fn peak(self) -> f32 {
        self.left.max(self.right)
    }
}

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
    left: AtomicU32,
    right: AtomicU32,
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
    pub fn new(gain: StereoGain, pitch: f32, priority: f32) -> Arc<Self> {
        Arc::new(Self {
            left: AtomicU32::new(gain.left.to_bits()),
            right: AtomicU32::new(gain.right.to_bits()),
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

    pub fn set_gain(&self, gain: StereoGain) {
        store(&self.left, gain.left);
        store(&self.right, gain.right);
    }

    pub fn gain(&self) -> StereoGain {
        StereoGain {
            left: load(&self.left),
            right: load(&self.right),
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
        let loud = self.gain().peak().max(self.air().room);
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
    tapped: Tapped,
}

impl Default for Scratch {
    fn default() -> Self {
        Self {
            samples: [0.0; READ],
            ears: [[0.0; BLOCK]; 2],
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
    gain: StereoGain,
    air: Air,
    /// The fade in, and the fade out at a stop.
    fade: f32,
    /// Fades as the voice is heard or no more.
    level: f32,
}

impl Moment {
    fn loudness(&self) -> f32 {
        self.fade * self.level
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
                gain: StereoGain::default(),
                air: Air::CLEAR,
                // A plain start begins at its level: its attack is the sound's.
                fade: if start.fade_in > RAMP { 0.0 } else { 1.0 },
                level: 0.0,
            },
            muffle: Muffle::default(),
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
        self.now.level > 0.0
    }

    /// Go where the game wants the sound. Whether it is there.
    pub(crate) fn follow_bus(&mut self) -> bool {
        let wanted = self.control.bus();
        if !self.begun || self.now.level <= 0.0 {
            self.bus = wanted;
        }
        self.bus == wanted
    }

    /// Play one block, added to `mix` when the voice is heard, and to `room`
    /// as far as it fills it, at `bus` times its level. One that hears a
    /// `feed` takes its share of the block that one has just played.
    pub(crate) fn play(
        &mut self,
        mix: &mut Wave,
        (room, bus): (&mut Room, f32),
        feed: Option<&Feed>,
        scratch: &mut Scratch,
    ) -> Step {
        let step = self.advance(mix, (room, bus), feed, scratch);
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
        feed: Option<&Feed>,
        scratch: &mut Scratch,
    ) -> Step {
        let stopping = self.control.is_stopping();
        if !self.begun {
            // The first block has nothing to come from.
            self.now.gain = self.control.gain();
            self.now.air = self.control.air();
            self.now.level = if self.heard { 1.0 } else { 0.0 };
        }
        let from = self.now;
        let air = self.control.air();
        let glide = |now: f32, to: f32| approach(now, to, per_block(0.0));
        let to = Moment {
            air: Air {
                middle: glide(from.air.middle, air.middle),
                high: glide(from.air.high, air.high),
                room: glide(from.air.room, air.room),
            },
            gain: StereoGain {
                left: approach(from.gain.left, self.control.gain().left, per_block(0.0)),
                right: approach(from.gain.right, self.control.gain().right, per_block(0.0)),
            },
            fade: if stopping {
                approach(from.fade, 0.0, per_block(load(&self.control.stop_fade)))
            } else {
                approach(from.fade, 1.0, per_block(self.start.fade_in))
            },
            level: approach(
                from.level,
                if self.heard { 1.0 } else { 0.0 },
                per_block(0.0),
            ),
        };
        let unheard = !self.heard && from.level <= 0.0;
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
            self.now = Moment { level: 0.0, ..to };
            return if ends { Step::Ended } else { Step::Unheard };
        }

        // The block as it is played, or nothing decoded here yet.
        let [left, right] = &mut scratch.ears;
        let played = match &mut self.source {
            Source::Own(reel) => reel
                .play(self.control.pitch(), from.level > 0.0)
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
                self.now = Moment { level: 0.0, ..to };
            }
            return Step::Unheard;
        };
        let ramp = |start: f32, end: f32| {
            let slope = (end - start) / BLOCK as f32;
            move |frame: usize| start + slope * frame as f32
        };
        let ear = |ear: fn(StereoGain) -> f32| {
            ramp(
                ear(from.gain) * from.loudness(),
                ear(to.gain) * to.loudness(),
            )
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
        let [mix_left, mix_right] = mix;
        let gain = ear(|g| g.left);
        for (i, (out, sample)) in mix_left.iter_mut().zip(&*left).enumerate() {
            *out += sample * gain(i);
        }
        let gain = ear(|g| g.right);
        let right = if is_mono { left } else { right };
        for (i, (out, sample)) in mix_right.iter_mut().zip(&*right).enumerate() {
            *out += sample * gain(i);
        }
        self.begun = true;
        self.now = to;
        if (stopping && to.fade <= 0.0) || ends {
            Step::Ended
        } else {
            Step::Mixed
        }
    }
}
