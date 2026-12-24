//! What is between the sounds and the listener, found in the background.
//!
//! A thread of its own reads what is solid around the listener
//! ([`pulsar_solids`]: terrain, voxels, colliders), a tile at a time, and
//! searches it ([`audio_space`]) whenever the listener, the level or a door
//! moved.
//! The game's thread tells it where everything is and takes the last answer;
//! it never waits. Between two answers a sound goes on coming from the same
//! corner, wherever the listener walks.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use audio_mixer::Air;
use audio_space::{
    COLUMN, COLUMNS, Heard, Map, Mover, Panel, Place, Search, Shut, Solid, Stuff, TILE, Tile,
    tile_at,
};
use editor_task_queue::{ServiceDescription, ServiceHandle, TaskContext, ThreadRole};
use glam::DVec3;
use pulsar_scenedb::World;
use pulsar_solids::{ColumnArea, PlacedSource, Region, SolidColumns, SolidSource};

/// Metres of way a sound is followed around corners.
const REACH: f64 = 64.0;
/// The level further than this from the listener is forgotten.
const FORGET: f64 = REACH + 2.0 * TILE;
/// Metres the listener moves before it is worth searching again.
const MOVED: f64 = 0.05;
/// How long tiles are read before what is known is searched.
const READING: Duration = Duration::from_millis(30);
/// The shortest wait between two answers. After a long search it waits
/// longer: it takes a quarter of a core at most.
const REST: Duration = Duration::from_millis(25);
/// A service with nothing to do still shows that it is alive.
const IDLE: Duration = Duration::from_secs(1);
/// Seconds in which a sound that is heard from elsewhere of a sudden glides
/// most of the way there.
const GLIDE: f32 = 0.07;
/// Sounds of one tick that are placed at once as they start. The rest wait
/// for the next answer.
const AT_ONCE: usize = 16;

/// One source, as [`pulsar_solids::sources`] gives it.
type Source = (&'static str, PlacedSource);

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
        _ => Stuff::UNKNOWN,
    }
}

fn same(a: &[Source], b: &[Source]) -> bool {
    let is_same = |((name, a), (other, b)): (&Source, &Source)| {
        name == other && a.id == b.id && Arc::ptr_eq(&a.source, &b.source)
    };
    a.len() == b.len() && a.iter().zip(b).all(is_same)
}

/// What the game last said.
#[derive(Default)]
struct Told {
    listener: [f64; 3],
    /// Every sound with a place, by its number.
    sounds: Vec<(u64, [f64; 3])>,
    /// The level's solid things, when they are others than before.
    sources: Option<Vec<Source>>,
    is_new: bool,
    closing: bool,
}

/// What was found.
#[derive(Clone, Default)]
struct Answer {
    solved: Option<Arc<Solved>>,
    heard: Arc<HashMap<u64, Heard>>,
    place: Place,
}

struct Solved {
    map: Arc<Map>,
    search: Search,
}

#[derive(Default)]
struct Shared {
    told: Mutex<Told>,
    wake: Condvar,
    answer: Mutex<Answer>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The game's end of it. Dropping it ends its thread.
pub struct Space {
    shared: Arc<Shared>,
    service: Option<ServiceHandle<()>>,
    sources: Vec<Source>,
    answer: Answer,
    /// Sounds placed since the last tick.
    placed: usize,
}

impl Space {
    pub fn start() -> Self {
        let shared = Arc::new(Shared::default());
        let started = editor_task_queue::spawn_service(
            ServiceDescription::new(
                "Audio space",
                "audio",
                "Pulsar-Audio-Space",
                ThreadRole::Service,
            )
            .owner("audio_plugin")
            .heartbeat(Duration::from_secs(30)),
            {
                let shared = Arc::clone(&shared);
                move |ctx| {
                    profiling::set_thread_name("Pulsar-Audio-Space");
                    run(&shared, ctx);
                }
            },
        );
        let service = started
            .inspect_err(|error| tracing::error!("could not start the audio space: {error}"))
            .ok();
        Self {
            shared,
            service,
            sources: Vec::new(),
            answer: Answer::default(),
            placed: 0,
        }
    }

    /// Take the last answer.
    pub fn take(&mut self) {
        self.placed = 0;
        self.answer = lock(&self.shared.answer).clone();
    }

    /// Say where everything is now.
    pub fn tell(&mut self, world: &World, listener: [f64; 3], sounds: Vec<(u64, [f64; 3])>) {
        let sources = pulsar_solids::sources(world);
        let mut told = lock(&self.shared.told);
        if !same(&sources, &self.sources) {
            self.sources.clone_from(&sources);
            told.sources = Some(sources);
        }
        told.listener = listener;
        told.sounds = sounds;
        told.is_new = true;
        drop(told);
        self.shared.wake.notify_one();
    }

    /// How the sound `id` at `place` is heard. One that is not known yet is
    /// worked out here, which takes microseconds.
    pub fn heard(&mut self, id: u64, place: [f64; 3]) -> Heard {
        if let Some(heard) = self.answer.heard.get(&id) {
            return *heard;
        }
        let Some(solved) = &self.answer.solved else {
            return Heard::clear(place);
        };
        if self.placed >= AT_ONCE {
            return Heard::clear(place);
        }
        self.placed += 1;
        solved.search.hear(&solved.map, place)
    }

    /// The place the listener is in.
    pub fn place(&self) -> Place {
        self.answer.place
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        lock(&self.shared.told).closing = true;
        self.shared.wake.notify_one();
        if let Some(service) = self.service.take() {
            let _ = service.join();
        }
    }
}

// ── The thread ──────────────────────────────────────────────────────────────

fn run(shared: &Shared, ctx: &TaskContext) {
    let mut ground = Ground::default();
    let mut solved: Option<(Arc<Solved>, [f64; 3])> = None;
    let mut rest = Instant::now();
    let mut is_read = true;
    loop {
        ctx.heartbeat();
        let mut told = lock(&shared.told);
        ctx.set_idle(true);
        while !told.closing {
            let now = Instant::now();
            let wait = match (told.is_new || !is_read, rest > now) {
                (true, false) => break,
                (true, true) => rest - now,
                (false, _) => IDLE,
            };
            let woken = shared.wake.wait_timeout(told, wait);
            told = woken.unwrap_or_else(PoisonError::into_inner).0;
            ctx.heartbeat();
        }
        ctx.set_idle(false);
        if told.closing {
            return;
        }
        let began = Instant::now();
        told.is_new = false;
        let (listener, sounds) = (told.listener, told.sounds.clone());
        if let Some(sources) = told.sources.take() {
            ground.set_sources(sources);
        }
        drop(told);

        profiling::profile_scope!("Audio::Space");
        let map = ground.around(listener);
        is_read = ground.is_read;
        let shut = ground.shut(&map, listener);
        let is_near = |at: &[f64; 3]| (0..3).all(|i| (at[i] - listener[i]).abs() < MOVED);
        let found = match &solved {
            Some((solved, at))
                if Arc::ptr_eq(&solved.map, &map)
                    && is_near(at)
                    && solved.search.shut().is_like(&shut) =>
            {
                Arc::clone(solved)
            }
            _ => {
                let search = Search::new(&map, shut, listener, REACH as f32);
                let found = Arc::new(Solved { map, search });
                solved = Some((Arc::clone(&found), listener));
                found
            }
        };
        let heard = |(id, place): &(u64, [f64; 3])| (*id, found.search.hear(&found.map, *place));
        let answer = Answer {
            heard: Arc::new(sounds.iter().map(heard).collect()),
            place: found
                .map
                .place(found.search.shut(), listener)
                .unwrap_or_default(),
            solved: Some(found),
        };
        *lock(&shared.answer) = answer;
        rest = Instant::now() + REST.max(began.elapsed() * 3);
    }
}

/// What is solid around the listener, as tiles of open space.
#[derive(Default)]
struct Ground {
    sources: Vec<(Arc<dyn SolidSource>, u64)>,
    tiles: HashMap<[i32; 2], Arc<Tile>>,
    /// Those that something changed in. Each is as it was until it is read
    /// again: without it, all behind it would fall silent.
    old: HashSet<[i32; 2]>,
    map: Arc<Map>,
    /// Every tile around the listener was read.
    is_read: bool,
}

impl Ground {
    fn set_sources(&mut self, sources: Vec<Source>) {
        self.sources = sources
            .into_iter()
            .map(|(_, placed)| (placed.source, 0))
            .collect();
        self.old.extend(self.tiles.keys());
    }

    /// Mark the tiles that changed.
    fn take_changes(&mut self) {
        let mut regions = Vec::new();
        for (source, cursor) in &mut self.sources {
            *cursor = source.changes(*cursor, &mut regions);
        }
        if regions.is_empty() {
            return;
        }
        self.old.extend(self.tiles.keys().filter(|place| {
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

    /// The open space around `listener`, as far as it is read by now: the
    /// closest is read first.
    fn around(&mut self, listener: [f64; 3]) -> Arc<Map> {
        let began = Instant::now();
        self.take_changes();
        let at = [listener[0], listener[2]];
        let far = |place: &[i32; 2]| {
            let off = [0, 1].map(|i| {
                let low = f64::from(place[i]) * TILE;
                (low - at[i]).max(at[i] - low - TILE).max(0.0)
            });
            off[0].hypot(off[1])
        };
        let known = self.tiles.len();
        self.tiles.retain(|place, _| far(place) <= FORGET);
        self.old.retain(|place| self.tiles.contains_key(place));
        let mut changed = self.tiles.len() != known;
        let (min, max) = (
            tile_at(at[0] - REACH, at[1] - REACH),
            tile_at(at[0] + REACH, at[1] + REACH),
        );
        let mut missing: Vec<[i32; 2]> = (min[1]..=max[1])
            .flat_map(|z| (min[0]..=max[0]).map(move |x| [x, z]))
            .filter(|place| far(place) <= REACH)
            .filter(|place| !self.tiles.contains_key(place) || self.old.contains(place))
            .collect();
        missing.sort_by(|a, b| far(a).total_cmp(&far(b)));
        self.is_read = true;
        for place in missing {
            if began.elapsed() > READING {
                self.is_read = false;
                break;
            }
            self.tiles.insert(place, Arc::new(self.read(place)));
            self.old.remove(&place);
            changed = true;
        }
        if changed {
            let tiles = self
                .tiles
                .iter()
                .map(|(place, tile)| (*place, Arc::clone(tile)));
            self.map = Arc::new(Map::new(tiles));
        }
        Arc::clone(&self.map)
    }

    /// What the doors around `listener` shut now.
    fn shut(&self, map: &Map, listener: [f64; 3]) -> Shut {
        let around = Region::around(listener.into(), DVec3::splat(REACH));
        let mut movers = Vec::new();
        for (source, _) in &self.sources {
            source.movers(&around, &mut movers);
        }
        map.shut(movers.into_iter().map(|mover| Mover {
            centre: mover.centre.to_array(),
            half: mover.half.map(|half| half.to_array()),
            stuff: stuff(mover.surface),
        }))
    }

    fn read(&self, place: [i32; 2]) -> Tile {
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

// ── One sound's way to the listener ─────────────────────────────────────────

/// A sound as it is heard now. What is found of it a few times a second is
/// evened out: it glides from one doorway to the next.
#[derive(Clone, Debug, Default)]
pub struct Way {
    last: Option<Heard>,
    /// What is left of the way from where it was heard before.
    place: [f32; 3],
    loss: [f32; 3],
}

/// From the listener to where `heard` seems to be, all of its way long.
fn towards(heard: &Heard, listener: [f64; 3]) -> [f32; 3] {
    let to = [0, 1, 2].map(|i| (heard.from[i] - listener[i]) as f32);
    let near = to.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-3);
    to.map(|v| v / near * (near + heard.before as f32))
}

impl Way {
    /// Decibels that what is in between takes from the sound, around 1 kHz.
    pub fn behind(&self) -> f32 {
        self.last.map_or(0.0, |heard| heard.loss[1])
    }

    /// Where the sound seems to be, and the decibels it lost by band,
    /// `seconds` after the last call.
    pub fn follow(
        &mut self,
        heard: Heard,
        listener: [f64; 3],
        seconds: f32,
    ) -> ([f64; 3], [f32; 3]) {
        let now = towards(&heard, listener);
        let is_clear = |heard: &Heard| heard.before == 0.0 && heard.loss == [0.0; 3];
        if let Some(last) = self.last
            && !(is_clear(&last) && is_clear(&heard))
        {
            let before = towards(&last, listener);
            for i in 0..3 {
                self.place[i] += before[i] - now[i];
                self.loss[i] += last.loss[i] - heard.loss[i];
            }
        }
        self.last = Some(heard);
        let left = (-seconds.max(0.0) / GLIDE).exp();
        self.place = self.place.map(|v| v * left);
        self.loss = self.loss.map(|v| v * left);
        (
            [0, 1, 2].map(|i| listener[i] + f64::from(now[i] + self.place[i])),
            [0, 1, 2].map(|i| (heard.loss[i] + self.loss[i]).max(0.0)),
        )
    }
}

/// The amplitude left after `loss` decibels at the lowest band, and what is
/// in the air for the ones over it.
pub fn air(loss: [f32; 3], room: f32) -> (f32, Air) {
    let left = |db: f32| 10f32.powf(-db / 20.0);
    let level = left(loss[0]);
    let air = Air {
        middle: left((loss[1] - loss[0]).max(0.0)),
        high: left((loss[2] - loss[1]).max(0.0)),
        room: room * level,
    };
    (level, air)
}
