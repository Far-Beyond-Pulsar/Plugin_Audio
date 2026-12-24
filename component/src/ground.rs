//! What is solid in the level, as sound meets it: tiles of open space, read
//! from [`pulsar_solids`] (terrain, voxels, colliders) as they are asked for.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use glam::DVec3;
use pulsar_solids::{ColumnArea, PlacedSource, Region, SolidColumns, SolidSource};
use quasar_space::{
    COLUMN, COLUMNS, Map, Mover, Panel, Passage, Shut, Solid, Stuff, TILE, Tile, tile_at,
};

/// One source, as [`pulsar_solids::sources`] gives it.
pub type Source = (&'static str, PlacedSource);

/// What sound meets in something made of `surface`, by the names that physics
/// materials have.
fn stuff(surface: &str) -> Stuff {
    match surface {
        "concrete" => Stuff::CONCRETE,
        "stone" => Stuff::STONE,
        "dirt" => Stuff::EARTH,
        "sand" => Stuff::SAND,
        "grass" => Stuff::GRASS,
        "wood" => Stuff::WOOD,
        "metal" => Stuff::METAL,
        "glass" => Stuff::GLASS,
        "plastic" => Stuff::PLASTIC,
        "rubber" => Stuff::RUBBER,
        "ice" => Stuff::ICE,
        "cloth" => Stuff::CLOTH,
        "flesh" => Stuff::FLESH,
        "asphalt" => Stuff::ASPHALT,
        "gravel" => Stuff::GRAVEL,
        "mud" => Stuff::MUD,
        "snow" => Stuff::SNOW,
        _ => Stuff::UNKNOWN,
    }
}

/// Whether both are the same things.
pub fn same(a: &[Source], b: &[Source]) -> bool {
    let is_same = |((name, a), (other, b)): (&Source, &Source)| {
        name == other && a.id == b.id && Arc::ptr_eq(&a.source, &b.source)
    };
    a.len() == b.len() && a.iter().zip(b).all(is_same)
}

/// One side of a passage, as the search takes it.
fn opening(opening: &pulsar_solids::Opening) -> quasar_space::Opening {
    quasar_space::Opening {
        centre: opening.centre.to_array(),
        axes: [DVec3::X, DVec3::Y, DVec3::Z].map(|axis| (opening.turn * axis).to_array()),
        half: opening.half.to_array(),
    }
}

/// A passage of the level, as the search takes it.
pub fn passage(passage: &pulsar_solids::Passage) -> Passage {
    Passage {
        entry: opening(&passage.entry),
        exit: opening(&passage.exit),
    }
}

/// A place, and how many metres around it matter.
pub type Spot = (DVec3, f64);

/// Metres from `spot` to the tile at `place`, from above, past what matters.
pub fn past((at, reach): &Spot, place: [i32; 2]) -> f64 {
    let off = [(0, at.x), (1, at.z)].map(|(i, at)| {
        let low = f64::from(place[i]) * TILE;
        (low - at).max(at - low - TILE).max(0.0)
    });
    off[0].hypot(off[1]) - reach
}

/// The tiles that are known, and what they are read from.
#[derive(Default)]
pub struct Tiles {
    sources: Vec<(Arc<dyn SolidSource>, u64)>,
    known: HashMap<[i32; 2], Arc<Tile>>,
    /// Those that something changed in. Each is as it was until it is read
    /// again: without it, all behind it would fall silent.
    old: HashSet<[i32; 2]>,
}

impl Tiles {
    pub fn set_sources(&mut self, sources: Vec<Source>) {
        self.sources = sources
            .into_iter()
            .map(|(_, placed)| (placed.source, 0))
            .collect();
        self.old.extend(self.known.keys());
    }

    /// Mark the tiles that changed.
    pub fn take_changes(&mut self) {
        let mut regions = Vec::new();
        for (source, cursor) in &mut self.sources {
            *cursor = source.changes(*cursor, &mut regions);
        }
        if regions.is_empty() {
            return;
        }
        self.old.extend(self.known.keys().filter(|place| {
            let min = place.map(|v| f64::from(v) * TILE);
            let meets = |region: &Region| {
                region.max.x >= min[0]
                    && region.min.x <= min[0] + TILE
                    && region.max.z >= min[1]
                    && region.min.z <= min[1] + TILE
            };
            regions.iter().any(meets)
        }));
    }

    /// Those around `spots` that are to be read: the first spot's first, and
    /// the closest first.
    pub fn missing(&self, spots: &[Spot]) -> Vec<[i32; 2]> {
        let mut missing: Vec<[i32; 2]> = Vec::new();
        for spot in spots {
            let (at, reach) = spot;
            let (min, max) = (
                tile_at(at.x - reach, at.z - reach),
                tile_at(at.x + reach, at.z + reach),
            );
            let first = missing.len();
            for place in (min[1]..=max[1]).flat_map(|z| (min[0]..=max[0]).map(move |x| [x, z])) {
                let is_known = self.known.contains_key(&place) && !self.old.contains(&place);
                if past(spot, place) <= 0.0 && !is_known && !missing.contains(&place) {
                    missing.push(place);
                }
            }
            missing[first..].sort_by(|a, b| past(spot, *a).total_cmp(&past(spot, *b)));
        }
        missing
    }

    /// Read the tile at `place` as it is now.
    pub fn read(&mut self, place: [i32; 2]) {
        self.known.insert(place, Arc::new(self.tile(place)));
        self.old.remove(&place);
    }

    /// Forget all but some. Whether that was any.
    pub fn retain(&mut self, is_kept: impl Fn(&[i32; 2]) -> bool) -> bool {
        let count = self.known.len();
        self.known.retain(|place, _| is_kept(place));
        self.old.retain(|place| self.known.contains_key(place));
        self.known.len() != count
    }

    pub fn known(&self) -> impl Iterator<Item = ([i32; 2], Arc<Tile>)> {
        self.known
            .iter()
            .map(|(place, tile)| (*place, Arc::clone(tile)))
    }

    /// Let the level begin to say where its doors are, as [`Self::shut`] does.
    pub fn ask_doors(&self, at: DVec3, reach: f64) {
        let around = Region::around(at, DVec3::splat(reach));
        for (source, _) in &self.sources {
            source.movers(&around, &mut Vec::new());
        }
    }

    /// What the doors around `spots` shut now.
    pub fn shut(&self, map: &Map, spots: &[Spot]) -> Shut {
        let mut movers: Vec<pulsar_solids::Mover> = Vec::new();
        let mut before: Vec<Region> = Vec::new();
        for (at, reach) in spots {
            let around = Region::around(*at, DVec3::splat(*reach));
            let first = movers.len();
            for (source, _) in &self.sources {
                source.movers(&around, &mut movers);
            }
            // What is near two of them is one door.
            let new = movers.split_off(first);
            let is_new = |mover: &pulsar_solids::Mover| {
                !before.iter().any(|region| mover.bounds().meets(region))
            };
            movers.extend(new.into_iter().filter(is_new));
            before.push(around);
        }
        map.shut(movers.into_iter().map(|mover| Mover {
            centre: mover.centre.to_array(),
            half: mover.half.map(|half| half.to_array()),
            stuff: stuff(mover.surface),
        }))
    }

    fn tile(&self, place: [i32; 2]) -> Tile {
        let area = ColumnArea {
            min: place.map(|v| f64::from(v) * TILE),
            cell: COLUMN,
            size: [COLUMNS as u32; 2],
        };
        let mut solids = SolidColumns::default();
        let mut sources = self.sources.iter();
        let is_known = sources.all(|(source, _)| source.columns(&area, &mut solids));
        // What still loads is open until it is there. A change says when.
        if !is_known {
            return Tile::open(f64::NEG_INFINITY);
        }
        let corner = |v: f64, y: f64| DVec3::new(area.min[0] + v, y, area.min[1] + v);
        let region = Region {
            min: corner(-COLUMN, f64::NEG_INFINITY),
            max: corner(TILE + COLUMN, f64::INFINITY),
        };
        let mut panels = Vec::new();
        for (source, _) in &self.sources {
            source.panels(&region, COLUMN as f32, &mut panels);
        }
        let panels = panels.iter().map(|panel| Panel {
            corners: panel.corners.map(|corner| corner.to_array()),
            metres: panel.thick,
            stuff: stuff(panel.surface),
        });
        let columns = |column: &mut dyn FnMut(&[Solid])| {
            let mut pieces = Vec::new();
            solids.solid(area.len(), |solids| {
                pieces.clear();
                pieces.extend(solids.iter().map(|solid| Solid {
                    low: solid.bottom,
                    high: solid.top,
                    stuff: stuff(solid.surface),
                }));
                column(&pieces);
            });
        };
        Tile::of(place, columns, panels.collect())
    }
}

#[cfg(test)]
pub mod tests {
    use std::sync::Mutex;

    use pulsar_solids::{ChangeLog, Mover, Panel, SolidsRegistration};

    use super::*;

    /// Walls that stand in the scene, as a terrain or a collider gives them.
    pub struct Walls(pub Arc<WallSource>);

    #[derive(Default)]
    pub struct WallSource {
        /// Lowest and highest corner of each block, over ground at 0.
        blocks: Mutex<(Vec<[[f64; 3]; 2]>, ChangeLog)>,
        pub doors: Mutex<Vec<Mover>>,
        pub panes: Mutex<Vec<Panel>>,
    }

    impl WallSource {
        pub fn set(&self, blocks: Vec<[[f64; 3]; 2]>) {
            let mut state = self.blocks.lock().unwrap();
            state.0 = blocks;
            state.1.push(Region::EVERYWHERE);
        }
    }

    impl SolidSource for WallSource {
        fn columns(&self, area: &ColumnArea, out: &mut SolidColumns) -> bool {
            let blocks = self.blocks.lock().unwrap().0.clone();
            for (column, [x, z]) in area.centres() {
                out.add(column, f64::NEG_INFINITY, 0.0);
                for [min, max] in &blocks {
                    if (min[0]..max[0]).contains(&x) && (min[2]..max[2]).contains(&z) {
                        out.add(column, min[1], max[1]);
                    }
                }
            }
            true
        }

        fn changes(&self, cursor: u64, out: &mut Vec<Region>) -> u64 {
            self.blocks.lock().unwrap().1.since(cursor, out)
        }

        fn movers(&self, region: &Region, out: &mut Vec<Mover>) {
            let doors = self.doors.lock().unwrap();
            out.extend(doors.iter().filter(|door| door.bounds().meets(region)));
        }

        fn panels(&self, region: &Region, width: f32, out: &mut Vec<Panel>) {
            let panes = self.panes.lock().unwrap();
            let is_near = |pane: &&Panel| pane.thick < width && pane.bounds().meets(region);
            out.extend(panes.iter().filter(is_near));
        }
    }

    inventory::submit! {
        SolidsRegistration {
            origin: env!("CARGO_PKG_NAME"),
            name: "test.walls",
            sources: |world, out| {
                out.extend(world.query::<&Walls>().map(|(entity, walls)| PlacedSource {
                    id: entity.bits(),
                    source: walls.0.clone(),
                }));
            },
        }
    }

    /// Portals.
    pub struct Leads(pub Vec<pulsar_solids::Passage>);

    inventory::submit! {
        pulsar_solids::PassagesRegistration {
            origin: env!("CARGO_PKG_NAME"),
            name: "test.leads",
            passages: |world, out| {
                out.extend(world.query::<&Leads>().flat_map(|(_, leads)| leads.0.clone()));
            },
        }
    }
}
