//! What is heard when things hit each other: the hits that the objects of
//! Impact Sound components heard, how far each carries, and which of them are
//! played.

use glam::DVec3;
use pulsar_component_lifecycle::ActorCx;
use pulsar_events::gamma::DynValue;
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};

use crate::component::ImpactSoundComponent;
use crate::surface::Surface;

/// The event it listens to.
pub const HIT: &str = "Hit";
/// Metres a second at which a hit is as loud as they get.
const FULL: f32 = 5.0;

/// One object that hit another.
#[derive(Clone, Debug, PartialEq)]
pub struct Struck {
    /// The Impact Sound component.
    pub instance: Entity,
    /// Its object and the other one.
    pub objects: [Entity; 2],
    pub point: DVec3,
    /// Metres a second.
    speed: f32,
    /// What their physics materials say.
    surfaces: [Surface; 2],
}

impl Struck {
    /// A [`HIT`] that `instance`'s object heard.
    pub fn read(instance: Entity, cx: &ActorCx<'_>, fields: &[DynValue]) -> Option<Self> {
        use DynValue::{F64, Str, U64};
        let [
            _,
            U64(other),
            F64(_impulse),
            F64(x),
            F64(y),
            F64(z),
            F64(_),
            F64(_),
            F64(_),
            F64(speed),
            Str(surface),
            Str(other_surface),
        ] = fields
        else {
            return None;
        };
        Some(Self {
            instance,
            objects: [cx.entity, Entity::from_bits(*other)],
            point: DVec3::new(*x, *y, *z),
            speed: *speed as f32,
            surfaces: [surface, other_surface].map(|name| Surface::named(name)),
        })
    }

    /// Its component, while a hit so hard is heard at all.
    pub fn heard<'w>(&self, world: &'w World) -> Option<&'w ImpactSoundComponent> {
        let impact = world.get::<ImpactSoundComponent>(self.instance)?;
        let is_heard = impact.enabled
            && self.speed >= impact.min_speed
            && attachments::is_enabled(world, self.instance);
        is_heard.then_some(impact)
    }

    /// How loud it is, of 1.
    pub fn force(&self) -> f32 {
        (self.speed / FULL).powf(0.7).min(1.0)
    }
}

/// How the hits that the player hears are played.
#[cfg(feature = "playback")]
pub mod played {
    use physics_api::world::Physics;
    use pulsar_scene_model::attachments;
    use pulsar_scenedb::{Entity, World};
    use pulsar_world_registry::ViewPose;

    use super::Struck;
    use crate::asset::Asset;
    use crate::component::{ImpactSoundComponent, Place, Sound};
    use crate::graph::{self, Parameters, Value};
    use crate::music::Time;
    use crate::recorded::Bank;
    use crate::spatial::distance;
    use crate::surface::Surface;

    /// Hits that are played in one tick: those that are heard best. When a wall
    /// falls over nobody counts its bricks.
    pub const MOST: usize = 8;
    /// Each time it is played so much higher or lower, at most.
    const PITCH: f32 = 0.05;
    /// Metres from side to side of what the recordings are of, about. What is
    /// larger sounds lower.
    pub const SIZE: f32 = 0.4;
    /// How loud the other thing is next to the one that has the component, and
    /// how much lower than it was recorded: hard ground, and ground that gives
    /// way.
    const HARD: (f32, f32) = (0.45, 1.0);
    const LOOSE: (f32, f32) = (0.8, 0.85);

    /// What `object` is made of: what its Impact Sound component says, or else
    /// its physics material.
    pub fn surface_of(world: &World, object: Entity, material: Surface) -> Surface {
        let said = attachments::enabled_components_of::<ImpactSoundComponent>(world, object);
        let said = said.into_iter().map(|(_, impact)| impact.surface);
        let mut said = said.filter(|surface| *surface != Surface::Default);
        said.next().unwrap_or(material)
    }

    /// Metres from side to side of `object`, on average. Where no simulation
    /// tells, it is as large as what was recorded.
    fn size(physics: Option<&dyn Physics>, object: Entity) -> f32 {
        let bulk = physics.and_then(|physics| physics.bulk(object));
        bulk.map_or(SIZE, |bulk| bulk.size.abs().element_product().cbrt())
    }

    /// How much higher or lower a thing of `size` sounds than what was recorded.
    pub fn pitch(size: f32) -> f32 {
        (SIZE / size.max(0.01)).powf(0.35).clamp(0.6, 1.6)
    }

    /// The sounds of those of `struck` that are heard best from `listener`.
    ///
    /// Each component plays its own object. What that hits is heard too: from its
    /// own component when it has one, or else from here.
    pub fn sounds(
        world: &World,
        struck: Vec<Struck>,
        listener: Option<&ViewPose>,
        dice: &mut impl FnMut() -> u64,
    ) -> Vec<Sound> {
        let mut heard: Vec<(f32, Struck, &ImpactSoundComponent)> = struck
            .into_iter()
            .filter_map(|struck| {
                let impact = struck.heard(world)?;
                let far = listener.map_or(0.0, |l| distance(l, struck.point.to_array()));
                let near = impact.min_distance.max(0.01) / far.max(impact.min_distance.max(0.01));
                let loud = struck.speed * impact.volume * near;
                (far < impact.max_distance).then_some((loud, struck, impact))
            })
            .collect();
        heard.sort_by(|a, b| b.0.total_cmp(&a.0));
        let physics = physics_api::world::of(world);
        let mut sounds = Vec::new();
        for (_, struck, impact) in heard.into_iter().take(MOST) {
            let volume = impact.volume * struck.force();
            let [object, other] = struck.objects;
            let surface = |n: usize| surface_of(world, struck.objects[n], struck.surfaces[n]);
            let mut parameters = Parameters::new();
            // What is played: how loud, and how much higher or lower.
            let mut parts: Vec<(Asset, f32, f32)> = Vec::new();
            if impact.sound_asset.is_empty() {
                let [own, met] = [0, 1].map(|n| Bank::hit(surface(n)));
                let pitch = pitch(size(physics, object));
                parts.push((Asset::Own(own.take(None, dice())), volume, pitch));
                let speaks =
                    attachments::enabled_components_of::<ImpactSoundComponent>(world, other);
                let speaks = speaks.into_iter().any(|(_, impact)| impact.enabled);
                if met != own && !speaks {
                    // The ground sounds lower the larger what falls on it is.
                    let (part, lower) = if met.is_hit() { HARD } else { LOOSE };
                    let asset = Asset::Own(met.take(None, dice()));
                    parts.push((asset, volume * part, pitch.sqrt() * lower));
                }
            } else {
                let text = |n: usize| Value::Text(surface(n).name().to_owned());
                parameters.extend([
                    (graph::SURFACE.to_owned(), text(0)),
                    (graph::OTHER_SURFACE.to_owned(), text(1)),
                    (graph::SPEED.to_owned(), Value::Number(struck.speed)),
                    (graph::SIZE.to_owned(), Value::Number(size(physics, object))),
                ]);
                parts.push((impact.sound_asset.0.as_str().into(), volume, 1.0));
            }
            for (asset, volume, pitch) in parts {
                let off = (dice() % 1000) as f32 / 500.0 - 1.0;
                sounds.push(Sound {
                    asset,
                    channel: 0,
                    volume,
                    pitch: pitch * (1.0 + PITCH * off),
                    priority: impact.priority,
                    looping: false,
                    fade_in: 0.0,
                    place: Place::Point {
                        position: struck.point.to_array(),
                        min_distance: impact.min_distance,
                        max_distance: impact.max_distance,
                        ignores_walls: false,
                    },
                    bus: impact.bus.0.clone(),
                    parameters: parameters.clone(),
                    on: Time::Now,
                });
            }
        }
        sounds
    }
}

#[cfg(all(test, feature = "playback"))]
mod tests {
    use std::sync::Arc;

    use physics_api::world::PhysicsHere;
    use pulsar_scene_model::attachments::NewInstance;

    use super::played::{MOST, SIZE, pitch, sounds};
    use super::*;
    use crate::asset::Asset;
    use crate::component::IMPACT_SOUND_CLASS_NAME;
    use crate::component::Sound;
    use crate::moves::tests::Level;
    use crate::recorded::Bank;

    struct Yard {
        world: World,
        crates: Vec<Entity>,
        floor: Entity,
    }

    impl Yard {
        /// `count` crates with `impact`, and a floor.
        fn new(count: usize, impact: &ImpactSoundComponent) -> Self {
            let mut world = World::new();
            let (floor, physics) = (world.spawn(), world.spawn());
            let crates: Vec<Entity> = (0..count)
                .map(|_| {
                    let object = world.spawn();
                    let class = NewInstance::new(IMPACT_SOUND_CLASS_NAME);
                    let instance = attachments::spawn_instance(&mut world, object, class).unwrap();
                    world.insert(instance, impact.clone());
                    object
                })
                .collect();
            let level = Level {
                floor: None,
                crates: crates.clone(),
            };
            world.insert(physics, PhysicsHere(Arc::new(level)));
            Self {
                world,
                crates,
                floor,
            }
        }

        fn hit(&self, objects: [Entity; 2], speed: f32) -> Struck {
            Struck {
                instance: attachments::instances(&self.world, objects[0])[0],
                objects,
                point: DVec3::ZERO,
                speed,
                surfaces: [Surface::Wood, Surface::Concrete],
            }
        }

        fn sounds(&self, struck: Vec<Struck>) -> Vec<Sound> {
            sounds(&self.world, struck, None, &mut || 3)
        }
    }

    fn bank(sound: &Sound) -> Bank {
        match sound.asset {
            Asset::Own(recording) => recording.bank,
            ref other => panic!("{other:?}"),
        }
    }

    #[test]
    fn both_are_heard_and_each_once() {
        let yard = Yard::new(2, &ImpactSoundComponent::default());
        let [one, other] = [yard.crates[0], yard.crates[1]];
        let banks = |struck| -> Vec<Bank> { yard.sounds(struck).iter().map(bank).collect() };
        let fall = yard.hit([one, yard.floor], 4.0);
        assert_eq!(banks(vec![fall]), [Bank::HitWood, Bank::HitStone]);
        let both = vec![yard.hit([one, other], 4.0), yard.hit([other, one], 4.0)];
        assert_eq!(banks(both).len(), 2);
        assert!(banks(vec![yard.hit([one, yard.floor], 0.2)]).is_empty());
    }

    #[test]
    fn what_the_component_says_it_is_of_is_over_the_physics_material() {
        let glass = ImpactSoundComponent {
            surface: Surface::Glass,
            ..ImpactSoundComponent::default()
        };
        let yard = Yard::new(1, &glass);
        let sounds = yard.sounds(vec![yard.hit([yard.crates[0], yard.floor], 4.0)]);
        assert_eq!(bank(&sounds[0]), Bank::HitGlass);
    }

    #[test]
    fn of_very_many_the_loudest_are_played() {
        let yard = Yard::new(100, &ImpactSoundComponent::default());
        let speed = |n: usize| 0.5 + 0.01 * n as f32;
        let hit = |(n, object): (usize, &Entity)| yard.hit([*object, yard.floor], speed(n));
        let sounds = yard.sounds(yard.crates.iter().enumerate().map(hit).collect());
        let crates = sounds.iter().filter(|sound| bank(sound) == Bank::HitWood);
        let volumes: Vec<f32> = crates.map(|sound| sound.volume).collect();
        assert_eq!(volumes.len(), MOST);
        let least = (speed(100 - MOST) / FULL).powf(0.7);
        assert!(volumes.iter().all(|v| *v >= least), "{volumes:?}");
    }

    #[test]
    fn harder_is_louder_and_larger_is_lower() {
        for file in ["", "bang.wav"] {
            let bang = ImpactSoundComponent {
                sound_asset: file.into(),
                ..ImpactSoundComponent::default()
            };
            let yard = Yard::new(1, &bang);
            let hit = |speed| yard.sounds(vec![yard.hit([yard.crates[0], yard.floor], speed)]);
            let [soft, hard] = [1.0, 6.0].map(|speed| hit(speed).remove(0));
            assert!(file.is_empty() || hard.asset == file.into());
            assert_eq!(hard.volume, 1.0);
            assert!(soft.volume < 0.5);
        }
        assert!(pitch(2.0) < 0.7 && pitch(SIZE) == 1.0 && pitch(0.05) > 1.5);
    }
}
