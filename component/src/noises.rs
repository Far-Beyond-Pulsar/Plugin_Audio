//! How noises spread through the level, for characters that listen
//! ([`audio_api`]).
//!
//! Sound takes the same ways in both directions, so one search from a noise
//! serves everyone who may hear it. A thread of its own does them, started by
//! the first noise that is asked about. It is no part of playing sounds: a
//! dedicated server has it too.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use audio_api::{Heard, Noise, Noises, Ways};
use editor_task_queue::{ServiceDescription, ServiceHandle, TaskContext, ThreadRole};
use glam::DVec3;
use pulsar_scenedb::World;
use pulsar_world_registry::SessionScope;
use pulsar_world_registry::systems::SystemContext;
use quasar_space::{Beyond, Map, Passage, Search, Tile};

use crate::ground::{self, Source, Spot, Tiles, past, same};

/// Metres a noise is followed around corners, however loud it is.
const REACH: f64 = 64.0;
/// Decibels less that sound half as loud: a noise carries half as far where
/// this many are lost on its way.
const HALF: f64 = 10.0;
/// The closest passages that a noise goes through.
const PASSAGES: usize = 6;
/// A noise is made at someone's feet: metres over them that it goes out from,
/// clear of the ground.
const RAISED: f64 = 0.5;
/// Noises this near each other spread alike.
const ALIKE: f64 = 0.25;
/// The last noises, whose ways and tiles are kept.
const RECENT: usize = 16;
/// Tiles that are kept beyond those of the last noises: half a megabyte each.
const KEPT: usize = 128;
/// How old it may be what is known of doors, and how long the level takes to
/// say it: it keeps that up only while it is asked, as of its next frame.
const DOORS_AGE: Duration = Duration::from_millis(100);
const DOORS_WAIT: Duration = Duration::from_millis(50);
/// A service with nothing to do still shows that it is alive.
const IDLE: Duration = Duration::from_secs(1);

/// The ways of one noise.
struct Found {
    made: DVec3,
    /// Where it goes out from: [`RAISED`] over that.
    at: DVec3,
    reach: f32,
    spots: Vec<Spot>,
    tiles: Vec<([i32; 2], Arc<Tile>)>,
    map: Arc<Map>,
    search: Search,
    /// What is behind each passage, and how it is heard at its entry.
    beyond: Vec<(Beyond, quasar_space::Heard)>,
}

impl Found {
    fn is_like(&self, at: DVec3, reach: f32, passages: &[Passage]) -> bool {
        let known = self.beyond.iter().map(|(beyond, _)| beyond.passage());
        self.reach == reach && self.made.distance(at) < ALIKE && known.eq(passages)
    }
}

impl Ways for Found {
    fn to(&self, ears: DVec3) -> Heard {
        let (at, ears) = (self.at.to_array(), ears.to_array());
        let heard = |heard: quasar_space::Heard, from: DVec3| {
            let way = DVec3::from(heard.from).distance(self.at) + heard.before;
            Heard {
                from,
                way,
                metres: way * (f64::from(heard.loss[1]) / HALF).exp2(),
            }
        };
        let straight = heard(self.search.hear(&self.map, ears), self.made);
        let through = self.beyond.iter().map(|(beyond, way)| {
            let from = beyond.passage().exit.centre.into();
            heard(beyond.hear(&self.map, at, way, ears), from)
        });
        through.fold(straight, |a, b| if b.metres < a.metres { b } else { a })
    }
}

#[derive(Default)]
struct Told {
    asked: Vec<Arc<Noise>>,
    passages: Vec<pulsar_solids::Passage>,
    /// The level's solid things, when they are others than before.
    sources: Option<Vec<Source>>,
    closing: bool,
}

#[derive(Default)]
struct Shared {
    told: Mutex<Told>,
    wake: Condvar,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The game's end of it. Dropping it ends its thread.
struct Finder {
    shared: Arc<Shared>,
    service: Option<ServiceHandle<()>>,
    sources: Vec<Source>,
}

impl Finder {
    fn start() -> Self {
        let shared = Arc::new(Shared::default());
        let started = editor_task_queue::spawn_service(
            ServiceDescription::new(
                "Noises",
                "audio",
                "Pulsar-Audio-Noises",
                ThreadRole::Service,
            )
            .owner("audio_plugin")
            .heartbeat(Duration::from_secs(30)),
            {
                let shared = Arc::clone(&shared);
                move |ctx| {
                    profiling::set_thread_name("Pulsar-Audio-Noises");
                    run(&shared, ctx);
                }
            },
        );
        let service = started
            .inspect_err(|error| tracing::error!("could not follow noises: {error}"))
            .ok();
        Self {
            shared,
            service,
            sources: Vec::new(),
        }
    }

    fn find(&mut self, world: &World, asked: Vec<Arc<Noise>>) {
        let sources = pulsar_solids::sources(world);
        let mut told = lock(&self.shared.told);
        if !same(&sources, &self.sources) {
            self.sources.clone_from(&sources);
            told.sources = Some(sources);
        }
        told.passages = pulsar_solids::passages(world);
        told.asked.extend(asked);
        drop(told);
        self.shared.wake.notify_one();
    }
}

impl Drop for Finder {
    fn drop(&mut self) {
        lock(&self.shared.told).closing = true;
        self.shared.wake.notify_one();
        if let Some(service) = self.service.take() {
            let _ = service.join();
        }
    }
}

/// The `pulsar.audio.noises` system.
pub fn update(ctx: &mut SystemContext<'_>) {
    if ctx.runtime.kind().is_playing() {
        answer(ctx.world, ctx.runtime.scope_mut());
    }
}

/// Take what was asked, and have it found.
fn answer(world: &mut World, scope: &mut SessionScope) {
    let mut noises = world.query::<&Noises>();
    let waiting = noises.find(|(_, noises)| noises.is_asked() || !noises.is_answered());
    let Some(entity) = waiting.map(|(entity, _)| entity) else {
        return;
    };
    let asked = world.get_mut::<Noises>(entity);
    let asked = asked.map_or_else(Vec::new, |mut noises| noises.answer());
    if !asked.is_empty() {
        profiling::profile_scope!("Audio::Noises");
        scope.get_or_insert_with(Finder::start).find(world, asked);
    }
}

/// The level ended: the next one's walls are others.
pub fn level_ended(_: &mut World, scope: &mut SessionScope) {
    drop(scope.remove_resource::<Finder>());
}

// ── The thread ──────────────────────────────────────────────────────────────

fn run(shared: &Shared, ctx: &TaskContext) {
    let mut tiles = Tiles::default();
    let mut recent: VecDeque<Arc<Found>> = VecDeque::new();
    let mut doors_asked: Option<Instant> = None;
    loop {
        ctx.heartbeat();
        let mut told = lock(&shared.told);
        ctx.set_idle(true);
        while !told.closing && told.asked.is_empty() {
            let woken = shared.wake.wait_timeout(told, IDLE);
            told = woken.unwrap_or_else(PoisonError::into_inner).0;
            ctx.heartbeat();
        }
        ctx.set_idle(false);
        if told.closing {
            return;
        }
        let asked = std::mem::take(&mut told.asked);
        let passages = std::mem::take(&mut told.passages);
        if let Some(sources) = told.sources.take() {
            tiles.set_sources(sources);
        }
        drop(told);

        profiling::profile_scope!("Audio::Noises");
        if doors_asked.is_none_or(|asked| asked.elapsed() > DOORS_AGE) {
            asked
                .iter()
                .for_each(|noise| tiles.ask_doors(noise.at, noise.reach.into()));
            std::thread::sleep(DOORS_WAIT);
        }
        tiles.take_changes();
        for noise in asked {
            // Nobody waits for it any more.
            if Arc::strong_count(&noise) == 1 {
                continue;
            }
            if lock(&shared.told).closing {
                return;
            }
            ctx.heartbeat();
            doors_asked = Some(Instant::now());
            let found = find(&mut tiles, &recent, &passages, noise.at, noise.reach);
            noise.found(Arc::clone(&found) as Arc<dyn Ways>);
            recent.retain(|other| !Arc::ptr_eq(other, &found));
            recent.push_front(found);
            recent.truncate(RECENT);
            if tiles.known().count() > KEPT {
                let mut spots = recent.iter().flat_map(|found| &found.spots);
                let spots: Vec<Spot> = spots.by_ref().copied().collect();
                tiles.retain(|place| spots.iter().any(|spot| past(spot, *place) <= 0.0));
            }
        }
    }
}

/// The ways of a noise at `at`: those of a recent one when nothing changed.
fn find(
    tiles: &mut Tiles,
    recent: &VecDeque<Arc<Found>>,
    passages: &[pulsar_solids::Passage],
    made: DVec3,
    reach: f32,
) -> Arc<Found> {
    let at = made + DVec3::Y * RAISED;
    let far = (f64::from(reach) / f64::from(Search::KNOWN)).min(REACH);
    // Whoever goes in at the entry comes out at the exit, and so does what
    // they hear: the search goes the other way, from the noise to the ears.
    let turned = passages.iter().map(|passage| pulsar_solids::Passage {
        entry: passage.exit,
        exit: passage.entry,
    });
    let on = |passage: &pulsar_solids::Passage| far - passage.entry.centre.distance(at);
    let mut passages: Vec<_> = turned.filter(|p| on(p) > 0.0).collect();
    passages.sort_by(|a, b| on(b).total_cmp(&on(a)));
    passages.truncate(PASSAGES);
    let spots: Vec<Spot> = std::iter::once((at, far))
        .chain(passages.iter().map(|p| (p.exit.centre, on(p))))
        .collect();
    let passages: Vec<Passage> = passages.iter().map(ground::passage).collect();
    for place in tiles.missing(&spots) {
        tiles.read(place);
    }
    let is_near = |place: &[i32; 2]| spots.iter().any(|spot| past(spot, *place) <= 0.0);
    let mut near: Vec<_> = tiles.known().filter(|(place, _)| is_near(place)).collect();
    near.sort_by_key(|(place, _)| *place);

    let is_same = |((a, one), (b, two)): (&([i32; 2], Arc<Tile>), &([i32; 2], Arc<Tile>))| {
        a == b && Arc::ptr_eq(one, two)
    };
    let here = |found: &&Arc<Found>| {
        found.tiles.len() == near.len() && found.tiles.iter().zip(&near).all(is_same)
    };
    let alike = recent.iter().filter(here).find(|found| {
        found.is_like(made, reach, &passages)
            && found.search.shut().is_like(&tiles.shut(&found.map, &spots))
    });
    if let Some(alike) = alike {
        return Arc::clone(alike);
    }
    let map = recent.iter().find(here).map_or_else(
        || Arc::new(Map::new(near.iter().cloned())),
        |found| Arc::clone(&found.map),
    );
    let shut = tiles.shut(&map, &spots);
    let search = Search::new(&map, shut.clone(), at.to_array(), far as f32);
    let beyond = passages.iter().zip(&spots[1..]).map(|(passage, (_, on))| {
        let way = search.hear(&map, passage.entry.front());
        let beyond = Beyond::new(&map, shut.clone(), *passage, *on as f32);
        (beyond, way)
    });
    Arc::new(Found {
        made,
        at,
        reach,
        beyond: beyond.collect(),
        spots,
        tiles: near,
        search,
        map,
    })
}

#[cfg(test)]
mod tests {
    use pulsar_solids::{Mover, Opening};

    use super::*;
    use crate::ground::tests::{Leads, WallSource, Walls};

    struct Level {
        world: World,
        scope: SessionScope,
        noises: pulsar_scenedb::Entity,
        walls: Arc<WallSource>,
    }

    impl Level {
        /// Ground at 0, and a ceiling at 3 m.
        fn new() -> Self {
            let mut world = World::new();
            let walls = Arc::new(WallSource::default());
            let entity = world.spawn();
            world.insert(entity, Walls(Arc::clone(&walls)));
            let noises = world.spawn();
            world.insert(noises, Noises::default());
            let scope = SessionScope::new(pulsar_world_registry::SessionKind::Headless);
            let mut level = Self {
                world,
                scope,
                noises,
                walls,
            };
            level.stand(vec![]);
            level
        }

        fn stand(&mut self, mut blocks: Vec<[[f64; 3]; 2]>) {
            blocks.push([[-300.0, 3.0, -300.0], [300.0, 4.0, 300.0]]);
            self.walls.set(blocks);
        }

        fn noise(&mut self, at: [f64; 3], reach: f32) -> Arc<Noise> {
            let mut noises = self.world.get_mut::<Noises>(self.noises).unwrap();
            let noise = noises.ask(at.into(), reach);
            drop(noises);
            answer(&mut self.world, &mut self.scope);
            let began = Instant::now();
            while noise.ways().is_none() {
                assert!(began.elapsed().as_secs() < 30, "nobody answers");
                std::thread::sleep(Duration::from_millis(1));
            }
            noise
        }

        fn heard(&mut self, at: [f64; 3], ears: [f64; 3]) -> Heard {
            self.noise(at, 30.0).ways().unwrap().to(ears.into())
        }
    }

    /// A wall across z = 0, with a doorway from x = 5 to 6.5.
    fn wall_with_doorway() -> Vec<[[f64; 3]; 2]> {
        vec![
            [[-300.0, 0.0, -0.25], [5.0, 3.0, 0.0]],
            [[6.5, 0.0, -0.25], [300.0, 3.0, 0.0]],
        ]
    }

    #[test]
    fn a_noise_comes_by_the_doorway_until_the_door_is_shut() {
        let mut level = Level::new();
        let (at, ears) = ([0.0, 0.0, -4.0], [0.0, 1.6, 4.0]);
        let open = level.heard(at, ears);
        assert!((open.way - 8.07).abs() < 0.05, "{open:?}");
        assert!((open.metres - open.way).abs() < 0.01, "{open:?}");

        level.stand(wall_with_doorway());
        let around = level.heard(at, ears);
        // By the near side of the doorway it is twice 6.4 m.
        assert!((12.5..14.0).contains(&around.way), "{around:?}");
        assert!((around.way..30.0).contains(&around.metres), "{around:?}");
        assert_eq!(around.from, DVec3::from(at));

        *level.walls.doors.lock().unwrap() = vec![Mover {
            centre: [5.75, 1.5, -0.1].into(),
            half: [
                glam::Vec3::X * 0.8,
                glam::Vec3::Y * 1.5,
                glam::Vec3::Z * 0.03,
            ],
            surface: "metal",
        }];
        let shut = level.heard(at, ears);
        assert!(shut.metres > 2.0 * around.metres, "{shut:?}, {around:?}");
        level.walls.doors.lock().unwrap().clear();
        assert_eq!(level.heard(at, ears), around);
    }

    #[test]
    fn a_door_across_a_corridor_needs_no_frame() {
        let mut level = Level::new();
        // A corridor along z, 2 m wide.
        level.stand(vec![
            [[-300.0, 0.0, -300.0], [4.0, 3.0, 300.0]],
            [[6.0, 0.0, -300.0], [300.0, 3.0, 300.0]],
        ]);
        let (at, ears) = ([5.0, 0.0, -6.0], [5.0, 1.6, 5.0]);
        let open = level.heard(at, ears);
        assert!((open.metres - open.way).abs() < 0.01, "{open:?}");
        *level.walls.doors.lock().unwrap() = vec![Mover {
            centre: [5.0, 1.5, 0.7].into(),
            half: [glam::Vec3::X, glam::Vec3::Y * 1.5, glam::Vec3::Z * 0.03],
            surface: "wood",
        }];
        let shut = level.heard(at, ears);
        assert!((shut.way - open.way).abs() < 0.05, "{shut:?}, {open:?}");
        assert!(shut.metres > 3.0 * open.metres, "{shut:?}, {open:?}");
        level.walls.doors.lock().unwrap().clear();
        assert_eq!(level.heard(at, ears), open);
    }

    #[test]
    fn a_noise_goes_through_a_portal_the_way_someone_who_hears_it_would_look() {
        let mut level = Level::new();
        let opening = |x: f64, turn: f64| Opening {
            centre: [x, 1.4, 0.0].into(),
            turn: glam::DQuat::from_rotation_y(turn),
            half: [1.0, 1.3].into(),
        };
        // Whoever goes in here, towards -z, comes out 200 m to the right,
        // towards -z.
        let there = pulsar_solids::Passage {
            entry: opening(0.0, 0.0),
            exit: opening(200.0, std::f64::consts::PI),
        };
        let (here, beyond) = ([0.0, 0.0, 4.0], [200.0, 0.0, -4.0]);
        assert!(level.heard(beyond, here).metres > 100.0);
        let leads = level.world.spawn();
        level.world.insert(leads, Leads(vec![there]));
        let heard = level.heard(beyond, here);
        assert!((7.9..8.3).contains(&heard.way), "{heard:?}");
        assert!(heard.metres < 20.0, "{heard:?}");
        assert_eq!(heard.from, there.entry.centre);
        // It leads one way only.
        assert!(level.heard(here, beyond).metres > 100.0);
    }

    #[test]
    fn a_noise_where_one_just_was_is_not_followed_again() {
        let mut level = Level::new();
        let one = level.noise([0.0, 0.0, 0.0], 20.0);
        let is_same =
            |a: &Noise, b: &Noise| std::ptr::addr_eq(a.ways().unwrap(), b.ways().unwrap());
        let again = level.noise([0.1, 0.0, 0.0], 20.0);
        assert!(is_same(&one, &again));
        level.stand(wall_with_doorway());
        let changed = level.noise([0.1, 0.0, 0.0], 20.0);
        assert!(!is_same(&one, &changed));
        level_ended(&mut level.world, &mut level.scope);
        assert!(level.scope.resource::<Finder>().is_none());
    }
}
