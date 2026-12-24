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
    Beyond, COLUMN, COLUMNS, Heard, Map, Mover, Panel, Passage, Place, Search, Shut, Solid, Stuff,
    TILE, Tile, tile_at,
};
use editor_task_queue::{ServiceDescription, ServiceHandle, TaskContext, ThreadRole};
use glam::DVec3;
use pulsar_scenedb::World;
use pulsar_solids::{ColumnArea, PlacedSource, Region, SolidColumns, SolidSource};

/// Metres of way a sound is followed around corners.
const REACH: f64 = 64.0;
/// The same, from where a passage leads to.
const BEYOND: f64 = 32.0;
/// The closest passages that sounds come through.
const PASSAGES: usize = 6;
/// The level that is this much further away than is read is forgotten.
const FORGET: f64 = 2.0 * TILE;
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
    /// Those that sounds come through, closest first.
    passages: Vec<Passage>,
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
    listener: [f64; 3],
    /// What is behind each passage, and how what is at it is heard.
    beyond: Vec<(Arc<Beyond>, Heard)>,
}

impl Solved {
    fn hear(&self, place: [f64; 3]) -> Heard {
        let straight = self.search.hear(&self.map, place);
        self.beyond.iter().fold(straight, |heard, (beyond, way)| {
            let through = beyond.hear(&self.map, self.listener, way, place);
            heard.and(&through, self.listener)
        })
    }
}

fn opening(opening: &pulsar_solids::Opening) -> audio_space::Opening {
    audio_space::Opening {
        centre: opening.centre.to_array(),
        axes: [DVec3::X, DVec3::Y, DVec3::Z].map(|axis| (opening.turn * axis).to_array()),
        half: opening.half.to_array(),
    }
}

/// The passages closest to `listener`.
fn closest(mut passages: Vec<pulsar_solids::Passage>, listener: DVec3) -> Vec<Passage> {
    let far = |passage: &pulsar_solids::Passage| passage.entry.centre.distance(listener);
    passages.retain(|passage| far(passage) < REACH);
    passages.sort_by(|a, b| far(a).total_cmp(&far(b)));
    passages.truncate(PASSAGES);
    let sides = |passage: &pulsar_solids::Passage| Passage {
        entry: opening(&passage.entry),
        exit: opening(&passage.exit),
    };
    passages.iter().map(sides).collect()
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
    passages: Vec<Passage>,
    /// Where the listener was when the game last said.
    listener: Option<[f64; 3]>,
    /// The passage the listener went through since then.
    crossed: Option<Passage>,
    answer: Answer,
    /// The passage the listener went through since the answer was looked for.
    after: Option<Passage>,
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
            passages: Vec::new(),
            listener: None,
            crossed: None,
            answer: Answer::default(),
            after: None,
            placed: 0,
        }
    }

    /// Take the last answer, for a listener who is at `listener` now.
    pub fn take(&mut self, listener: Option<[f64; 3]>) {
        self.placed = 0;
        self.answer = lock(&self.shared.answer).clone();
        let (Some(from), Some(to)) = (self.listener, listener) else {
            (self.crossed, self.after) = (None, None);
            return;
        };
        let mut passages = self.passages.iter();
        self.crossed = passages.find(|p| p.is_way(from, to)).copied();
        // Those that were near then: they need not be any more.
        self.after = self.answer.solved.as_ref().and_then(|solved| {
            let mut passages = solved.beyond.iter().map(|(beyond, _)| beyond.passage());
            passages.find(|p| p.is_way(solved.listener, to)).copied()
        });
    }

    /// Say where everything is now.
    pub fn tell(&mut self, world: &World, listener: [f64; 3], sounds: Vec<(u64, [f64; 3])>) {
        let sources = pulsar_solids::sources(world);
        self.passages = closest(pulsar_solids::passages(world), listener.into());
        self.listener = Some(listener);
        let mut told = lock(&self.shared.told);
        if !same(&sources, &self.sources) {
            self.sources.clone_from(&sources);
            told.sources = Some(sources);
        }
        told.listener = listener;
        told.sounds = sounds;
        told.passages.clone_from(&self.passages);
        told.is_new = true;
        drop(told);
        self.shared.wake.notify_one();
    }

    /// Metres to `place` by the shortest way there is, walls or not: straight,
    /// or through a passage.
    pub fn distance(&self, listener: [f64; 3], place: [f64; 3]) -> f64 {
        let (listener, place) = (DVec3::from(listener), DVec3::from(place));
        let through = self.passages.iter().map(|Passage { entry, exit }| {
            let (to_it, on) = (DVec3::from(entry.centre), DVec3::from(exit.centre));
            let ways = listener.distance(to_it) + on.distance(place);
            (ways - 2.0 * entry.half[0].hypot(entry.half[1])).max(0.0)
        });
        through.fold(listener.distance(place), f64::min)
    }

    /// How the sound `id` at `place` is heard, and has been so far on its
    /// `way`. One that is not known yet is worked out here, which takes
    /// microseconds.
    pub fn heard(&mut self, id: u64, place: [f64; 3], way: &mut Way) -> Heard {
        if let Some(passage) = &self.crossed {
            way.carry(passage);
        }
        let heard = match (self.answer.heard.get(&id), &self.answer.solved) {
            (Some(heard), _) => *heard,
            (None, Some(solved)) if self.placed < AT_ONCE => {
                self.placed += 1;
                solved.hear(place)
            }
            _ => return Heard::clear(place),
        };
        match &self.after {
            Some(passage) => passage.carried(&heard),
            None => heard,
        }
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
    let mut solved: Option<Arc<Solved>> = None;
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
        let passages = told.passages.clone();
        if let Some(sources) = told.sources.take() {
            ground.set_sources(sources);
        }
        drop(told);

        profiling::profile_scope!("Audio::Space");
        let exits = passages
            .iter()
            .map(|passage| (passage.exit.centre.into(), BEYOND));
        let spots: Vec<Spot> = [(listener.into(), REACH)]
            .into_iter()
            .chain(exits)
            .collect();
        let map = ground.around(&spots);
        is_read = ground.is_read;
        let shut = ground.shut(&map, &spots);
        let is_near = |at: &[f64; 3]| (0..3).all(|i| (at[i] - listener[i]).abs() < MOVED);
        let last = solved
            .take()
            .filter(|last| Arc::ptr_eq(&last.map, &map) && last.search.shut().is_like(&shut));
        let is_same = |last: &Solved| {
            let known = last.beyond.iter().map(|(beyond, _)| beyond.passage());
            is_near(&last.listener) && known.eq(&passages)
        };
        let found = match last {
            Some(last) if is_same(&last) => last,
            last => {
                let search = Search::new(&map, shut.clone(), listener, REACH as f32);
                let known = last.as_ref().map_or(&[][..], |last| &last.beyond);
                let beyond = passages.iter().map(|passage| {
                    let known = known.iter().find(|(beyond, _)| beyond.passage() == passage);
                    let beyond = known.map(|(beyond, _)| Arc::clone(beyond));
                    let beyond = beyond.unwrap_or_else(|| {
                        let shut = shut.clone();
                        Arc::new(Beyond::new(&map, shut, *passage, BEYOND as f32))
                    });
                    (beyond, search.hear(&map, passage.entry.front()))
                });
                let beyond = beyond.collect();
                Arc::new(Solved {
                    map,
                    search,
                    listener,
                    beyond,
                })
            }
        };
        solved = Some(Arc::clone(&found));
        let heard = |(id, place): &(u64, [f64; 3])| (*id, found.hear(*place));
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

/// A place, and how many metres around it matter.
type Spot = (DVec3, f64);

/// Metres from `spot` to the tile at `place`, from above, past what matters.
fn past((at, reach): &Spot, place: [i32; 2]) -> f64 {
    let off = [(0, at.x), (1, at.z)].map(|(i, at)| {
        let low = f64::from(place[i]) * TILE;
        (low - at).max(at - low - TILE).max(0.0)
    });
    off[0].hypot(off[1]) - reach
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

    /// The open space around `spots`, as far as it is read by now: the first
    /// one's first, and the closest first.
    fn around(&mut self, spots: &[Spot]) -> Arc<Map> {
        let began = Instant::now();
        self.take_changes();
        let known = self.tiles.len();
        self.tiles
            .retain(|place, _| spots.iter().any(|spot| past(spot, *place) <= FORGET));
        self.old.retain(|place| self.tiles.contains_key(place));
        let mut changed = self.tiles.len() != known;
        let mut missing: Vec<[i32; 2]> = Vec::new();
        for spot in spots {
            let (at, reach) = spot;
            let (min, max) = (
                tile_at(at.x - reach, at.z - reach),
                tile_at(at.x + reach, at.z + reach),
            );
            let first = missing.len();
            for place in (min[1]..=max[1]).flat_map(|z| (min[0]..=max[0]).map(move |x| [x, z])) {
                let is_known = self.tiles.contains_key(&place) && !self.old.contains(&place);
                if past(spot, place) <= 0.0 && !is_known && !missing.contains(&place) {
                    missing.push(place);
                }
            }
            missing[first..].sort_by(|a, b| past(spot, *a).total_cmp(&past(spot, *b)));
        }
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

    /// What the doors around `spots` shut now.
    fn shut(&self, map: &Map, spots: &[Spot]) -> Shut {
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
    echo: f32,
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

    /// The listener went through `passage`: what they hear is around them as
    /// before.
    fn carry(&mut self, passage: &Passage) {
        self.last = self.last.map(|heard| passage.carried(&heard));
        self.place = passage.turned(self.place);
    }

    /// How the sound is heard, `seconds` after the last call: `from` is as far
    /// away as all of its way is long.
    pub fn follow(&mut self, heard: Heard, listener: [f64; 3], seconds: f32) -> Heard {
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
            self.echo += last.echo - heard.echo;
        }
        self.last = Some(heard);
        let left = (-seconds.max(0.0) / GLIDE).exp();
        self.place = self.place.map(|v| v * left);
        self.loss = self.loss.map(|v| v * left);
        self.echo *= left;
        Heard {
            from: [0, 1, 2].map(|i| listener[i] + f64::from(now[i] + self.place[i])),
            before: 0.0,
            loss: [0, 1, 2].map(|i| (heard.loss[i] + self.loss[i]).max(0.0)),
            echo: heard.echo + self.echo,
        }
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
