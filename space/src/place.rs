//! How a place answers a sound: from how large it is, how much of it is
//! wall and how much is open.
//!
//! This is what builders of concert halls reckon with: sound dies away as
//! fast as walls and openings take it (Sabine 1900, Eyring 1930), and fills a
//! room to where as much is taken as is given.

use std::collections::HashSet;

use crate::map::{Door, Map};
use crate::shut::Shut;

/// Share of a sound that a wall takes each time it meets one, by band
/// ([`BANDS`](crate::BANDS)): plaster, wood and some furniture.
const WALLS: [f32; 3] = [0.10, 0.13, 0.18];
/// Share the air takes each metre: only of the highest band is it much.
const AIR: [f32; 3] = [0.0003, 0.001, 0.007];
/// Under the sky this much height counts.
const SKY: f32 = 8.0;
/// Boxes of a place that are looked at. The rest of a cave is far away.
const MOST: usize = 256;
/// The share of a box's side that is open for it to be one place with what
/// is behind it. Less is a door or a window.
const ONE_PLACE: f32 = 0.5;

/// A room, a hall, a yard: what is around the listener.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    /// Cubic metres.
    pub volume: f32,
    /// Square metres of wall, floor and ceiling.
    pub walls: f32,
    /// Square metres of doorway, window and sky.
    pub open: f32,
    /// The share of its floor under the sky.
    pub sky: f32,
}

impl Place {
    /// Seconds until a sound has died away by 60 dB, by band.
    pub fn decay(&self) -> [f32; 3] {
        let surface = self.walls + self.open;
        if surface <= 0.0 {
            return [0.1; 3];
        }
        [0, 1, 2].map(|band| {
            let taken = (self.walls * WALLS[band] + self.open) / surface;
            let walls = -surface * (1.0 - taken.min(0.99)).ln();
            0.161 * self.volume / (walls + 4.0 * AIR[band] * self.volume)
        })
    }

    /// How loud a sound is all through the place, against how loud it is a
    /// metre away in the open: linear amplitude. Under the sky it comes to
    /// nothing.
    pub fn fill(&self) -> f32 {
        let surface = self.walls + self.open;
        if surface <= 0.0 {
            return 0.0;
        }
        let taken = (self.walls * WALLS[1] + self.open) / surface;
        let room = surface * taken / (1.0 - taken).max(0.01);
        let under_roof = (1.0 - self.sky).powi(2);
        (16.0 * std::f32::consts::PI / room).sqrt() * under_roof
    }
}

impl Map {
    /// The place around a point: `None` where the map has no open space.
    pub fn place(&self, shut: &Shut, at: [f64; 3]) -> Option<Place> {
        let (first, _) = self.room_at(self.local(at))?;
        let mut boxes = vec![first];
        let mut known = HashSet::from([first]);
        let mut place = Place::default();
        let mut sky = 0.0;
        let mut floors = 0.0;
        let mut next = 0;
        while let Some(id) = boxes.get(next).copied() {
            next += 1;
            let room = &self.rooms[id as usize];
            let has_floor = room.low.is_finite();
            // Past the end of a level there is no floor either.
            let bottom = match (has_floor, room.high.is_finite()) {
                (true, _) => room.low,
                (false, true) => room.high - SKY,
                (false, false) => 0.0,
            };
            // Under the sky what is over a wall is sky too.
            let top = |high: f32| {
                if high.is_finite() { high } else { bottom + SKY }
            };
            let height = |low: f32, high: f32| (top(high) - low.max(bottom)).max(0.0);
            let area = |door: &Door| {
                let width = [0, 1].map(|i| door.ends[1][i] - door.ends[0][i]);
                width[0].hypot(width[1]) * height(door.low, door.high.min(top(room.high)))
            };
            let [width, length] = room.size;
            let tall = height(room.low, room.high);
            let mut walls = 2.0 * (width + length) * tall;
            let (from, to) = room.doors;
            for door_id in from..to {
                let door = &self.doors[door_id as usize];
                // What stands in it is wall.
                let open = area(door) * (1.0 - shut.share(door_id));
                walls -= open;
                if known.contains(&door.into) {
                    continue;
                }
                let there = &self.rooms[door.into as usize];
                let along_x = door.ends[0][0] != door.ends[1][0];
                let side = |size: [f32; 2], low: f32, high: f32| {
                    size[usize::from(!along_x)] * height(low, high)
                };
                let behind = side(there.size, there.low, there.high);
                // From inside a doorway both rooms are one place with it.
                let ahead = side(room.size, room.low, room.high);
                let whole = if id == first {
                    behind.min(ahead)
                } else {
                    behind
                };
                if open >= whole * ONE_PLACE && boxes.len() < MOST {
                    known.insert(door.into);
                    boxes.push(door.into);
                } else {
                    place.open += open;
                }
            }
            place.walls += walls.max(0.0);
            let floor = width * length;
            floors += floor;
            place.volume += floor * tall;
            if has_floor {
                place.walls += floor;
            } else {
                place.open += floor;
            }
            if room.high.is_finite() {
                place.walls += floor;
            } else {
                place.open += floor;
                sky += floor;
            }
        }
        place.sky = sky / floors.max(1e-3);
        Some(place)
    }
}
