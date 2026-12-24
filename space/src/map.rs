//! Tiles joined into one space: its boxes and the openings between them.

use std::collections::BTreeMap;

use crate::tile::{COLUMN, COLUMNS, NONE, Open, Span, TILE, Tile, give};

/// The least height two boxes share for sound to pass.
const GAP: f32 = 0.1;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Room {
    pub low: f32,
    pub high: f32,
    /// Metres along x and z.
    pub size: [f32; 2],
    pub doors: (u32, u32),
}

/// A way out of a room: a line in plan, and heights.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Door {
    pub into: u32,
    /// Its ends, the right one first as one goes through.
    pub ends: [[f32; 2]; 2],
    pub low: f32,
    pub high: f32,
    /// Whether something solid has its corner at each end: sound bends there.
    pub corner: [bool; 2],
    /// Whether the room it leads to has another way back beside it, higher or
    /// lower: the edge of a floor, to go around from one storey to the next.
    pub fold: bool,
}

/// The open space around a listener, as rooms and the ways between them.
#[derive(Clone, Debug, Default)]
pub struct Map {
    /// What its lengths are measured from, x and z.
    origin: [f64; 2],
    tiles: BTreeMap<[i32; 2], (u32, std::sync::Arc<Tile>)>,
    pub(crate) rooms: Vec<Room>,
    pub(crate) doors: Vec<Door>,
}

/// One side of an opening before it is known what is beside it.
struct Way {
    from: u32,
    into: u32,
    /// 0: a line along z, passed along x. 1: the other way.
    axis: usize,
    at: f32,
    /// Along the line.
    span: [f32; 2],
    heights: [f32; 2],
    /// Passed towards larger x or z.
    forward: bool,
}

impl Map {
    /// The space made of `tiles`. What is beyond them is solid.
    pub fn new(tiles: impl IntoIterator<Item = ([i32; 2], std::sync::Arc<Tile>)>) -> Self {
        let mut map = Self::default();
        let mut count = 0;
        for (place, tile) in tiles {
            let boxes = tile.boxes.len() as u32;
            map.tiles.insert(place, (count, tile));
            count += boxes;
        }
        // Around the middle, so that 32 bits are exact enough.
        let ends = map.tiles.keys().fold(None, |ends, place| {
            let (min, max) = ends.unwrap_or((*place, *place));
            Some((
                [0, 1].map(|i| place[i].min(min[i])),
                [0, 1].map(|i| place[i].max(max[i])),
            ))
        });
        if let Some((min, max)) = ends {
            let min: [i32; 2] = min;
            let max: [i32; 2] = max;
            map.origin = [0, 1].map(|i| f64::from((min[i] + max[i]).div_euclid(2)) * TILE);
        }
        map.open_doors(count);
        map
    }

    pub fn is_empty(&self) -> bool {
        self.rooms.is_empty()
    }

    /// Boxes and openings, to report.
    pub fn size(&self) -> (usize, usize) {
        (self.rooms.len(), self.doors.len() / 2)
    }

    /// `place` in the map's own frame.
    pub(crate) fn local(&self, place: [f64; 3]) -> [f32; 3] {
        [
            (place[0] - self.origin[0]) as f32,
            place[1] as f32,
            (place[2] - self.origin[1]) as f32,
        ]
    }

    pub(crate) fn world(&self, place: [f32; 3]) -> [f64; 3] {
        [
            f64::from(place[0]) + self.origin[0],
            f64::from(place[1]),
            f64::from(place[2]) + self.origin[1],
        ]
    }

    /// The room at a place in the map's own frame. A place in something
    /// solid is in the open space closest to it, `REACH` away at most.
    pub(crate) fn room_at(&self, place: [f32; 3]) -> Option<(u32, [f32; 3])> {
        const REACH: i32 = 6;
        let column = [0, 2].map(|i| (f64::from(place[i]) / COLUMN).floor() as i32);
        let mut best: Option<(f32, u32, [f32; 3])> = None;
        for ring in 0..=REACH {
            // Further out nothing can be closer.
            if best.is_some_and(|(off, ..)| off <= (ring - 1) as f32 * COLUMN as f32) {
                break;
            }
            for dz in -ring..=ring {
                let step = if dz.abs() == ring {
                    1
                } else {
                    (2 * ring).max(1)
                };
                for dx in (-ring..=ring).step_by(step as usize) {
                    let Some((room, up)) =
                        self.column_room([column[0] + dx, column[1] + dz], place[1])
                    else {
                        continue;
                    };
                    let inside = |i: usize, column: i32| {
                        let low = f64::from(column) * COLUMN;
                        let edge = COLUMN * 0.01;
                        place[i].clamp((low + edge) as f32, (low + COLUMN - edge) as f32)
                    };
                    let (x, z) = (inside(0, column[0] + dx), inside(2, column[1] + dz));
                    let off = (x - place[0]).hypot(z - place[2]) + up;
                    if best.is_none_or(|(least, ..)| off < least) {
                        let bounds = &self.rooms[room as usize];
                        let y = place[1].clamp(bounds.low, bounds.high);
                        best = Some((off, room, [x, y, z]));
                    }
                }
            }
        }
        best.filter(|(off, ..)| *off <= 2.0)
            .map(|(_, room, place)| (room, place))
    }

    /// The room at the height `y` of a column of the map's frame, and how far
    /// up or down it is.
    fn column_room(&self, column: [i32; 2], y: f32) -> Option<(u32, f32)> {
        let (first, tile, [x, z]) = self.column(column)?;
        let (open, off) = tile.at(x, z, y)?;
        Some((first + open, off))
    }

    /// The tile of a column of the map's frame, its first room, and the
    /// column's place in it.
    fn column(&self, column: [i32; 2]) -> Option<(u32, &Tile, [usize; 2])> {
        let side = COLUMNS as i32;
        let tile =
            [0, 1].map(|i| column[i].div_euclid(side) + (self.origin[i] / TILE).round() as i32);
        let (first, tile) = self.tiles.get(&tile)?;
        Some((*first, tile, column.map(|v| v.rem_euclid(side) as usize)))
    }

    fn spans(&self, column: [i32; 2]) -> &[Span] {
        self.column(column)
            .map_or(&[], |(_, tile, [x, z])| tile.column(x, z))
    }

    /// Metres of solid on the straight line between two places.
    pub(crate) fn solid_between(&self, a: [f32; 3], b: [f32; 3]) -> f32 {
        let along = [0, 1, 2].map(|i| b[i] - a[i]);
        let length = along.iter().map(|v| v * v).sum::<f32>().sqrt();
        let steps = (length / (COLUMN as f32 * 0.5)).ceil().max(1.0);
        let mut solid = 0;
        for step in 0..steps as usize {
            let t = (step as f32 + 0.5) / steps;
            let place = [0, 1, 2].map(|i| a[i] + along[i] * t);
            let column = [0, 2].map(|i| (f64::from(place[i]) / COLUMN).floor() as i32);
            let open = self.column_room(column, place[1]);
            solid += usize::from(open.is_none_or(|(_, off)| off > 0.0));
        }
        length * solid as f32 / steps
    }

    fn open_doors(&mut self, count: u32) {
        let mut ways = Vec::new();
        for (place, (first, tile)) in &self.tiles {
            let frame = Frame {
                corner: [0, 1].map(|i| (f64::from(place[i]) * TILE - self.origin[i]) as f32),
            };
            for (id, open) in tile.boxes.iter().enumerate() {
                let from = (first + id as u32, open);
                for axis in 0..2 {
                    let inside = (open.max[axis] as usize) < COLUMNS;
                    let mut beside = *place;
                    beside[axis] += 1;
                    let next = if inside {
                        Some((*first, &**tile))
                    } else {
                        let next = self.tiles.get(&beside);
                        next.map(|(first, tile)| (*first, &**tile))
                    };
                    if let Some(next) = next {
                        frame.ways(from, axis, next, inside, &mut ways);
                    }
                }
            }
        }
        // Each room's together, and along each of its sides.
        ways.sort_unstable_by(|a, b| {
            (a.from, a.axis, a.forward)
                .cmp(&(b.from, b.axis, b.forward))
                .then(a.span[0].total_cmp(&b.span[0]))
        });
        self.rooms = vec![
            Room {
                low: 0.0,
                high: 0.0,
                size: [0.0; 2],
                doors: (0, 0),
            };
            count as usize
        ];
        for (first, tile) in self.tiles.values() {
            for (id, open) in tile.boxes.iter().enumerate() {
                let room = &mut self.rooms[*first as usize + id];
                (room.low, room.high) = (open.low, open.high);
                room.size = [0, 1].map(|i| (open.max[i] - open.min[i]) as f32 * COLUMN as f32);
            }
        }
        let mut at = 0;
        while at < ways.len() {
            let from = ways[at].from;
            let end = at + ways[at..].partition_point(|way| way.from == from);
            self.rooms[from as usize].doors = (at as u32, end as u32);
            at = end;
        }
        let doors = ways.iter().map(|way| {
            let ends = way.span.map(|along| match way.axis {
                0 => [way.at, along],
                _ => [along, way.at],
            });
            // The right end is the one a turn towards +z from +x comes from.
            let swap = (way.axis == 0) != way.forward;
            let corner = [0, 1].map(|end| self.is_corner(way, end));
            Door {
                into: way.into,
                ends: if swap { [ends[1], ends[0]] } else { ends },
                low: way.heights[0],
                high: way.heights[1],
                corner: if swap { [corner[1], corner[0]] } else { corner },
                fold: self.is_fold(&ways, way),
            }
        });
        self.doors = doors.collect();
    }

    /// Whether what is solid beside an end of `way` is on one side of its line
    /// only. On both it is a flat wall, and on neither there is none.
    fn is_corner(&self, way: &Way, end: usize) -> bool {
        let [low, high] = way.heights;
        let give = give(low, high);
        let columns = |metres: f32| (f64::from(metres) / COLUMN).round() as i32;
        let goes_on = |across: i32| {
            let mut column = [columns(way.at) + across; 2];
            column[1 - way.axis] = columns(way.span[end]) - 1 + end as i32;
            let mut spans = self.spans(column).iter();
            spans.any(|span| span.low <= low + give && span.high >= high - give)
        };
        goes_on(-1) != goes_on(0)
    }

    fn is_fold(&self, ways: &[Way], way: &Way) -> bool {
        let (from, to) = self.rooms[way.into as usize].doors;
        ways[from as usize..to as usize].iter().any(|other| {
            other.axis == way.axis
                && other.forward != way.forward
                && other.at == way.at
                && other.span[0] < way.span[1]
                && other.span[1] > way.span[0]
                && (other.heights[0] >= way.heights[1] || other.heights[1] <= way.heights[0])
        })
    }
}

struct Frame {
    /// The tile's lowest x and z in the map's frame.
    corner: [f32; 2],
}

impl Frame {
    /// The openings from a box to those beyond its far side along `axis`,
    /// both ways through each.
    fn ways(
        &self,
        (from, open): (u32, &Open),
        axis: usize,
        (first, next): (u32, &Tile),
        inside: bool,
        ways: &mut Vec<Way>,
    ) {
        let other = 1 - axis;
        let beyond = if inside { open.max[axis] as usize } else { 0 };
        let mut met: Vec<u32> = Vec::new();
        for along in open.min[other]..open.max[other] {
            let column = match axis {
                0 => next.column(beyond, along as usize),
                _ => next.column(along as usize, beyond),
            };
            for span in column {
                if span.open != NONE && !met.contains(&span.open) {
                    met.push(span.open);
                }
            }
        }
        for id in met {
            let there = &next.boxes[id as usize];
            let heights = [open.low.max(there.low), open.high.min(there.high)];
            let span = [
                open.min[other].max(there.min[other]),
                open.max[other].min(there.max[other]),
            ];
            // Also for two that end under the sky.
            if heights[1] - heights[0] < GAP || span[0] >= span[1] {
                continue;
            }
            let metres = |columns: u32| columns as f32 * COLUMN as f32;
            let way = |from, into, forward| Way {
                from,
                into,
                axis,
                at: self.corner[axis] + metres(open.max[axis]),
                span: span.map(|columns| self.corner[other] + metres(columns)),
                heights,
                forward,
            };
            ways.push(way(from, first + id, true));
            ways.push(way(first + id, from, false));
        }
    }
}
