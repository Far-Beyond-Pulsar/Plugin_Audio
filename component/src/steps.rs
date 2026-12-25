//! Footsteps: when a character's foot comes down, how hard, and on what.
//!
//! A step is due each time the character has walked its stride over the
//! ground, and when it lands. What it stands on is asked of the simulation
//! with a ray: each tick for those near enough for the player to hear, and in
//! turns for the others, while there are characters that listen.

use std::collections::HashMap;

use glam::{DVec2, DVec3, Vec3};
use physics_api::world::{Filter, Physics, Ray};
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};

use crate::component::{FootstepComponent, position_of};
use crate::surface::Surface;

/// Metres a second of a walk: what a stride is authored for.
const WALK: f32 = 1.4;
/// Slower than this it does not walk: it is pushed, or turns.
const STANDS: f32 = 0.25;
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
/// Metres a second of a fall that is heard as it ends.
const FELL: f32 = 1.5;
/// Those followed in one tick, at most, that only characters may hear. Of more,
/// each has its turn.
const TURN: usize = 256;

/// One character with a Footstep component.
#[derive(Default)]
struct Walker {
    at: Option<DVec3>,
    /// What it stood on, and where that was.
    ground: Option<(Entity, DVec3)>,
    /// Metres since its last step.
    walked: f32,
    /// While it is in the air: how fast it fell, at most.
    falls: Option<f32>,
    /// Seconds since it was followed last.
    since: f32,
}

#[derive(Default)]
pub struct Walkers {
    of: HashMap<Entity, Walker>,
    turn: u64,
}

/// What is below a character.
#[derive(Debug)]
pub struct Ground {
    pub object: Option<Entity>,
    pub at: DVec3,
    /// Metres from its feet down to it.
    gap: f64,
    /// What its physics material says.
    pub surface: Surface,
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

fn below(physics: &dyn Physics, object: Entity, at: DVec3) -> Option<Ground> {
    let feet = physics.bulk(object).map_or(at.y, |bulk| bulk.bottom);
    let eye = DVec3::new(at.x, feet + f64::from(OVER), at.z);
    let ray = Ray::new(eye, Vec3::NEG_Y, OVER + UNDER);
    let filter = Filter {
        ignore: &[object],
        ..Filter::default()
    };
    physics.raycast(&ray, &filter).map(|hit| Ground {
        object: hit.object,
        at: hit.point,
        gap: feet - hit.point.y,
        surface: Surface::named(hit.surface),
    })
}

/// How hard a foot comes down at `speed`: 0.5 in a walk, 1 from a fast run on.
pub fn force(speed: f32) -> f32 {
    (0.5 * (speed / WALK).powf(0.6)).min(1.0)
}

/// Metres from one step to the next at `speed`, of `stride` in a walk: who
/// runs takes longer ones, though not as much longer as they are faster.
fn stride(stride: f32, speed: f32) -> f32 {
    stride.max(0.1) * (speed / WALK).sqrt().clamp(0.6, 2.2)
}

impl Walker {
    /// Follow it to `at` in `seconds`. A step it takes: how fast it goes, or
    /// falls, and where.
    fn follow(
        &mut self,
        world: &World,
        physics: &dyn Physics,
        object: Entity,
        (at, seconds): (DVec3, f32),
        step: f32,
    ) -> Option<(f32, Ground)> {
        let mut moved = at - self.at.replace(at)?;
        // A position that is not a number counts as being put elsewhere.
        let is_walked = moved.length() <= PUT.max(FASTEST * f64::from(seconds));
        if !is_walked || seconds.is_nan() || seconds <= 0.0 {
            *self = Self {
                at: Some(at),
                ..Self::default()
            };
            return None;
        }
        let speed_of = |moved: DVec3| (DVec2::new(moved.x, moved.z).length() as f32) / seconds;
        let rests = moved.length() as f32 / seconds < STANDS;
        if rests && self.falls.is_none() {
            // The first step of a walk comes at once.
            self.walked = f32::INFINITY;
            return None;
        }
        let falls = self.falls.is_some() && moved.y < 0.0;
        let ground = below(physics, object, at).filter(|ground| !falls || ground.gap < LANDS);
        let Some(ground) = ground else {
            let down = (-moved.y) as f32 / seconds;
            self.falls = Some(self.falls.unwrap_or(0.0).max(down));
            self.ground = None;
            return None;
        };
        // What carries it, a lift or a train, does not make it walk.
        let carrier = ground
            .object
            .map(|object| (object, DVec3::from(position_of(world, object))));
        let before = std::mem::replace(&mut self.ground, carrier);
        let is_new = match (carrier, before) {
            (Some((object, now)), Some((last, then))) if object == last => {
                moved -= now - then;
                false
            }
            // Whether that moves is seen in the next tick.
            (Some(_), _) => true,
            (None, _) => false,
        };
        let speed = speed_of(moved);
        if let Some(fell) = self.falls.take()
            && fell > FELL
        {
            self.walked = 0.0;
            return Some((WALK + fell, ground));
        }
        if is_new {
            return None;
        }
        if speed < STANDS {
            self.walked = f32::INFINITY;
            return None;
        }
        self.walked += speed * seconds;
        if self.walked < stride(step, speed) {
            return None;
        }
        self.walked = 0.0;
        Some((speed, ground))
    }
}

impl Walkers {
    /// `instance` began, or was written.
    pub fn add(&mut self, instance: Entity) {
        self.of.entry(instance).or_default();
    }

    pub fn remove(&mut self, instance: Entity) {
        self.of.remove(&instance);
    }

    /// The steps of the last `seconds` of the game: of those the player may
    /// hear, who are where `is_near` says, by how far their steps are heard,
    /// and of the others too, while characters are `listening`.
    pub fn follow(
        &mut self,
        world: &World,
        seconds: f32,
        is_near: impl Fn(DVec3, f32) -> bool,
        listening: bool,
    ) -> Vec<Step> {
        if self.of.is_empty() {
            return Vec::new();
        }
        let Some(physics) = physics_api::world::of(world) else {
            return Vec::new();
        };
        let turns = self.of.len().div_ceil(TURN) as u64;
        self.turn = self.turn.wrapping_add(1);
        let turn = self.turn % turns;
        let mut taken = Vec::new();
        for (&instance, walker) in &mut self.of {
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
            let object = attachments::object_of(world, instance);
            let since = std::mem::take(&mut walker.since);
            let step = walker.follow(world, physics, object, (at, since), steps.stride);
            taken.extend(step.map(|(speed, ground)| Step {
                instance,
                speed,
                ground,
                is_near,
            }));
        }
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
            let surface = ground.object.map_or(ground.surface, |object| {
                surface_of(world, object, ground.surface)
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
            walkers.add(character);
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
                let (world, last) = (&self.world, &mut self.last);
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
}
