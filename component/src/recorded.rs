//! The recordings that come with the engine: steps on each surface, and what
//! things of each material sound like when they hit something.
//!
//! They are cut from field recordings that their authors gave to everyone
//! (`sounds/SOURCES.md`). Each comes in some takes, so that the same step
//! twice is not the same sound twice.

use std::fmt;
use std::io::Cursor;

use quasar_audio::SoundReader;

use crate::surface::Surface;

macro_rules! banks {
    ($($bank:ident, $name:literal: $($take:literal)*;)*) => {
        /// The takes of one step or hit.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Bank {
            $($bank,)*
        }

        impl Bank {
            pub const ALL: &'static [Self] = &[$(Self::$bank),*];

            /// What a sound graph calls it.
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$bank => $name,)*
                }
            }

            fn files(self) -> &'static [&'static [u8]] {
                match self {
                    $(Self::$bank => &[$(
                        include_bytes!(concat!("../sounds/", $name, "_", $take, ".ogg")),
                    )*],)*
                }
            }
        }
    };
}

banks! {
    StepAsphalt, "step_asphalt": 1 2 3 4 5 6;
    StepCloth, "step_cloth": 1 2 3 4 5 6;
    StepConcrete, "step_concrete": 1 2 3 4 5 6;
    StepDirt, "step_dirt": 1 2 3 4 5 6;
    StepGlass, "step_glass": 1 2 3 4 5 6;
    StepGrass, "step_grass": 1 2 3 4 5 6;
    StepGravel, "step_gravel": 1 2 3 4 5 6;
    StepIce, "step_ice": 1 2 3 4 5 6;
    StepMetal, "step_metal": 1 2 3 4 5 6;
    StepMud, "step_mud": 1 2 3 4 5 6;
    StepPlastic, "step_plastic": 1 2 3 4 5 6;
    StepRubber, "step_rubber": 1 2 3 4 5 6;
    StepSand, "step_sand": 1 2 3 4 5 6;
    StepSnow, "step_snow": 1 2 3 4 5 6;
    StepStone, "step_stone": 1 2 3 4 5 6;
    StepWood, "step_wood": 1 2 3 4 5 6;
    HitCloth, "hit_cloth": 1 2 3 4;
    HitDefault, "hit_default": 1 2 3 4;
    HitGlass, "hit_glass": 1 2 3 4 5;
    HitIce, "hit_ice": 1 2 3 4;
    HitMetal, "hit_metal": 1 2 3 4 5 6;
    HitPlastic, "hit_plastic": 1 2 3 4;
    HitRubber, "hit_rubber": 1 2 3;
    HitStone, "hit_stone": 1 2 3 4 5 6;
    HitWood, "hit_wood": 1 2 3 4 5 6 7;
}

impl Bank {
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|bank| bank.name() == name)
    }

    /// All its takes.
    pub fn takes(self) -> impl Iterator<Item = Recording> {
        let takes = 0..self.files().len() as u8;
        takes.map(move |take| Recording { bank: self, take })
    }

    /// A foot on `ground`.
    pub fn step(ground: Surface) -> Self {
        match ground {
            Surface::Default | Surface::Concrete => Self::StepConcrete,
            Surface::Stone => Self::StepStone,
            Surface::Asphalt => Self::StepAsphalt,
            Surface::Dirt => Self::StepDirt,
            Surface::Sand => Self::StepSand,
            Surface::Grass => Self::StepGrass,
            Surface::Gravel => Self::StepGravel,
            Surface::Mud => Self::StepMud,
            Surface::Snow => Self::StepSnow,
            Surface::Ice => Self::StepIce,
            Surface::Wood => Self::StepWood,
            Surface::Metal => Self::StepMetal,
            Surface::Glass => Self::StepGlass,
            Surface::Plastic => Self::StepPlastic,
            Surface::Rubber => Self::StepRubber,
            Surface::Cloth | Surface::Flesh => Self::StepCloth,
        }
    }

    /// Something of `surface` that hits, or is hit. Loose ground sounds as it
    /// does under a foot.
    pub fn hit(surface: Surface) -> Self {
        match surface {
            Surface::Default => Self::HitDefault,
            Surface::Concrete | Surface::Stone | Surface::Asphalt => Self::HitStone,
            Surface::Ice => Self::HitIce,
            Surface::Wood => Self::HitWood,
            Surface::Metal => Self::HitMetal,
            Surface::Glass => Self::HitGlass,
            Surface::Plastic => Self::HitPlastic,
            Surface::Rubber => Self::HitRubber,
            Surface::Cloth | Surface::Flesh => Self::HitCloth,
            Surface::Dirt
            | Surface::Sand
            | Surface::Grass
            | Surface::Gravel
            | Surface::Mud
            | Surface::Snow => Self::step(surface),
        }
    }

    /// It is something hard that is hit, not ground that gives way.
    pub fn is_hit(self) -> bool {
        self.name().starts_with("hit_")
    }

    /// One of its takes, but not the one of `last`.
    pub fn take(self, last: Option<Recording>, dice: u64) -> Recording {
        let takes = self.files().len() as u64;
        let take = match last.filter(|last| last.bank == self) {
            Some(last) => (u64::from(last.take) + 1 + dice % (takes - 1)) % takes,
            None => dice % takes,
        };
        Recording {
            bank: self,
            take: take as u8,
        }
    }
}

/// One take.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Recording {
    pub bank: Bank,
    take: u8,
}

impl Recording {
    pub fn open(self) -> Result<SoundReader, String> {
        let file = self.bank.files()[usize::from(self.take)];
        SoundReader::open(Cursor::new(file), Some("ogg"))
    }
}

impl fmt::Display for Recording {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}_{}.ogg (built in)", self.bank.name(), self.take + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All can be read, are short, start at once and are about as loud.
    #[test]
    fn every_recording_is_a_short_sound() {
        for bank in Bank::ALL {
            let mut last = None;
            for _ in bank.files() {
                let recording = bank.take(last, 0);
                assert_ne!(last, Some(recording));
                last = Some(recording);
                let reader = recording.open().unwrap();
                let info = reader.info();
                assert_eq!(info.channels, 1, "{recording}");
                let seconds = info.seconds().unwrap();
                assert!((0.08..1.0).contains(&seconds), "{recording}: {seconds}");
                let overview = reader.overview();
                let columns = overview.columns((seconds * 100.0) as usize);
                let columns: Vec<f32> = columns.map(|[low, high]| high.max(-low)).collect();
                let peak = columns.iter().fold(0.0f32, |most, c| most.max(*c));
                assert!((0.08..=1.0).contains(&peak), "{recording}: {peak}");
                let begins = columns.iter().position(|c| *c > 0.2 * peak).unwrap();
                assert!(begins < 3, "{recording} begins at {begins}0 ms");
            }
        }
    }
}
