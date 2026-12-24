//! One playing sound: what plays, where it is in it, and the handle the game
//! changes it through.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::desk::Wave;
use crate::room::{Air, AirControl, Muffle, Room};
use crate::stream::StreamReader;
use crate::{BLOCK, Clip, RATE};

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

/// What a voice plays.
pub enum Sound {
    Clip(Arc<Clip>),
    Stream(StreamReader),
    /// Nothing, for as long as a sound of this many frames takes: a session
    /// with no device keeps time without decoding anything.
    Silence(u64),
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

/// The most frames of a sound one block reads: the fastest pitch, and one
/// frame before and two after for the interpolation.
pub(crate) const READ: usize = BLOCK * 4 + 4;

/// Room the mixer lends each voice in turn.
pub(crate) struct Scratch {
    left: [f32; READ],
    right: [f32; READ],
    /// A sound that is not at its own speed, at the mixer's.
    bent: [[f32; BLOCK]; 2],
}

impl Default for Scratch {
    fn default() -> Self {
        Self {
            left: [0.0; READ],
            right: [0.0; READ],
            bent: [[0.0; BLOCK]; 2],
        }
    }
}

/// A playing sound, owned by the mixer.
pub struct Voice {
    pub(crate) control: Arc<VoiceControl>,
    sound: Sound,
    start: Start,
    /// Frames of the sound played; a loop counts on.
    position: f64,
    now: Moment,
    muffle: Muffle,
    /// The bus it is in: one it is to change is left silent first.
    pub(crate) bus: u32,
    /// Chosen to be heard.
    pub(crate) heard: bool,
    begun: bool,
    /// A stream that had nothing to give where it was heard: it waits there.
    dry: bool,
}

/// How a voice sounds at the edge of a block; within one it goes evenly from
/// one to the next.
#[derive(Clone, Copy)]
struct Moment {
    step: f64,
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
    pub fn new(control: Arc<VoiceControl>, mut sound: Sound, start: Start) -> Self {
        if start.from > 0.0
            && let Sound::Stream(stream) = &mut sound
        {
            // Its first read then says where to decode from.
            stream.suspend();
        }
        Self {
            now: Moment {
                step: 1.0,
                gain: StereoGain::default(),
                air: Air::CLEAR,
                // A plain start begins at its level: its attack is the sound's.
                fade: if start.fade_in > RAMP { 0.0 } else { 1.0 },
                level: 0.0,
            },
            muffle: Muffle::default(),
            bus: control.bus(),
            control,
            sound,
            start,
            position: (start.from.max(0.0) * f64::from(RATE)).round(),
            heard: false,
            begun: false,
            dry: false,
        }
    }

    /// Frames of the sound, when known.
    fn length(&self) -> Option<u64> {
        match &self.sound {
            Sound::Clip(clip) => Some(clip.frames() as u64),
            Sound::Stream(stream) => stream.length(),
            Sound::Silence(frames) => Some(*frames),
        }
    }

    /// Go where the game wants the sound. Whether it is there.
    pub(crate) fn follow_bus(&mut self) -> bool {
        let wanted = self.control.bus();
        if !self.begun || self.now.level <= 0.0 {
            self.bus = wanted;
        }
        self.bus == wanted
    }

    fn at_end(&self) -> bool {
        match self.length() {
            Some(0) => true,
            Some(length) => !self.start.looping && self.position >= length as f64,
            None => false,
        }
    }

    /// Play one block, added to `mix` when the voice is heard, and to `room`
    /// as far as it fills it, at `bus` times its level.
    pub(crate) fn play(
        &mut self,
        mix: &mut Wave,
        (room, bus): (&mut Room, f32),
        scratch: &mut Scratch,
    ) -> Step {
        let step = self.advance(mix, (room, bus), scratch);
        self.control
            .mixed
            .store(step == Step::Mixed, Ordering::Relaxed);
        self.control
            .position
            .store(self.position.to_bits(), Ordering::Relaxed);
        if step == Step::Ended {
            self.control.finish();
        }
        step
    }

    fn advance(
        &mut self,
        mix: &mut Wave,
        (room, bus): (&mut Room, f32),
        scratch: &mut Scratch,
    ) -> Step {
        let stopping = self.control.is_stopping();
        if !self.begun {
            // The first block has nothing to come from.
            self.now.step = f64::from(self.control.pitch());
            self.now.gain = self.control.gain();
            self.now.air = self.control.air();
            self.now.level = if self.heard { 1.0 } else { 0.0 };
        }
        let from = self.now;
        let air = self.control.air();
        let glide = |now: f32, to: f32| approach(now, to, per_block(0.0));
        let to = Moment {
            step: f64::from(self.control.pitch()),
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
        if self.at_end() || (stopping && (unheard || !self.begun || from.fade <= 0.0)) {
            return Step::Ended;
        }
        // The block's speed goes evenly from the last one's to the new one.
        let bend = (to.step - from.step) / BLOCK as f64;
        let travel = move |frame: f64| frame * from.step + 0.5 * frame * (frame - 1.0) * bend;
        let end = self.position + travel(BLOCK as f64);

        if unheard || matches!(self.sound, Sound::Silence(_)) {
            if let Sound::Stream(stream) = &mut self.sound {
                stream.suspend();
            }
            self.dry = false;
            self.begun = true;
            self.now = Moment { level: 0.0, ..to };
            self.position = end;
            return if self.at_end() {
                Step::Ended
            } else {
                Step::Unheard
            };
        }

        let first = self.position.floor() as i64 - 1;
        let count = ((end.ceil() as i64 + 2 - first) as usize).min(READ);
        let (left, right) = (&mut scratch.left[..count], &mut scratch.right[..count]);
        let channels = match &mut self.sound {
            Sound::Clip(clip) => {
                clip.read(first, self.start.looping, left, right);
                clip.channels()
            }
            Sound::Stream(stream) => {
                if !stream.read(first, left, right) {
                    // Nothing decoded here yet. A sound that has not begun
                    // waits for its first frame and one that ran dry waits
                    // where it is; one heard again goes on until it catches
                    // up.
                    self.dry |= from.level > 0.0;
                    if self.begun {
                        self.now = Moment { level: 0.0, ..to };
                        if !self.dry {
                            self.position = end;
                        }
                    }
                    return Step::Unheard;
                }
                stream.channels()
            }
            Sound::Silence(_) => return Step::Unheard,
        };
        if channels == 2 && self.start.mono {
            for (l, r) in left.iter_mut().zip(&*right) {
                *l = 0.5 * (*l + r);
            }
        }
        let is_mono = channels != 2 || self.start.mono;
        let offset = self.position - first as f64;
        let bent = bend != 0.0 || to.step != 1.0 || offset != 1.0;
        let [bent_left, bent_right] = &mut scratch.bent;
        // The block as it is played. At its own speed a sound is not
        // resampled.
        let (left, right): (&mut [f32; BLOCK], &mut [f32; BLOCK]) = if bent {
            let path = Path::new(offset, from.step, bend, count);
            path.along(left, bent_left);
            if !is_mono {
                path.along(right, bent_right);
            }
            (bent_left, bent_right)
        } else {
            (own_speed(left), own_speed(right))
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
        self.dry = false;
        self.begun = true;
        self.now = to;
        self.position = end;
        if (stopping && to.fade <= 0.0) || self.at_end() {
            Step::Ended
        } else {
            Step::Mixed
        }
    }
}

/// The block's samples among those that were read for it: all but the one
/// before it and those after.
fn own_speed(samples: &mut [f32]) -> &mut [f32; BLOCK] {
    samples[1..]
        .first_chunk_mut()
        .expect("a block and more is read")
}

/// Where in a sound's samples each frame of a block falls when it is not
/// played at its own speed.
struct Path {
    /// The sample before each frame, and how far the frame is past it.
    whole: [u32; BLOCK],
    part: [f32; BLOCK],
}

impl Path {
    /// From `offset` on, at `step` samples a frame that grows by `bend` each
    /// frame, within `count` samples.
    fn new(offset: f64, step: f64, bend: f64, count: usize) -> Self {
        // In 32.32 fixed point, which a processor steps through faster than
        // it turns numbers into indices, and exact to a ten-millionth here.
        const ONE: f64 = (1u64 << 32) as f64;
        let (mut at, mut step) = ((offset * ONE) as i64, (step * ONE) as i64);
        let bend = (bend * ONE) as i64;
        let last = count.saturating_sub(3) as u32;
        let mut path = Self {
            whole: [0; BLOCK],
            part: [0.0; BLOCK],
        };
        for (whole, part) in path.whole.iter_mut().zip(&mut path.part) {
            *whole = ((at >> 32) as u32).clamp(1, last);
            *part = (at as u32 >> 1) as i32 as f32 * (1.0 / (1u32 << 31) as f32);
            at += step;
            step += bend;
        }
        path
    }

    /// `samples` at each frame, on the cubic (Catmull-Rom) curve through the
    /// four around it.
    fn along(&self, samples: &[f32], out: &mut [f32; BLOCK]) {
        const LANES: usize = 16;
        let frames = self
            .whole
            .chunks_exact(LANES)
            .zip(self.part.chunks_exact(LANES));
        for (out, (whole, part)) in out.chunks_exact_mut(LANES).zip(frames) {
            // Gathered first, so that the arithmetic runs on many at a time.
            let mut near = [[0.0f32; LANES]; 4];
            for (lane, whole) in whole.iter().enumerate() {
                let whole = *whole as usize;
                if let Some([a, b, c, d]) = samples.get(whole - 1..whole + 3) {
                    near[0][lane] = *a;
                    near[1][lane] = *b;
                    near[2][lane] = *c;
                    near[3][lane] = *d;
                }
            }
            let [a, b, c, d] = &near;
            for (lane, (out, t)) in out.iter_mut().zip(part).enumerate() {
                let (a, b, c, d) = (a[lane], b[lane], c[lane], d[lane]);
                let one = 0.5 * (c - a);
                let two = a - 2.5 * b + 2.0 * c - 0.5 * d;
                let three = 0.5 * (d - a) + 1.5 * (b - c);
                *out = ((three * t + two) * t + one) * t + b;
            }
        }
    }
}
const _: () = assert!(BLOCK.is_multiple_of(16));
