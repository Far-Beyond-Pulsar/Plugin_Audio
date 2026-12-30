//! Sounds another plugin plays from its own numbers: an engine that turns
//! faster, a tire that skids.
//!
//! Whoever has such sounds tells them to the [`Voices`] of the world, and only
//! what changed. The audio plugin plays them from where the object is, on the
//! bus and with the distances of its Audio Source component, if it has one.
//!
//! ```ignore
//! if voices::is_answered(world) {
//!     told.push(Told::Loop { voice, sound, volume: 0.8, pitch: 1.2 });
//!     voices::tell(world, &mut told);
//! }
//! ```

use std::sync::Arc;

use pulsar_scenedb::{Entity, World};

/// Sounds that wait to be taken. In a din of more, new ones are not heard.
const WAITING: usize = 4096;

/// One sound of a component: whoever plays it numbers its parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Voice {
    /// The component instance it is of. The sound follows its object.
    pub on: Entity,
    pub part: u32,
}

/// What a voice is told. `sound` is a sound file, project-relative.
#[derive(Clone, Debug, PartialEq)]
pub enum Told {
    /// Play it round and round, or go on doing so this loud and this high.
    Loop {
        voice: Voice,
        sound: Arc<str>,
        volume: f32,
        pitch: f32,
    },
    /// End what loops.
    Stop { voice: Voice },
    /// Play it once.
    Once {
        voice: Voice,
        sound: Arc<str>,
        volume: f32,
        pitch: f32,
    },
}

/// What is told to the voices of a world.
#[derive(Default)]
pub struct Voices {
    told: Vec<Told>,
    answered: bool,
}

impl Voices {
    pub fn tell(&mut self, told: Told) {
        // An end is never lost, or a loop would go on for good.
        if self.told.len() < WAITING || matches!(told, Told::Stop { .. }) {
            self.told.push(told);
        }
    }

    pub fn is_told(&self) -> bool {
        !self.told.is_empty()
    }

    /// What was told since the last call, into `into`: the audio plugin plays
    /// it.
    pub fn answer(&mut self, into: &mut Vec<Told>) {
        self.answered = true;
        into.append(&mut self.told);
    }

    pub fn is_answered(&self) -> bool {
        self.answered
    }
}

/// Whether the audio plugin plays voices in `world`. The first call only asks
/// for them: it answers from its next tick on.
pub fn is_answered(world: &mut World) -> bool {
    let found = world.query::<&Voices>().next();
    let answered = found.map(|(_, voices)| voices.is_answered());
    answered.unwrap_or_else(|| {
        let at = world.spawn();
        world.insert(at, Voices::default());
        false
    })
}

/// Tell the voices of `world`, taking all out of `told`. Nothing where nobody
/// plays them ([`is_answered`]).
pub fn tell(world: &mut World, told: &mut Vec<Told>) {
    if told.is_empty() {
        return;
    }
    let found = world.query::<&Voices>().next().map(|(at, _)| at);
    if let Some(mut voices) = found.and_then(|at| world.get_mut::<Voices>(at)) {
        for told in told.drain(..) {
            voices.tell(told);
        }
    }
    told.clear();
}
