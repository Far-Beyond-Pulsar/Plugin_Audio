//! Footsteps: how hard a character's foot comes down, and on what.
//!
//! That it does, and where, is said by the engine's treads
//! ([`pulsar_treads`]): the character controller tells of its own feet. A
//! character that something else moves has none, so its steps are followed
//! here, by the same rule ([`strides`]), and told to everyone else too. What
//! it stands on is asked of the simulation with a ray: each tick for those
//! near enough for the player to hear, and in turns for the others, while
//! there are characters that listen.

use std::collections::{HashMap, HashSet};

use glam::{DVec3, Vec3};
use physics_api::character::CharacterController;
use physics_api::world::{Filter, Physics, Ray};
use pulsar_scene_model::motion::Stance;
use pulsar_scenedb::{Entity, World};
use pulsar_treads::soft::{Foot, SoftGrounds};
use pulsar_treads::strides::{Build, STANDS, Strides, WALK, Went};
use pulsar_treads::{Kind, Tread};

use crate::component::{FootstepComponent, position_of};
use crate::surface::Surface;

/// Metres over its feet that a character looks for the ground from, and as
/// far below them it still stands on it: down a stair, or on a slope.
const OVER: f32 = 0.4;
const UNDER: f32 = 0.25;
/// One that falls has landed when the ground is this near.
const LANDS: f64 = 0.05;
/// It did not walk so many metres at once, nor so many a second: it was put
/// there.
const PUT: f64 = 3.0;
const FASTEST: f64 = 40.0;
/// What a character weighs that has no body, newtons: 80 kg.
const WEIGHT: f32 = 785.0;
/// Those followed in one tick, at most, that only characters may hear. Of more,
/// each has its turn.
const TURN: usize = 256;

/// One character with a Footstep component.
struct Walker {
    object: Entity,
    at: Option<DVec3>,
    /// What it stood on, and where that was.
    ground: Option<(Entity, DVec3)>,
    strides: Strides,
    /// Seconds since it was followed last.
    since: f32,
}

impl Walker {
    fn new(object: Entity) -> Self {
        Self {
            object,
            at: None,
            ground: None,
            strides: Strides::default(),
            since: 0.0,
        }
    }
}

#[derive(Default)]
pub struct Walkers {
    of: HashMap<Entity, Walker>,
    /// The Footstep component of each object.
    on: HashMap<Entity, Entity>,
    turn: u64,
    /// The treads that were heard.
    heard: Option<u64>,
}

/// What is below a foot.
#[derive(Debug)]
pub struct Ground {
    pub object: Option<Entity>,
    pub at: DVec3,
    /// What its physics material says.
    pub surface: Surface,
    /// What lies on it, where the foot is in that and not on it.
    pub lies: Option<Surface>,
}

/// How high, in metres, something is over the ground that is a roof.
const ROOFS: f32 = 200.0;

/// The snow, mud, sand or ice that `tread` came down on.
fn laid(grounds: &SoftGrounds, physics: &dyn Physics, tread: &Tread) -> Option<Surface> {
    let [length, width] = tread.size;
    let foot = Foot {
        place: tread.at,
        normal: tread.up,
        pascals: tread.load / (length * width).max(1.0e-3),
    };
    let is_open = || {
        let from = tread.at + (tread.up * OVER).as_dvec3();
        let filter = Filter {
            ignore: &[tread.who],
            ..Filter::default()
        };
        (physics.raycast(&Ray::new(from, tread.up, ROOFS), &filter)).is_none()
    };
    let soft = grounds.at(&foot, &is_open)?;
    Some(Surface::named(soft.surface)).filter(|surface| *surface != Surface::Default)
}

/// A foot that came down.
#[derive(Debug)]
pub struct Step {
    /// The Footstep component.
    pub instance: Entity,
    /// How fast it went, or fell, metres a second.
    pub speed: f32,
    pub ground: Ground,
    /// The player is near enough to hear it.
    pub is_near: bool,
}

/// What is under `feet` of `object`, which stands with `up` up, and how far.
fn below(
    physics: &dyn Physics,
    object: Entity,
    (feet, up): (DVec3, Vec3),
) -> Option<(Ground, f64)> {
    let ray = Ray::new(feet + (up * OVER).as_dvec3(), -up, OVER + UNDER);
    let filter = Filter {
        ignore: &[object],
        ..Filter::default()
    };
    physics.raycast(&ray, &filter).map(|hit| {
        let ground = Ground {
            object: hit.object,
            at: hit.point,
            surface: Surface::named(hit.surface),
            lies: None,
        };
        (ground, (feet - hit.point).dot(up.as_dvec3()))
    })
}

/// How hard a foot comes down at `speed`: 0.5 in a walk, 1 from a fast run on.
pub fn force(speed: f32) -> f32 {
    (0.5 * (speed / WALK).powf(0.6)).min(1.0)
}

/// How a character of these steps walks.
fn build(steps: &FootstepComponent) -> Build {
    Build {
        stride: steps.stride.max(0.1),
        ..Build::default()
    }
}

impl Walker {
    /// Follow it to `at` in `seconds`. The feet it puts down go to `treads`.
    fn follow(
        &mut self,
        world: &World,
        physics: &dyn Physics,
        (at, seconds): (DVec3, f32),
        build: &Build,
        treads: &mut Vec<Tread>,
    ) {
        let object = self.object;
        let Some(before) = self.at.replace(at) else {
            return;
        };
        let mut moved = at - before;
        // A position that is not a number counts as being put elsewhere.
        let is_walked = moved.length() <= PUT.max(FASTEST * f64::from(seconds));
        if !is_walked || seconds.is_nan() || seconds <= 0.0 {
            *self = Self {
                at: Some(at),
                ..Self::new(object)
            };
            return;
        }
        let up = Stance::around(world, object) * Vec3::Y;
        // Its lowest point, where physics knows its shape and it stands level.
        let level = (up == Vec3::Y).then(|| physics.bulk(object)).flatten();
        let feet = level.map_or(at, |bulk| DVec3::new(at.x, bulk.bottom, at.z));
        let fell = self.strides.falls();
        let rests = moved.length() as f32 / seconds < STANDS;
        // Who rests stands: nobody has to look.
        let ground = if rests && !fell {
            None
        } else {
            let sinks = fell && moved.dot(up.as_dvec3()) < 0.0;
            let found = below(physics, object, (feet, up));
            let Some((ground, _)) = found.filter(|(_, gap)| !sinks || *gap < LANDS) else {
                self.ground = None;
                let went = Went {
                    at: feet,
                    up,
                    by: moved.as_vec3(),
                    seconds,
                    stands: false,
                };
                self.strides.follow(build, &went, |_| {});
                return;
            };
            Some(ground)
        };
        if let Some(ground) = &ground {
            // What carries it, a lift or a train, does not make it walk.
            let carrier = ground
                .object
                .map(|object| (object, DVec3::from(position_of(world, object))));
            match (carrier, std::mem::replace(&mut self.ground, carrier)) {
                (Some((object, now)), Some((last, then))) if object == last => moved -= now - then,
                // Whether that moves is seen in the next tick.
                (Some(_), _) if !fell => return,
                _ => {}
            }
        }
        let went = Went {
            at: ground.map_or(feet, |ground| ground.at),
            up,
            by: moved.as_vec3(),
            seconds,
            stands: true,
        };
        self.strides.follow(build, &went, |down| {
            treads.push(down.tread(object, up, build, WEIGHT));
        });
    }
}

impl Walkers {
    /// `instance`, on `object`, began or was written: how it walks is told to
    /// whoever moves it.
    pub fn add(&mut self, world: &mut World, object: Entity, instance: Entity) {
        pulsar_treads::listen(world);
        self.of
            .entry(instance)
            .or_insert_with(|| Walker::new(object));
        self.on.insert(object, instance);
        self.told(world, object, instance);
    }

    /// Tells whoever moves `object` how it walks, if that changed.
    pub fn told(&self, world: &mut World, object: Entity, instance: Entity) {
        if !self.of.contains_key(&instance) {
            return;
        }
        let Some(build) = world.get::<FootstepComponent>(instance).map(build) else {
            return;
        };
        if world.get::<Build>(object) != Some(&build) {
            world.insert(object, build);
        }
    }

    pub fn remove(&mut self, world: &mut World, instance: Entity) {
        let Some(walker) = self.of.remove(&instance) else {
            return;
        };
        if self.on.get(&walker.object) == Some(&instance) {
            self.on.remove(&walker.object);
            if world.is_alive(walker.object) {
                world.remove::<Build>(walker.object);
            }
        }
    }

    /// The steps since the last call, `seconds` of the game ago: of those the
    /// player may hear, who are where `is_near` says, by how far their steps
    /// are heard, and of the others too, while characters are `listening`.
    pub fn follow(
        &mut self,
        world: &mut World,
        seconds: f32,
        is_near: impl Fn(DVec3, f32) -> bool,
        listening: bool,
    ) -> Vec<Step> {
        if self.of.is_empty() {
            self.heard = None;
            return Vec::new();
        }
        // What was before the first of them is not theirs.
        let end = pulsar_treads::of(world).map_or(0, |treads| treads.end());
        let mut heard = self.heard.unwrap_or(end);
        let treads = self.walk(world, seconds, &is_near, listening);
        pulsar_treads::press(world, treads);
        let steps = self.hear(world, &mut heard, is_near, listening);
        self.heard = Some(heard);
        steps
    }

    /// The feet of those that no controller moves.
    fn walk(
        &mut self,
        world: &World,
        seconds: f32,
        is_near: &impl Fn(DVec3, f32) -> bool,
        listening: bool,
    ) -> Vec<Tread> {
        let mut treads = Vec::new();
        let Some(physics) = physics_api::world::of(world) else {
            return treads;
        };
        let controllers = CharacterController::resolve();
        let turns = self.of.len().div_ceil(TURN) as u64;
        self.turn = self.turn.wrapping_add(1);
        let turn = self.turn % turns;
        for (&instance, walker) in &mut self.of {
            if controllers.is_some_and(|of| of.on(world, walker.object).is_some()) {
                continue;
            }
            let Some(steps) = world.get::<FootstepComponent>(instance) else {
                continue;
            };
            let at = DVec3::from(position_of(world, instance));
            let is_near = is_near(at, steps.max_distance);
            if !steps.enabled || !(is_near || listening && steps.noise_reach > 0.0) {
                walker.at = None;
                walker.since = 0.0;
                continue;
            }
            walker.since += seconds;
            // Entities are numbered one by one.
            if !is_near && u64::from(instance.index()) % turns != turn {
                continue;
            }
            let since = std::mem::take(&mut walker.since);
            walker.follow(world, physics, (at, since), &build(steps), &mut treads);
        }
        treads
    }

    /// The treads since `heard` that are feet of theirs.
    fn hear(
        &self,
        world: &World,
        heard: &mut u64,
        is_near: impl Fn(DVec3, f32) -> bool,
        listening: bool,
    ) -> Vec<Step> {
        let mut taken = Vec::new();
        let (Some(treads), Some(physics)) =
            (pulsar_treads::of(world), physics_api::world::of(world))
        else {
            return taken;
        };
        let grounds = SoftGrounds::of(world);
        // Both feet of a landing are heard as one.
        let mut landed = HashSet::new();
        treads.read(heard, |tread| {
            let Some(&instance) = self.on.get(&tread.who) else {
                return;
            };
            let Some(steps) = world.get::<FootstepComponent>(instance) else {
                return;
            };
            let is_near = is_near(tread.at, steps.max_distance);
            let is_heard = is_near || listening && steps.noise_reach > 0.0;
            if tread.kind != Kind::Foot
                || !steps.enabled
                || !is_heard
                || tread.lands && !landed.insert(instance)
            {
                return;
            }
            let ground = below(physics, tread.who, (tread.at, tread.up));
            let ground = ground.map_or(
                Ground {
                    object: None,
                    at: tread.at,
                    surface: Surface::default(),
                    lies: None,
                },
                |(ground, _)| ground,
            );
            let lies = laid(&grounds, physics, tread);
            let ground = Ground { lies, ..ground };
            taken.push(Step {
                instance,
                speed: tread.speed + if tread.lands { WALK } else { 0.0 },
                ground,
                is_near,
            });
        });
        taken
    }
}

/// How the steps that the player hears are played.
#[cfg(feature = "playback")]
pub mod played {
    use std::collections::HashMap;

    use pulsar_scenedb::{Entity, World};

    use super::{Step, force};
    use crate::asset::Asset;
    use crate::component::{FootstepComponent, Place, Sound};
    use crate::graph::{self, Parameters, Value};
    use crate::music::Time;
    use crate::recorded::{Bank, Recording};
    use crate::strikes::played::surface_of;

    /// `last` is what each component's last step was, so that no two in a row
    /// are the same.
    pub fn sounds(
        world: &World,
        steps: &[Step],
        last: &mut HashMap<Entity, Recording>,
        dice: &mut impl FnMut() -> u64,
    ) -> Vec<Sound> {
        let mut sounds = Vec::new();
        for Step {
            instance,
            speed,
            ground,
            ..
        } in steps.iter().filter(|step| step.is_near)
        {
            let Some(steps) = world.get::<FootstepComponent>(*instance) else {
                continue;
            };
            let surface = ground.lies.unwrap_or_else(|| {
                ground.object.map_or(ground.surface, |object| {
                    surface_of(world, object, ground.surface)
                })
            });
            let mut parameters = Parameters::new();
            let asset = if steps.sound_asset.is_empty() {
                let before = last.get(instance).copied();
                let recording = Bank::step(surface).take(before, dice());
                last.insert(*instance, recording);
                Asset::Own(recording)
            } else {
                let surface = Value::Text(surface.name().to_owned());
                parameters.insert(graph::SURFACE.to_owned(), surface);
                parameters.insert(graph::SPEED.to_owned(), Value::Number(*speed));
                steps.sound_asset.0.as_str().into()
            };
            sounds.push(Sound {
                asset,
                channel: 0,
                volume: steps.volume * force(*speed),
                pitch: 1.0 + 0.05 * ((dice() % 1000) as f32 / 500.0 - 1.0),
                priority: steps.priority,
                looping: false,
                fade_in: 0.0,
                place: Place::Point {
                    position: ground.at.to_array(),
                    min_distance: steps.min_distance,
                    max_distance: steps.max_distance,
                    ignores_walls: false,
                },
                bus: steps.bus.0.clone(),
                parameters,
                on: Time::Now,
            });
        }
        sounds
    }
}

#[cfg(all(test, feature = "playback"))]
mod tests {
    use std::sync::Arc;

    use physics_api::world::PhysicsHere;
    use pulsar_scene_model::attachments::ComponentOwner;
    use pulsar_scene_model::components::{Transform, TransformValue};

    use super::*;
    use crate::asset::Asset;
    use crate::component::{Place, Sound};
    use crate::moves::tests::Level;
    use crate::recorded::{Bank, Recording};

    struct Walk {
        world: World,
        walkers: Walkers,
        character: Entity,
        floor: Entity,
        last: HashMap<Entity, Recording>,
        dice: u64,
    }

    const TICK: f64 = 1.0 / 60.0;

    impl Walk {
        fn new(steps: FootstepComponent) -> Self {
            let mut world = World::new();
            let (floor, character, physics) = (world.spawn(), world.spawn(), world.spawn());
            world.insert(floor, Transform::default());
            world.insert(character, Transform::default());
            world.insert(character, ComponentOwner::new(character, true));
            world.insert(character, steps);
            let level = Level {
                floor: Some(floor),
                crates: Vec::new(),
            };
            world.insert(physics, PhysicsHere(Arc::new(level)));
            let mut walkers = Walkers::default();
            walkers.add(&mut world, character, character);
            Self {
                world,
                walkers,
                character,
                floor,
                last: HashMap::new(),
                dice: 0,
            }
        }

        fn put(&mut self, object: Entity, at: [f64; 3]) {
            let transform = TransformValue {
                position: at,
                ..TransformValue::default()
            };
            self.world.insert(object, Transform::new(transform));
        }

        /// The steps of `seconds` in which it goes where `path` says.
        fn go(&mut self, seconds: f64, path: impl Fn(f64) -> [f64; 3]) -> Vec<Sound> {
            let mut sounds = Vec::new();
            for tick in 0..=(seconds / TICK) as u32 {
                let at = path(f64::from(tick) * TICK);
                self.put(self.character, at);
                let dice = &mut self.dice;
                let mut dice = || {
                    *dice += 7;
                    *dice
                };
                let (world, last) = (&mut self.world, &mut self.last);
                let steps = (self.walkers).follow(world, TICK as f32, |_, _| true, false);
                sounds.extend(played::sounds(world, &steps, last, &mut dice));
            }
            sounds
        }
    }

    fn recording(sound: &Sound) -> Recording {
        match sound.asset {
            Asset::Own(recording) => recording,
            ref other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_step_for_each_stride_from_what_the_ground_is_of() {
        let mut walk = Walk::new(FootstepComponent::default());
        let steps = walk.go(10.0, |t| [1.4 * t - 7.0, 0.0, 0.0]);
        // 14 m of 75 cm each.
        assert!((18..=20).contains(&steps.len()), "{}", steps.len());
        for (n, step) in steps.iter().enumerate() {
            let Place::Point { position, .. } = step.place else {
                panic!("{:?}", step.place);
            };
            let ground = [Bank::StepGrass, Bank::StepGravel][usize::from(position[0] >= 0.0)];
            assert_eq!(recording(step).bank, ground, "at {position:?}");
            assert!(
                n == 0 || recording(step) != recording(&steps[n - 1]),
                "twice the same"
            );
        }
        // Four times as fast is not four times as many, and harder.
        let run = walk.go(10.0, |t| [5.6 * t, 0.0, 0.0]);
        let per_metre = run.len() as f32 / steps.len() as f32 / 4.0;
        assert!((0.4..0.6).contains(&per_metre), "{per_metre}");
        assert!(run[5].volume > steps[5].volume);
    }

    #[test]
    fn who_stands_is_carried_or_is_put_elsewhere_makes_no_step() {
        let mut walk = Walk::new(FootstepComponent::default());
        assert!(walk.go(2.0, |_| [0.0; 3]).is_empty());
        assert!(walk.go(0.1, |_| [500.0, 0.0, 0.0]).is_empty());
        // On a train.
        let mut steps = 0;
        for tick in 0..120 {
            let at = [500.0 + 0.3 * f64::from(tick), 0.0, 0.0];
            walk.put(walk.floor, at);
            steps += walk.go(0.0, |_| at).len();
        }
        assert_eq!(steps, 0);
    }

    #[test]
    fn a_position_that_is_not_a_number_is_forgotten() {
        let mut walk = Walk::new(FootstepComponent::default());
        walk.go(1.0, |t| [1.4 * t, 0.0, 0.0]);
        assert!(walk.go(0.1, |_| [f64::NAN, 0.0, f64::INFINITY]).is_empty());
        assert!(!walk.go(10.0, |t| [1.4 * t, 0.0, 0.0]).is_empty());
    }

    #[test]
    fn a_landing_is_heard_and_harder_from_higher_up() {
        let mut walk = Walk::new(FootstepComponent::default());
        let mut fall = |height: f64| {
            let steps = walk.go(3.0, |t| [0.0, (height - 4.9 * t * t).max(0.0), 0.0]);
            assert_eq!(steps.len(), 1, "from {height} m");
            steps[0].volume
        };
        assert!(fall(3.0) > fall(0.3));
    }

    /// A controller moves it: only what that says is heard, wherever its
    /// transform goes.
    /// It says what a foot is in, and nothing where the ground is bare or wet.
    #[test]
    fn a_step_in_snow_is_of_snow() {
        use pulsar_treads::soft::{IsOpen, Soft, SoftGround};

        struct Lies(&'static str);
        impl SoftGround for Lies {
            fn at(&self, foot: &Foot, is_open: IsOpen<'_>) -> Option<Soft> {
                assert!((20_000.0..80_000.0).contains(&foot.pascals));
                Some(Soft {
                    surface: if is_open() { self.0 } else { "" },
                    ..Soft::default()
                })
            }
        }
        let walk = Walk::new(FootstepComponent::default());
        let physics = physics_api::world::of(&walk.world).unwrap();
        let tread = Tread {
            who: walk.character,
            part: 0,
            kind: Kind::Foot,
            at: DVec3::ZERO,
            went: Vec3::ZERO,
            up: Vec3::Y,
            forward: Vec3::X,
            size: [0.26, 0.1],
            load: WEIGHT,
            slides: Vec3::ZERO,
            speed: 1.4,
            lands: false,
        };
        let on = |surface| laid(&SoftGrounds(vec![Arc::new(Lies(surface))]), physics, &tread);
        assert_eq!(on("snow"), Some(Surface::Snow));
        assert_eq!(on("ice"), Some(Surface::Ice));
        assert_eq!((on(""), on("water")), (None, None));
        assert_eq!(laid(&SoftGrounds::default(), physics, &tread), None);
    }

    #[test]
    fn the_feet_that_others_tell_of_are_heard() {
        let mut walk = Walk::new(FootstepComponent {
            stride: 0.5,
            ..FootstepComponent::default()
        });
        let build = *walk.world.get::<Build>(walk.character).unwrap();
        assert_eq!(build.stride, 0.5);
        walk.go(0.1, |_| [0.0; 3]);
        let foot = |foot, lands| Tread {
            who: walk.character,
            part: foot,
            kind: Kind::Foot,
            at: DVec3::X,
            went: Vec3::ZERO,
            up: Vec3::Y,
            forward: Vec3::X,
            size: build.foot,
            load: WEIGHT,
            slides: Vec3::ZERO,
            speed: 3.0,
            lands,
        };
        let one = [foot(0, false)];
        pulsar_treads::press(&mut walk.world, one);
        let heard = walk.go(0.1, |_| [0.0; 3]);
        assert_eq!(heard.len(), 1);
        assert_eq!(recording(&heard[0]).bank, Bank::StepGravel);
        // Both feet of a landing make one sound; a wheel makes none.
        let wheel = Tread {
            kind: Kind::Wheel,
            ..one[0]
        };
        let both = [
            Tread {
                part: 0,
                lands: true,
                ..one[0]
            },
            Tread {
                part: 1,
                lands: true,
                ..one[0]
            },
            wheel,
        ];
        pulsar_treads::press(&mut walk.world, both);
        assert_eq!(walk.go(0.1, |_| [0.0; 3]).len(), 1);
    }
}
