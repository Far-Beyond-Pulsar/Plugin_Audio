//! How sound reaches a listener through a level: around corners, through
//! doorways, over walls and, weakly, through them.
//!
//! The open space is cut into boxes, [`Tile`] by tile, and a [`Map`] joins
//! them at the openings they share. A [`Search`] goes out from the listener
//! once: straight through every opening it sees, and on from every corner it
//! has to go around. After it, how any sound arrives is read off
//! ([`Search::hear`]), so what it costs does not grow with the sounds.
//!
//! Doors and gates move, and the space is not cut again for them: which
//! openings they shut, and how far, is a [`Shut`]'s to say.
//!
//! What the place around the listener does to every sound in it is a
//! [`Place`]'s to say.
//!
//! This is the way of the beam tracers (Funkhouser and others, "A Beam
//! Tracing Approach to Acoustic Modeling for Interactive Virtual
//! Environments", 1998), with sound bending at edges (Tsingos and others,
//! "Modeling Acoustics in Virtual Environments Using the Uniform Theory of
//! Diffraction", 2001). How much a corner takes is the knife edge of radio
//! planning (ITU-R P.526), one after the other (Epstein and Peterson, 1953).
//!
//! Lengths are metres, +Y is up.

mod loss;
mod map;
mod place;
mod search;
mod shut;
mod tile;

pub use loss::{BANDS, through_wall};
pub use map::Map;
pub use place::Place;
pub use search::{Arrival, Heard, Search};
pub use shut::{Mover, Shut};
pub use tile::{COLUMN, COLUMNS, TILE, Tile, tile_at};
