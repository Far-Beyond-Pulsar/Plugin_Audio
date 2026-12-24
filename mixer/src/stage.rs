//! Where a sound with a direction goes on its way to the listener, for each
//! way of listening: how loud it is on the left and right, or which of the
//! speakers around the head get it, and when.

use std::f32::consts::{FRAC_PI_4, SQRT_2, TAU};

use quasar_dsp::vbap::VbapPanner;

use crate::BLOCK;
use crate::head::{self, Head, SPEAKERS};
use crate::wave::Wave;

/// What the game is listened to with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    /// Two speakers: sounds are placed between them.
    #[default]
    Speakers,
    /// Sounds are placed around the head.
    Headphones,
}

/// How loud a sound is, and where it comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Placed {
    /// Linear amplitude.
    pub level: f32,
    /// The direction it comes from: to the right, up and back of the
    /// listener. The shorter it is, the more the sound is all around, down to
    /// nothing for one with no place in the world.
    pub to: [f32; 3],
}

impl Placed {
    /// A sound with no place in the world.
    pub fn centred(level: f32) -> Self {
        Self {
            level,
            to: [0.0; 3],
        }
    }
}

/// Fractions of a sample a delay is told apart by.
const FINE: usize = 32;
/// Samples each sample of a delayed sound is made of.
const NEAR: usize = 8;
/// Samples of what a sound was before a block that its delays reach back to.
pub(crate) const PAST: usize = 64;

/// The shares of a sound at one direction.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Spot {
    /// How loud it is in each ear as it is.
    pub ears: [f32; 2],
    /// The speakers around the head that get it, and how loud.
    pub around: [(u8, f32); 3],
    /// When each ear gets it, in [`FINE`] parts of a sample.
    delays: [u16; 2],
}

/// Turns directions into shares.
pub(crate) struct Stand {
    /// What speakers around the head are panned and delayed by; without them
    /// there are only the left and the right.
    around: Option<Around>,
}

struct Around {
    head: Head,
    panner: VbapPanner,
    /// For each fraction of a sample.
    between: Box<[[f32; NEAR]; FINE]>,
    /// When each ear gets what the speakers of [`ROOM`] play.
    room: [[u16; 2]; ROOM.len()],
}

/// Speakers the room is heard from: around, and two of them higher up.
const ROOM: [u8; 8] = [1, 3, 5, 7, 9, 11, 12, 15];

impl Stand {
    /// The most [`Self::room`] says.
    pub const MOST_ROOM: usize = ROOM.len();

    pub fn new(stage: Stage) -> Self {
        let around = (stage == Stage::Headphones).then(|| {
            let (head, speakers) = (Head::new(), head::speakers());
            Around {
                panner: VbapPanner::new(&speakers, &[]),
                between: Box::new(std::array::from_fn(between)),
                room: ROOM.map(|speaker| fine(head.delays(speakers[usize::from(speaker)]))),
                head,
            }
        });
        Self { around }
    }

    pub fn is_around(&self) -> bool {
        self.around.is_some()
    }

    /// Where a sound that comes from `to` goes.
    pub fn spot(&self, to: [f32; 3]) -> Spot {
        let far = to.iter().map(|side| side * side).sum::<f32>().sqrt();
        if !far.is_finite() || far < 1e-4 {
            return Spot {
                ears: [1.0; 2],
                ..Spot::default()
            };
        }
        let Some(around) = &self.around else {
            let pan = to[0].clamp(-1.0, 1.0);
            let angle = (pan + 1.0) * FRAC_PI_4;
            // Scaled so that one in the middle is as loud as one with no place.
            return Spot {
                ears: [angle.cos() * SQRT_2, angle.sin() * SQRT_2],
                ..Spot::default()
            };
        };
        let to = to.map(|side| side / far);
        let there = far.min(1.0);
        let mut gains = [0.0; SPEAKERS];
        let up = to[1].clamp(-1.0, 1.0).asin();
        around.panner.gains(to[0].atan2(-to[2]), up, &mut gains);
        // Its speakers say nearly the same, so they add up as amplitudes do.
        let scale = there / gains.iter().sum::<f32>().max(1e-6);
        let mut spot = Spot {
            ears: [1.0 - there; 2],
            ..Spot::default()
        };
        let used = gains.iter().enumerate().filter(|(_, gain)| **gain > 0.0);
        for (share, (speaker, gain)) in spot.around.iter_mut().zip(used) {
            *share = (speaker as u8, gain * scale);
        }
        spot.delays = fine(around.head.delays(to));
        spot
    }

    /// `samples` (after the [`PAST`] ones before them) as they reach `ear`,
    /// going from where `from` says to where `to` does.
    pub fn delayed(
        &self,
        samples: &[f32; PAST + BLOCK],
        (from, to): (&Spot, &Spot),
        ear: usize,
        out: &mut [f32; BLOCK],
        spare: &mut [f32; BLOCK],
    ) {
        let Some(around) = &self.around else { return };
        around.delay(samples, to.delays[ear], out);
        if from.delays[ear] != to.delays[ear] {
            // From the one to the other, and not through all in between: a
            // sound that jumps does not whistle.
            around.delay(samples, from.delays[ear], spare);
            for (i, (out, before)) in out.iter_mut().zip(spare).enumerate() {
                let share = (i + 1) as f32 / BLOCK as f32;
                *out = *before + (*out - *before) * share;
            }
        }
    }

    /// How many signals that have nothing to do with each other a room is
    /// heard as.
    pub fn room(&self) -> usize {
        if self.is_around() { ROOM.len() } else { 2 }
    }

    /// Add the room's `at`th signal to `wave`. `samples` has the [`PAST`]
    /// ones before the block too.
    pub fn add_room(&self, at: usize, samples: &[f32; PAST + BLOCK], wave: &mut Wave) {
        let Some(around) = &self.around else {
            for (out, sample) in wave.ears[at].iter_mut().zip(&samples[PAST..]) {
                *out += sample;
            }
            return;
        };
        let speaker = ROOM[at] as usize;
        let gain = (ROOM.len() as f32).sqrt().recip();
        let mut out = [0.0; BLOCK];
        for (ear, delay) in around.room[at].into_iter().enumerate() {
            around.delay(samples, delay, &mut out);
            wave.add_around(ear * SPEAKERS + speaker, &out, (gain, gain));
        }
    }

    /// How loud what a speaker around the head plays is in its ear.
    pub fn loudness(&self) -> Option<&[[f32; SPEAKERS]; 2]> {
        self.around.as_ref().map(|around| &around.head.loudness)
    }

    /// What the ears hear of `wave`, into its `ears`.
    pub fn play(&mut self, wave: &mut Wave) {
        if let Some(around) = &mut self.around {
            around.head.play(wave);
        }
    }
}

impl Around {
    fn delay(&self, samples: &[f32; PAST + BLOCK], delay: u16, out: &mut [f32; BLOCK]) {
        let delay = usize::from(delay).min((PAST - NEAR) * FINE);
        let shares = &self.between[delay % FINE];
        // The newest sample that has a share, for the block's first one.
        let from = PAST - delay / FINE - (NEAR - 1);
        let near: [&[f32]; NEAR] = std::array::from_fn(|i| &samples[from + i..][..BLOCK]);
        for (i, out) in out.iter_mut().enumerate() {
            let mut sum = 0.0;
            for (near, share) in near.iter().zip(shares) {
                sum += near[i] * share;
            }
            *out = sum;
        }
    }
}

/// Delays in samples as they are kept.
fn fine(delays: [f32; 2]) -> [u16; 2] {
    delays.map(|delay| (delay * FINE as f32).round() as u16)
}

/// The shares of [`NEAR`] samples in one that lies between two of them:
/// `fraction` parts of [`FINE`] before the fifth. That makes every delay three
/// samples longer than asked, which nobody can tell.
fn between(fraction: usize) -> [f32; NEAR] {
    let fraction = fraction as f32 / FINE as f32;
    let middle = (NEAR / 2) as f32 - fraction;
    let shares: [f32; NEAR] = std::array::from_fn(|i| {
        let away = i as f32 - middle;
        let wave = if away == 0.0 {
            1.0
        } else {
            (away * std::f32::consts::PI).sin() / (away * std::f32::consts::PI)
        };
        let half = NEAR as f32 / 2.0;
        let window = if away.abs() < half {
            // Blackman's, a little wider than it reaches.
            let x = away / (half + 0.5) * 0.5 + 0.5;
            0.42 - 0.5 * (TAU * x).cos() + 0.08 * (2.0 * TAU * x).cos()
        } else {
            0.0
        };
        wave * window
    });
    let all: f32 = shares.iter().sum();
    shares.map(|share| share / all)
}
