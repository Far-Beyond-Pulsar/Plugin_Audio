//! A square of the level cut into boxes of open space.

/// The width of a tile.
pub const TILE: f64 = 16.0;
/// Columns along each side of a tile.
pub const COLUMNS: usize = 128;
/// The width of a column: a wall has to be this thick to be sure to count.
pub const COLUMN: f64 = TILE / COLUMNS as f64;

/// Open space lower than this is a crack.
const LOWEST: f32 = 0.1;

/// Columns across what sound does not notice: 1.25 m, the length of its waves
/// at 275 Hz.
const POST: usize = 10;

/// Boxes a tile of rooms or hills has at most. One with more is a cave, whose
/// curved walls are followed in steps of `COARSE` columns.
const PLAIN: usize = 128;
const COARSE: usize = 4;

pub(crate) const NONE: u32 = u32::MAX;

/// The tile that holds a point.
pub fn tile_at(x: f64, z: f64) -> [i32; 2] {
    [x, z].map(|v| (v / TILE).floor() as i32)
}

/// Open space: a rectangle of columns, in columns of the tile, and heights.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Open {
    pub min: [u32; 2],
    pub max: [u32; 2],
    pub low: f32,
    /// Infinity under the sky.
    pub high: f32,
}

/// An open stretch of one column, and the box it is part of.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Span {
    pub low: f32,
    pub high: f32,
    pub open: u32,
}

/// A tile's boxes.
#[derive(Clone, Debug, Default)]
pub struct Tile {
    pub(crate) boxes: Vec<Open>,
    spans: Vec<Span>,
    /// Where each column's spans start, x fastest, and the end.
    starts: Vec<u32>,
}

/// How much two stretches of open space may differ in height and be one box.
/// What is higher takes coarser steps: a kerb matters under a table and not
/// under the sky.
pub(crate) fn give(low: f32, high: f32) -> f32 {
    ((high - low) * 0.15).clamp(0.3, 2.0)
}

/// Heights within `give` of each other, or without end on the same side.
fn near(a: f32, b: f32, give: f32) -> bool {
    a == b || (a - b).abs() <= give
}

impl Tile {
    /// `columns` gives the open height intervals of every column, lowest
    /// first, x fastest: `COLUMNS * COLUMNS` of them.
    pub fn new(columns: impl FnOnce(&mut dyn FnMut(&[[f64; 2]]))) -> Self {
        let mut tile = Self::default();
        tile.starts.reserve(COLUMNS * COLUMNS + 1);
        columns(&mut |open| {
            tile.starts.push(tile.spans.len() as u32);
            let spans = open.iter().map(|[low, high]| Span {
                low: *low as f32,
                high: *high as f32,
                open: NONE,
            });
            tile.spans
                .extend(spans.filter(|span| span.high - span.low > LOWEST));
        });
        tile.starts
            .resize(COLUMNS * COLUMNS + 1, tile.spans.len() as u32);
        tile.drop_posts();
        tile.cut();
        if tile.boxes.len() > PLAIN {
            tile.coarsen();
            tile.cut();
        }
        tile
    }

    /// Everything open above the height `ground`.
    pub fn open(ground: f64) -> Self {
        Self::new(|column| (0..COLUMNS * COLUMNS).for_each(|_| column(&[[ground, f64::INFINITY]])))
    }

    pub(crate) fn column(&self, x: usize, z: usize) -> &[Span] {
        self.spans_of(x + z * COLUMNS)
    }

    /// The box at the height `y` of a column, or the one closest to it.
    pub(crate) fn at(&self, x: usize, z: usize, y: f32) -> Option<(u32, f32)> {
        let off = |span: &Span| (span.low - y).max(y - span.high).max(0.0);
        let spans = self.column(x, z).iter();
        spans
            .map(|span| (span.open, off(span)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// Take out what stands free and is no wider than `POST`: tree trunks,
    /// lamp posts, table legs. Sound goes around them as if they were not
    /// there, and a forest of them would be thousands of openings.
    fn drop_posts(&mut self) {
        // The columns that are alike and together are one patch.
        let mut patch = vec![NONE; COLUMNS * COLUMNS];
        let mut posts = Vec::new();
        let mut members: Vec<usize> = Vec::new();
        for first in 0..patch.len() {
            if patch[first] != NONE {
                continue;
            }
            let id = first as u32;
            patch[first] = id;
            members.clear();
            members.push(first);
            let mut min = [first % COLUMNS, first / COLUMNS];
            let mut max = min;
            let mut at = 0;
            while at < members.len() {
                let here = members[at];
                let place = [here % COLUMNS, here / COLUMNS];
                min = [0, 1].map(|i| min[i].min(place[i]));
                max = [0, 1].map(|i| max[i].max(place[i]));
                for next in beside(here).into_iter().flatten() {
                    if patch[next] == NONE && self.is_alike(here, next) {
                        patch[next] = id;
                        members.push(next);
                    }
                }
                at += 1;
            }
            let is_inside = (0..2).all(|i| min[i] > 0 && max[i] < COLUMNS - 1);
            let is_small = (0..2).all(|i| max[i] - min[i] < POST);
            if is_inside && is_small {
                posts.push((id, members.clone()));
            }
        }
        // What each is replaced by: a column of the one patch around it.
        let mut instead: Vec<u32> = Vec::new();
        for (id, columns) in posts {
            let around = columns.iter().flat_map(|column| beside(*column)).flatten();
            let mut around = around.filter(|column| patch[*column] != id);
            let Some(outside) = around.next() else {
                continue;
            };
            let is_free = around.all(|column| patch[column] == patch[outside]);
            // Its own hole in a floor is no post.
            let is_open = self.metres_open(columns[0]) > self.metres_open(outside);
            if is_free && !is_open {
                if instead.is_empty() {
                    instead = (0..patch.len() as u32).collect();
                }
                for column in columns {
                    instead[column] = outside as u32;
                }
            }
        }
        if instead.is_empty() {
            return;
        }
        let old = std::mem::take(self);
        for from in instead {
            self.starts.push(self.spans.len() as u32);
            self.spans.extend(old.spans_of(from as usize));
        }
        self.starts.push(self.spans.len() as u32);
    }

    /// Give each square of columns what is open in all of them. Walls stay,
    /// however thin, and so does what is wide enough to walk through.
    fn coarsen(&mut self) {
        let squares = COLUMNS / COARSE;
        let mut open: Vec<Vec<Span>> = Vec::with_capacity(squares * squares);
        for square in 0..squares * squares {
            let first = (square % squares + square / squares * COLUMNS) * COARSE;
            let mut both = self.spans_of(first).to_vec();
            for i in 1..COARSE * COARSE {
                let column = first + i % COARSE + i / COARSE * COLUMNS;
                let mut next = Vec::with_capacity(both.len());
                for a in &both {
                    for b in self.spans_of(column) {
                        let (low, high) = (a.low.max(b.low), a.high.min(b.high));
                        if high - low > LOWEST {
                            let open = NONE;
                            next.push(Span { low, high, open });
                        }
                    }
                }
                both = next;
            }
            open.push(both);
        }
        *self = Self::default();
        for column in 0..COLUMNS * COLUMNS {
            let (x, z) = (column % COLUMNS / COARSE, column / COLUMNS / COARSE);
            self.starts.push(self.spans.len() as u32);
            self.spans.extend_from_slice(&open[x + z * squares]);
        }
        self.starts.push(self.spans.len() as u32);
    }

    fn spans_of(&self, column: usize) -> &[Span] {
        &self.spans[self.starts[column] as usize..self.starts[column + 1] as usize]
    }

    fn metres_open(&self, column: usize) -> f32 {
        // Under the sky the lower ground is the more open.
        let top = |span: &Span| span.high.min(1e4);
        self.spans_of(column).iter().map(|s| top(s) - s.low).sum()
    }

    fn is_alike(&self, a: usize, b: usize) -> bool {
        let (a, b) = (self.spans_of(a), self.spans_of(b));
        a.len() == b.len()
            && a.iter().zip(b).all(|(a, b)| {
                let give = give(a.low, a.high);
                near(a.low, b.low, give) && near(a.high, b.high, give)
            })
    }

    /// Give every span to a box: the longest run along x from the first that
    /// is free, and as many like it along z as there are.
    fn cut(&mut self) {
        for z in 0..COLUMNS {
            for x in 0..COLUMNS {
                let at = x + z * COLUMNS;
                for span in self.starts[at]..self.starts[at + 1] {
                    if self.spans[span as usize].open == NONE {
                        self.grow(x, z, span as usize);
                    }
                }
            }
        }
    }

    fn grow(&mut self, x: usize, z: usize, first: usize) {
        let first = self.spans[first];
        let give = give(first.low, first.high);
        let like = |tile: &Self, x: usize, z: usize| {
            let at = x + z * COLUMNS;
            (tile.starts[at] as usize..tile.starts[at + 1] as usize).find(|span| {
                let span = &tile.spans[*span];
                span.open == NONE
                    && near(span.low, first.low, give)
                    && near(span.high, first.high, give)
            })
        };
        let mut end_x = x + 1;
        while end_x < COLUMNS && like(self, end_x, z).is_some() {
            end_x += 1;
        }
        let mut end_z = z + 1;
        while end_z < COLUMNS && (x..end_x).all(|x| like(self, x, end_z).is_some()) {
            end_z += 1;
        }
        let mut open = Open {
            min: [x as u32, z as u32],
            max: [end_x as u32, end_z as u32],
            low: first.low,
            high: first.high,
        };
        let id = self.boxes.len() as u32;
        for z in z..end_z {
            for x in x..end_x {
                if let Some(span) = like(self, x, z) {
                    let span = &mut self.spans[span];
                    span.open = id;
                    open.low = open.low.min(span.low);
                    open.high = open.high.max(span.high);
                }
            }
        }
        self.boxes.push(open);
    }
}

/// The four columns beside one.
fn beside(column: usize) -> [Option<usize>; 4] {
    let (x, z) = (column % COLUMNS, column / COLUMNS);
    [
        (x > 0).then(|| column - 1),
        (x + 1 < COLUMNS).then(|| column + 1),
        (z > 0).then(|| column - COLUMNS),
        (z + 1 < COLUMNS).then(|| column + COLUMNS),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_tile_is_one_box_and_a_wall_makes_more() {
        assert_eq!(Tile::open(2.0).boxes.len(), 1);
        // Not even a floor: a level that still loads, or past its end.
        let nothing = Tile::open(f64::NEG_INFINITY);
        assert_eq!(nothing.boxes.len(), 1);
        assert_eq!(nothing.at(64, 64, 1.0), Some((0, 0.0)));
        // A wall along z with a door, under a ceiling.
        let tile = Tile::new(|column| {
            for z in 0..COLUMNS {
                for x in 0..COLUMNS {
                    let wall = x == 64;
                    let door = (60..68).contains(&z);
                    match (wall, door) {
                        (true, true) => column(&[[0.0, 2.1]]),
                        (true, false) => column(&[]),
                        _ => column(&[[0.0, 3.0]]),
                    }
                }
            }
        });
        let sizes: Vec<_> = tile.boxes.iter().map(|b| (b.min, b.max, b.high)).collect();
        assert_eq!(
            sizes,
            [
                ([0, 0], [64, 128], 3.0),
                ([65, 0], [128, 128], 3.0),
                ([64, 60], [65, 68], 2.1)
            ]
        );
        assert_eq!(tile.at(64, 64, 1.0), Some((2, 0.0)));
        assert_eq!(tile.at(64, 0, 1.0), None);
        assert_eq!(tile.at(0, 0, 4.0), Some((0, 1.0)));
    }

    #[test]
    fn floors_of_two_storeys_are_two_boxes() {
        let tile = Tile::new(|column| {
            (0..COLUMNS * COLUMNS).for_each(|_| column(&[[0.0, 3.0], [3.2, 6.0]]));
        });
        assert_eq!(tile.boxes.len(), 2);
        assert_eq!(tile.at(5, 5, 4.0), Some((1, 0.0)));
    }

    #[test]
    fn a_post_is_not_there_and_a_hole_is() {
        let tile = |inside: &'static [[f64; 2]], outside: &'static [[f64; 2]]| {
            Tile::new(move |column| {
                for z in 0..COLUMNS {
                    for x in 0..COLUMNS {
                        let is_in = (60..66).contains(&x) && (60..69).contains(&z);
                        column(if is_in { inside } else { outside });
                    }
                }
            })
        };
        assert_eq!(tile(&[], &[[0.0, 3.0]]).boxes.len(), 1);
        assert_eq!(
            tile(&[[0.0, 6.0]], &[[0.0, 3.0], [3.2, 6.0]])
                .column(62, 62)
                .len(),
            1
        );
    }
}
