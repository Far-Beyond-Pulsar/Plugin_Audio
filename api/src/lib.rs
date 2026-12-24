//! How a noise spreads through the level: around corners, through doors and
//! portals, and through walls by what they are made of, as it does for the
//! player.
//!
//! Whoever has characters that listen keeps a [`Noises`] in the world, on an
//! entity of its own, and asks there:
//!
//! ```ignore
//! let noise = noises.ask(at, reach);
//! // A few frames later, on any thread:
//! if let Some(ways) = noise.ways() {
//!     let heard = ways.to(ears);
//!     if heard.metres <= reach { /* it goes and looks at heard.from */ }
//! }
//! ```
//!
//! The audio plugin answers, on a thread of its own and with one search for
//! each noise, however many listen. It does so on a server that plays nothing
//! too. While [`Noises::is_answered`] says no, there is no audio plugin, and
//! whoever asks does without.

use std::sync::{Arc, OnceLock};

use glam::DVec3;

/// How a noise comes to one place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Heard {
    /// Where to look for it: where it was made, or the portal it comes out of.
    pub from: DVec3,
    /// Metres of way it came.
    pub way: f64,
    /// The same, and more for what corners and walls take: what sounds half
    /// as loud came twice as far. A noise that carries 20 m is heard where
    /// this is 20 or less.
    pub metres: f64,
}

/// Every way a noise takes.
pub trait Ways: Send + Sync {
    /// The loudest one to `ears`. It takes some microseconds and no lock.
    fn to(&self, ears: DVec3) -> Heard;
}

/// A noise that was asked about.
pub struct Noise {
    pub at: DVec3,
    /// How far it carries in the open, metres.
    pub reach: f32,
    ways: OnceLock<Arc<dyn Ways>>,
}

impl Noise {
    /// `None` until they are found.
    pub fn ways(&self) -> Option<&dyn Ways> {
        self.ways.get().map(|ways| &**ways)
    }

    /// The audio plugin found them.
    pub fn found(&self, ways: Arc<dyn Ways>) {
        // Whoever was first is as right.
        let _ = self.ways.set(ways);
    }
}

/// What is asked about noises in a world.
#[derive(Default)]
pub struct Noises {
    asked: Vec<Arc<Noise>>,
    answered: bool,
}

impl Noises {
    /// Whether anyone answers in this world.
    pub fn is_answered(&self) -> bool {
        self.answered
    }

    /// Ask for the ways of a noise at `at` that carries `reach` metres.
    pub fn ask(&mut self, at: DVec3, reach: f32) -> Arc<Noise> {
        let noise = Arc::new(Noise {
            at,
            reach,
            ways: OnceLock::new(),
        });
        self.asked.push(Arc::clone(&noise));
        noise
    }

    pub fn is_asked(&self) -> bool {
        !self.asked.is_empty()
    }

    /// What was asked since the last call: the audio plugin answers it.
    pub fn answer(&mut self) -> Vec<Arc<Noise>> {
        self.answered = true;
        std::mem::take(&mut self.asked)
    }
}
