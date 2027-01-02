//! Thunder: what is heard of the lightning that `pulsar_air` tells of.
//!
//! A bolt heats the air along all of its crooked way at once, and each piece of
//! that way sends out the same short shock (an N-wave). What is near is heard
//! first, so the way's shape becomes the sound: what one sees from the side
//! claps, and what comes nearer or goes away rolls. H. S. Ribner and
//! D. Roy added up thunder in this way ("Acoustics of thunder", 1982).
//!
//! The farther the sound came, the longer its shocks are and the more of their
//! treble the air took. So each piece is made for how far it is away, and a
//! close bolt cracks where a far one rumbles.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

use std::fmt;

use glam::{DVec3, IVec3, Vec3};
use pulsar_air::lightning::{self, Flash};
use pulsar_scenedb::World;
use pulsar_world_registry::ViewPose;
use quasar_audio::RATE;

use crate::asset::Asset;
use crate::component::{Place, Sound};
use crate::graph::Parameters;
use crate::mixer::AMBIENCE;
use crate::music::Time;

/// Metres from which thunder is heard at most. Beyond, the air bends it up and
/// away from the ground.
pub const HEARD: f64 = 22_000.0;
/// Over the last of them it goes, m.
const GOES: f32 = 6_000.0;
/// Metres of the piece of a way that is one shock.
const PIECE: f32 = 3.0;
/// How far to the side the middle of each part of a way is, of the part's
/// length.
const CROOKED: f32 = 0.18;
/// The way in the clouds, from its middle to one end, m, and how loud it is next
/// to the bolt under them.
const IN_CLOUDS: (f32, f32) = (2_000.0, 0.35);
/// Branches of a bolt, how long each is of it and how loud.
const BRANCHES: (u32, f32, f32) = (3, 0.25, 0.4);
/// Seconds that a usual shock lasts 100 m away.
const LASTS: f32 = 0.006;
/// Seconds in which it rises after 1 km. In still air it takes its square root
/// of the way: what is lost of each frequency grows with its square.
const RISES: f32 = 4.0e-4;
/// How loud a metre of a bolt is one metre away: a usual one 100 m away is as
/// loud as a sound gets, and one 4 km away a tenth of it.
const LOUD: f32 = 13.0;

/// The thunder of a flash, as it is heard at one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Thunder {
    seed: u64,
    /// The flash from there, in whole metres.
    at: IVec3,
    ground: Option<IVec3>,
    /// In hundredths of a usual one.
    strength: u32,
}

/// A piece of a flash's way.
struct Piece {
    /// Metres away.
    far: f32,
    loud: f32,
}

impl fmt::Display for Thunder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Thunder of {:.0} m away", self.nearest().length())
    }
}

/// Numbers that follow from a seed.
struct Dice(u64);

impl Dice {
    /// From -1 to 1.
    fn roll(&mut self) -> f32 {
        let next = crate::cue::roll(&mut self.0);
        (next >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    }

    /// A direction, and up to so much of it.
    fn way(&mut self) -> Vec3 {
        loop {
            let way = Vec3::from_array(std::array::from_fn(|_| self.roll()));
            if way.length_squared() <= 1.0 {
                return way;
            }
        }
    }
}

/// The crooked way from `from` to `to`, as the ends of its pieces, `from` first.
/// Each half of it is as crooked as the whole, as lightning is.
fn way(from: Vec3, to: Vec3, dice: &mut Dice) -> Vec<Vec3> {
    let mut ends = vec![from, to];
    let mut piece = from.distance(to);
    while piece > PIECE {
        let mut finer = Vec::with_capacity(2 * ends.len());
        for pair in ends.windows(2) {
            let side = dice.way() * CROOKED * pair[0].distance(pair[1]);
            finer.extend([pair[0], 0.5 * (pair[0] + pair[1]) + side]);
        }
        finer.push(to);
        ends = finer;
        piece *= 0.5;
    }
    ends
}

/// From 0 to 1 while `x` goes from -1 to 1.
fn rise(x: f32) -> f32 {
    let x = x.clamp(-1.0, 1.0);
    0.5 + x * (0.75 - 0.25 * x * x)
}

impl Thunder {
    /// What `flash` sounds like at `ear`. None where nobody hears it.
    pub fn of(flash: &Flash, ear: DVec3) -> Option<Self> {
        let whole = |place: DVec3| (place - ear).round().as_ivec3();
        let thunder = Self {
            seed: flash.seed,
            at: whole(flash.at),
            ground: flash.ground.map(whole),
            strength: (flash.strength.clamp(0.1, 10.0) * 100.0) as u32,
        };
        let far = f64::from(thunder.nearest().length());
        (far < HEARD).then_some(thunder)
    }

    /// Where it comes from: what is nearest of the straight way of its bolt.
    pub fn nearest(&self) -> Vec3 {
        let at = self.at.as_vec3();
        let along = self.ground.map_or(Vec3::ZERO, |g| g.as_vec3() - at);
        let share = -at.dot(along) / along.length_squared().max(1.0);
        at + along * share.clamp(0.0, 1.0)
    }

    fn pieces(&self) -> Vec<Piece> {
        let mut dice = Dice(self.seed);
        let mut pieces = Vec::new();
        let mut add = |ends: &[Vec3], loud: f32| {
            pieces.extend(ends.windows(2).map(|pair| Piece {
                // Nobody is nearer than that and hears more.
                far: pair[0].midpoint(pair[1]).length().max(10.0),
                loud: loud * pair[0].distance(pair[1]),
            }));
        };
        let at = self.at.as_vec3();
        if let Some(ground) = self.ground {
            let ground = ground.as_vec3();
            let bolt = way(at, ground, &mut dice);
            add(&bolt, 1.0);
            let (count, long, loud) = BRANCHES;
            for _ in 0..count {
                let begins = (0.45 + 0.35 * dice.roll()) * bolt.len() as f32;
                let begins = bolt[begins as usize];
                let length = long * at.distance(ground);
                let down = (ground - at).normalize_or_zero() + dice.way();
                let branch = way(begins, begins + down * length, &mut dice);
                add(&branch, loud);
            }
        }
        // In the clouds it goes any way.
        let (half, loud) = IN_CLOUDS;
        let along = dice.way().normalize_or(Vec3::X) * half;
        for end in [along, -along] {
            add(&way(at, at + end, &mut dice), loud);
        }
        pieces
    }

    /// Metres that its first sound comes from.
    pub fn first(&self) -> f32 {
        let far = self.pieces().into_iter().map(|piece| piece.far);
        far.fold(f32::INFINITY, f32::min)
    }

    /// All of it, from when its first sound arrives, at [`RATE`].
    pub fn sound(&self) -> Vec<f32> {
        let rate = RATE as f32;
        let strength = self.strength as f32 * 0.01;
        let pieces = self.pieces();
        let ends = pieces
            .iter()
            .map(|piece| piece.far)
            .fold((f32::INFINITY, 0.0f32), |(near, far), at| {
                (near.min(at), far.max(at))
            });
        let speed = Flash::THUNDER as f32;
        let mut once =
            vec![0.0f32; ((ends.1 - ends.0) / speed * rate) as usize + RATE as usize / 5];
        for Piece { far, loud } in pieces {
            let lasts = LASTS * strength.sqrt() * (far * 0.01).powf(0.1) * rate;
            let rises = RISES * (far * 0.001).sqrt() * rate + 0.5;
            let loud = LOUD * strength.sqrt() * loud / far;
            // Its middle, after a way that the first one has not yet risen in.
            let begins = (far - ends.0) / speed * rate + rises.min(0.05 * rate);
            let first = (begins - rises).max(0.0) as usize;
            let last = ((begins + lasts + rises) as usize + 1).min(once.len());
            for (at, sample) in once[..last].iter_mut().enumerate().skip(first) {
                let since = at as f32 - begins;
                let shock = rise(since / rises) - rise((since - lasts) / rises);
                *sample += loud * shock * (1.0 - 2.0 * since / lasts);
            }
        }
        let flash = Flash {
            seed: self.seed,
            age: 0.0,
            at: DVec3::ZERO,
            ground: None,
            strength,
        };
        let strokes: Vec<(usize, f32)> = flash
            .strokes()
            .map(|(began, part)| ((began * rate) as usize, part))
            .collect();
        let last = strokes.last().map_or(0, |(began, _)| *began);
        let mut sound = vec![0.0f32; once.len() + last];
        for (began, part) in strokes {
            for (sample, more) in sound[began..].iter_mut().zip(&once) {
                *sample += part * more;
            }
        }
        let goes = ((HEARD as f32 - ends.0) / GOES).clamp(0.0, 1.0);
        for sample in &mut sound {
            // Ears and speakers give in to what is too loud.
            *sample = (*sample * goes).tanh();
        }
        sound
    }
}

/// How much of thunder is all around, and not from its side: it is as wide as
/// its bolt.
const AROUND: f32 = 0.3;
/// How many times as loud as it is it counts when more is heard than is mixed.
const PRIORITY: f32 = 4.0;

/// Thunder that is on its way to the listener of a session.
#[derive(Default)]
pub struct OnItsWay {
    /// The flashes that were seen and are not over.
    seen: Vec<u64>,
    coming: Vec<Coming>,
}

struct Coming {
    thunder: Thunder,
    /// Seconds until it is there.
    left: f64,
    from: DVec3,
}

impl OnItsWay {
    /// Go on for `seconds`: the thunder that arrives, and what will arrive later
    /// and may be made until then.
    pub fn go_on(
        &mut self,
        world: &World,
        ear: &ViewPose,
        seconds: f64,
    ) -> (Vec<Sound>, Vec<Asset>) {
        let ear = DVec3::from_array(ear.position);
        let mut flashes = Vec::new();
        lightning::around(world, ear, HEARD, 0.0..Flash::LASTS, &mut flashes);
        self.with(&flashes, ear, seconds)
    }

    /// The same, for the `flashes` that are not over.
    fn with(&mut self, flashes: &[Flash], ear: DVec3, seconds: f64) -> (Vec<Sound>, Vec<Asset>) {
        let is_new = |flash: &&Flash| !self.seen.contains(&flash.seed);
        let new = flashes.iter().filter(is_new).filter_map(|flash| {
            let thunder = Thunder::of(flash, ear)?;
            Some(Coming {
                left: f64::from(thunder.first()) / Flash::THUNDER - f64::from(flash.age) + seconds,
                from: ear + thunder.nearest().as_dvec3(),
                thunder,
            })
        });
        let before = self.coming.len();
        self.coming.extend(new);
        let later = self.coming[before..].iter();
        let later = later.map(|coming| Asset::Thunder(coming.thunder)).collect();
        self.seen = flashes.iter().map(|flash| flash.seed).collect();
        let mut heard = Vec::new();
        self.coming.retain_mut(|coming| {
            coming.left -= seconds;
            let is_there = coming.left <= 0.0;
            if is_there {
                heard.push(coming.sound(ear));
            }
            !is_there
        });
        (heard, later)
    }
}

impl Coming {
    fn sound(&self, ear: DVec3) -> Sound {
        // How loud it is so far away is in the sound itself.
        let far = self.from.distance(ear).max(1.0) as f32;
        Sound {
            asset: Asset::Thunder(self.thunder),
            channel: 0,
            volume: 1.0,
            pitch: 1.0,
            priority: PRIORITY,
            looping: false,
            fade_in: 0.0,
            place: Place::Point {
                position: self.from.to_array(),
                min_distance: far / (1.0 - AROUND),
                max_distance: 1.0e6,
                ignores_walls: false,
            },
            bus: AMBIENCE.to_owned(),
            parameters: Parameters::new(),
            on: Time::Now,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One `far` away from an ear at the origin, from 3 km up to the ground.
    fn bolt(seed: u64, far: f64) -> Flash {
        Flash {
            seed,
            age: 0.0,
            at: DVec3::new(far + 500.0, 3_000.0, 200.0),
            ground: Some(DVec3::new(far, 0.0, 0.0)),
            strength: 1.0,
        }
    }

    struct Heard {
        peak: f32,
        /// How much of it is treble: the energy of its steps from sample to sample
        /// next to its own.
        sharp: f32,
        /// Hz: how often it changes sides.
        high: f32,
    }

    fn heard(far: f64) -> Heard {
        let count = 6;
        let mut sum = Heard {
            peak: 0.0,
            sharp: 0.0,
            high: 0.0,
        };
        for seed in 0..count {
            let thunder = Thunder::of(&bolt(seed, far), DVec3::ZERO).expect("one that is heard");
            let sound = thunder.sound();
            assert!(sound.iter().all(|sample| sample.abs() <= 1.0));
            let all: f32 = sound.iter().map(|sample| sample * sample).sum();
            let mut before = 0.0;
            let loud: Vec<f32> = sound
                .iter()
                .copied()
                .filter(|sample| {
                    before += sample * sample / all;
                    (0.1..0.9).contains(&before)
                })
                .collect();
            let long = loud.len() as f32 / RATE as f32;
            let turns = loud.windows(2).filter(|pair| pair[0] * pair[1] < 0.0);
            sum.high += turns.count() as f32 / (2.0 * long) / count as f32;
            let peak = sound.iter().fold(0.0f32, |most, s| most.max(s.abs()));
            let jumps = sound.windows(2).map(|pair| (pair[1] - pair[0]).powi(2));
            sum.sharp += jumps.sum::<f32>() / all / count as f32;
            sum.peak += peak / count as f32;
        }
        sum
    }

    /// The farther a bolt, the quieter and lower is its thunder, and a close one
    /// cracks.
    /// `THUNDER_DUMP` writes what is heard as WAV files.
    #[test]
    fn far_thunder_is_quieter_and_lower() {
        let places = [100.0, 1_000.0, 4_000.0, 12_000.0];
        let all = places.map(|far| {
            let heard = heard(far);
            let Heard { peak, sharp, high } = heard;
            println!("{far} m: at most {peak:.3}, {sharp:.5} treble, {high:.0} Hz");
            heard
        });
        for pair in all.windows(2) {
            assert!(pair[1].peak < pair[0].peak);
            assert!(pair[1].high < pair[0].high);
        }
        assert!(all[0].sharp > 3.0 * all[2].sharp);
        // Thunder has most of its sound around 100 Hz.
        assert!((60.0..250.0).contains(&all[2].high), "{} Hz", all[2].high);
        // As a line it would be 3.5 times weaker, as a point 12 times and the air
        // takes some more.
        let weaker = all[1].peak / all[3].peak;
        assert!((3.5..20.0).contains(&weaker), "{weaker}");
        if let Some(to) = std::env::var_os("THUNDER_DUMP") {
            for far in places {
                let sound = Thunder::of(&bolt(3, far), DVec3::ZERO).unwrap().sound();
                let name = format!("thunder-{far}m.wav");
                std::fs::write(std::path::Path::new(&to).join(name), wav(&sound)).unwrap();
            }
        }
    }

    fn wav(sound: &[f32]) -> Vec<u8> {
        let data = 2 * sound.len() as u32;
        let mut file = b"RIFF".to_vec();
        file.extend((36 + data).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16u32.to_le_bytes());
        file.extend([1u16, 1].map(u16::to_le_bytes).concat());
        file.extend([RATE, 2 * RATE].map(u32::to_le_bytes).concat());
        file.extend([2u16, 16].map(u16::to_le_bytes).concat());
        file.extend(b"data");
        file.extend(data.to_le_bytes());
        file.extend(
            sound
                .iter()
                .flat_map(|s| ((s * 32767.0) as i16).to_le_bytes()),
        );
        file
    }

    /// Each flash is heard once, as much later as its sound takes.
    #[test]
    fn thunder_comes_after_its_lightning() {
        const FRAME: f64 = 1.0 / 60.0;
        let mut on_its_way = OnItsWay::default();
        let (near, far) = (bolt(1, 700.0), bolt(2, 5_000.0));
        let too_far = bolt(3, 30_000.0);
        let mut heard = Vec::new();
        for frame in 0..1_500 {
            let now = f64::from(frame) * FRAME;
            let flashes: Vec<Flash> = [near, far, too_far]
                .into_iter()
                .filter(|_| now < f64::from(Flash::LASTS))
                .map(|flash| Flash {
                    age: now as f32,
                    ..flash
                })
                .collect();
            let (sounds, later) = on_its_way.with(&flashes, DVec3::ZERO, FRAME);
            assert_eq!(later.len(), if frame == 0 { 2 } else { 0 });
            heard.extend(sounds.into_iter().map(|sound| (now, sound)));
        }
        let times: Vec<f64> = heard.iter().map(|(at, _)| *at).collect();
        assert_eq!(times.len(), 2, "{times:?}");
        for (at, far) in times.iter().zip([700.0, 5_000.0]) {
            // A crooked bolt may come nearer than where it strikes.
            let meant = far / Flash::THUNDER;
            assert!(
                *at < meant + 0.05 && *at > 0.75 * meant - 0.3,
                "{at} of {meant}"
            );
        }
        let Place::Point { position, .. } = heard[0].1.place else {
            panic!("it comes from somewhere");
        };
        assert!(position[0] > 600.0, "{position:?}");
    }
}
