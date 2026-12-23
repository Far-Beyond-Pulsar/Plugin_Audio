//! One playing sound: what plays, where it is in it, and the handle the game
//! changes it through.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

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

fn load(bits: &AtomicU32) -> f32 {
    f32::from_bits(bits.load(Ordering::Relaxed))
}

fn store(bits: &AtomicU32, value: f32) {
    bits.store(value.to_bits(), Ordering::Relaxed);
}

/// What the game changes about a playing sound, and what it reads back.
/// Lock-free: the mixer reads it once per block.
#[derive(Debug)]
pub struct VoiceControl {
    left: AtomicU32,
    right: AtomicU32,
    pitch: AtomicU32,
    priority: AtomicU32,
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
            pitch: AtomicU32::new(pitch.to_bits()),
            priority: AtomicU32::new(priority.to_bits()),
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

    /// What the sound is ranked by when more are audible than are mixed.
    pub(crate) fn score(&self) -> f32 {
        let score = self.gain().peak() * load(&self.priority);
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
}

/// Seconds a change of level takes when no fade is asked for: long enough
/// not to click, short enough to follow a turning head.
const RAMP: f32 = 0.012;

/// The largest change of level per block for a full swing over `seconds`.
fn per_block(seconds: f32) -> f32 {
    let seconds = if seconds.is_finite() { seconds } else { 0.0 };
    BLOCK as f32 / (seconds.max(RAMP) * RATE as f32)
}

fn approach(current: f32, target: f32, step: f32) -> f32 {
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
}

impl Default for Scratch {
    fn default() -> Self {
        Self {
            left: [0.0; READ],
            right: [0.0; READ],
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
    pub fn new(control: Arc<VoiceControl>, sound: Sound, start: Start) -> Self {
        Self {
            now: Moment {
                step: 1.0,
                gain: StereoGain::default(),
                // A plain start begins at its level: its attack is the sound's.
                fade: if start.fade_in > RAMP { 0.0 } else { 1.0 },
                level: 0.0,
            },
            control,
            sound,
            start,
            position: 0.0,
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

    fn at_end(&self) -> bool {
        match self.length() {
            Some(0) => true,
            Some(length) => !self.start.looping && self.position >= length as f64,
            None => false,
        }
    }

    /// Play one block, added to `mix` when the voice is heard.
    pub(crate) fn play(&mut self, mix: &mut [[f32; BLOCK]; 2], scratch: &mut Scratch) -> Step {
        let step = self.advance(mix, scratch);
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

    fn advance(&mut self, mix: &mut [[f32; BLOCK]; 2], scratch: &mut Scratch) -> Step {
        let stopping = self.control.is_stopping();
        if !self.begun {
            // The first block has nothing to come from.
            self.now.step = f64::from(self.control.pitch());
            self.now.gain = self.control.gain();
            self.now.level = if self.heard { 1.0 } else { 0.0 };
        }
        let from = self.now;
        let to = Moment {
            step: f64::from(self.control.pitch()),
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
        let right: &[f32] = if channels == 2 && !self.start.mono {
            right
        } else {
            left
        };
        let gains = |ear: fn(StereoGain) -> f32| {
            let start = ear(from.gain) * from.loudness();
            let slope = (ear(to.gain) * to.loudness() - start) / BLOCK as f32;
            move |frame: usize| start + slope * frame as f32
        };
        let gains = (gains(|g| g.left), gains(|g| g.right));
        let offset = self.position - first as f64;
        let [mix_left, mix_right] = mix;
        if bend == 0.0 && to.step == 1.0 && offset == 1.0 {
            // At its own speed a sound is copied, not resampled.
            for (i, (out, sample)) in mix_left.iter_mut().zip(&left[1..]).enumerate() {
                *out += sample * gains.0(i);
            }
            for (i, (out, sample)) in mix_right.iter_mut().zip(&right[1..]).enumerate() {
                *out += sample * gains.1(i);
            }
        } else {
            for (i, (l, r)) in mix_left.iter_mut().zip(mix_right).enumerate() {
                let at = offset + travel(i as f64);
                let whole = (at as usize).clamp(1, count - 3);
                let curve = curve((at - whole as f64) as f32);
                *l += along(&left[whole - 1..], curve) * gains.0(i);
                *r += along(&right[whole - 1..], curve) * gains.1(i);
            }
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

/// The weights of four samples on their cubic (Catmull-Rom) curve, `t` of the
/// way from the second to the third.
#[inline]
fn curve(t: f32) -> [f32; 4] {
    [
        t * (t * (1.0 - 0.5 * t) - 0.5),
        1.0 + t * t * (1.5 * t - 2.5),
        t * (0.5 + t * (2.0 - 1.5 * t)),
        t * t * (0.5 * t - 0.5),
    ]
}

#[inline]
fn along(samples: &[f32], curve: [f32; 4]) -> f32 {
    samples.iter().zip(curve).map(|(s, w)| s * w).sum()
}
