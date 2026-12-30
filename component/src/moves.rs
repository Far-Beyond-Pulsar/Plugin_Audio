//! What the level does that is heard: the steps of its characters, what hits
//! what, and the sounds of its sources, for those who play them and for
//! characters that listen ([`audio_api::Noises`]).
//!
//! It is no part of playing sounds. The audio system takes it each tick and
//! plays what the player hears of it; a dedicated server, which plays nothing,
//! has a system that takes it alone ([`update`]).

use std::collections::{HashMap, HashSet};

use audio_api::{Cause, Made, Noises};
use glam::DVec3;
use pulsar_component_lifecycle::{ActorCx, WorldActor};
use pulsar_events::gamma::DynValue;
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::SessionScope;

use crate::component::*;
use crate::steps::{Step, Walkers, force};
pub use crate::strikes::HIT;
use crate::strikes::Struck;

/// Seconds between two noises of a sound that loops.
const AGAIN: f32 = 1.0;
/// Hits that characters hear of one tick: the loudest.
const HITS: usize = 32;

/// Of one session. It is made with the first component that has a part in it.
#[derive(Default)]
pub struct Moves {
    /// Hits since the last tick.
    struck: Vec<Struck>,
    walkers: Walkers,
    /// Audio Sources that began or were written since the last tick.
    changed: Vec<Entity>,
    /// Those whose play-on-start has been taken.
    started: HashSet<Entity>,
    /// Those that loop, and the seconds until each is heard again.
    looping: HashMap<Entity, f32>,
}

/// What was heard of a tick.
#[derive(Default)]
pub struct Moved {
    pub steps: Vec<Step>,
    pub struck: Vec<Struck>,
}

impl Moved {
    #[cfg(feature = "playback")]
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty() && self.struck.is_empty()
    }
}

/// An Audio Source that characters hear while it plays.
fn heard(world: &World, instance: Entity) -> Option<&AudioSourceComponent> {
    let source = world.get::<AudioSourceComponent>(instance)?;
    let is_heard = source.enabled
        && source.noise_reach > 0.0
        && !source.sound_asset.is_empty()
        && attachments::is_enabled(world, instance);
    is_heard.then_some(source)
}

/// A noise of `instance`'s object.
fn made(world: &World, instance: Entity, reach: f32, at: DVec3, cause: Cause) -> Made {
    Made {
        at,
        reach,
        by: attachments::object_of(world, instance),
        cause,
    }
}

impl Moves {
    /// What happened in the last `seconds` of the game, with what scripts
    /// asked for in them. The player hears steps where `is_near` says, by how
    /// far they are heard.
    pub fn take(
        &mut self,
        world: &mut World,
        requests: &[AudioRequest],
        seconds: f32,
        is_near: impl Fn(DVec3, f32) -> bool,
    ) -> Moved {
        let ears = world.query::<&Noises>().next().map(|(ears, _)| ears);
        let moved = Moved {
            steps: (self.walkers).follow(world, seconds, is_near, ears.is_some()),
            struck: std::mem::take(&mut self.struck),
        };
        let mut noises = self.sources(world, requests, seconds);
        let Some(ears) = ears else {
            return moved;
        };
        noises.extend(moved.steps.iter().filter_map(|step| {
            let steps = world.get::<FootstepComponent>(step.instance)?;
            let reach = steps.noise_reach * force(step.speed);
            let at = step.ground.at;
            Some(made(world, step.instance, reach, at, Cause::Step))
        }));
        let mut hits: Vec<Made> = (moved.struck.iter())
            .filter_map(|struck| {
                let reach = struck.heard(world)?.noise_reach * struck.force();
                let cause = Cause::Hit(struck.objects[1]);
                Some(made(world, struck.instance, reach, struck.point, cause))
            })
            .collect();
        hits.sort_by(|a, b| b.reach.total_cmp(&a.reach));
        noises.extend(hits.into_iter().take(HITS));
        noises.retain(|made| made.reach > 0.0);
        if !noises.is_empty()
            && let Some(mut ears) = world.get_mut::<Noises>(ears)
        {
            noises.into_iter().for_each(|made| ears.make(made));
        }
        moved
    }

    /// The noises of the Audio Sources.
    fn sources(&mut self, world: &World, requests: &[AudioRequest], seconds: f32) -> Vec<Made> {
        let mut starting = Vec::new();
        for instance in self.changed.drain(..) {
            let source = world.get::<AudioSourceComponent>(instance);
            let starts = source.is_some_and(|source| {
                source.enabled
                    && source.play_on_start
                    && !source.sound_asset.is_empty()
                    && attachments::is_enabled(world, instance)
            });
            // One that was stopped counts as started, as in the audio system.
            if starts && self.started.insert(instance) && !is_stopped(world, instance) {
                starting.push(instance);
            }
        }
        for request in requests {
            match *request {
                AudioRequest::Play {
                    player: Player::Component(instance),
                    ..
                } => starting.push(instance),
                AudioRequest::Stop {
                    player: Player::Component(instance),
                    ..
                } => {
                    starting.retain(|other| *other != instance);
                    self.looping.remove(&instance);
                }
                _ => {}
            }
        }
        let mut noises = Vec::new();
        let mut ring = |instance: Entity, source: &AudioSourceComponent| {
            let at = position_of(world, instance).into();
            noises.push(made(world, instance, source.noise_reach, at, Cause::Sound));
        };
        for (&instance, left) in &mut self.looping {
            *left -= seconds;
            if *left <= 0.0 {
                *left = AGAIN;
                // It may have been told to be quiet for a while.
                heard(world, instance).inspect(|source| ring(instance, source));
            }
        }
        for instance in starting {
            let Some(source) = world.get::<AudioSourceComponent>(instance) else {
                continue;
            };
            if source.looping {
                self.looping.insert(instance, AGAIN);
            }
            heard(world, instance).inspect(|source| ring(instance, source));
        }
        noises
    }
}

/// The `pulsar.audio.moves` system of a build without playback.
#[cfg(not(feature = "playback"))]
pub fn update(ctx: &mut pulsar_world_registry::systems::SystemContext<'_>) {
    if !ctx.runtime.kind().is_playing() {
        return;
    }
    let requests = take_requests(ctx.world);
    if let Some(moves) = ctx.runtime.scope_mut().resource_mut::<Moves>() {
        moves.take(ctx.world, &requests, ctx.delta_seconds, |_, _| false);
    }
}

/// The game left a level: what its objects did is over.
pub fn level_ended(world: &mut World, scope: &mut SessionScope) {
    #[cfg(not(feature = "playback"))]
    take_requests(world);
    if let Some(moves) = scope.resource_mut::<Moves>() {
        moves.struck.clear();
        moves.changed.retain(|instance| world.is_alive(*instance));
        moves.started.retain(|instance| world.is_alive(*instance));
        moves
            .looping
            .retain(|instance, _| world.is_alive(*instance));
    }
}

// ── The components' lifecycle ───────────────────────────────────────────────

/// The moves of a session that is played.
fn of<'a>(cx: &'a mut ActorCx<'_>) -> Option<&'a mut Moves> {
    let is_playing = cx.kind().is_playing();
    is_playing.then(|| cx.session().get_or_insert_with(Moves::default))
}

/// An instance ended.
fn ended(cx: &mut ActorCx<'_>) {
    let Some(instance) = cx.instance else {
        return;
    };
    if let Some(moves) = cx.session().resource_mut::<Moves>() {
        moves.started.remove(&instance);
        moves.looping.remove(&instance);
    }
    #[cfg(feature = "playback")]
    crate::system::ended(cx, instance);
}

/// A sound source began or was written.
fn changed(cx: &mut ActorCx<'_>, instance: Entity) {
    #[cfg(feature = "playback")]
    crate::system::changed(cx, instance);
    #[cfg(not(feature = "playback"))]
    let _ = (cx, instance);
}

fn changed_source(cx: &mut ActorCx<'_>, instance: Entity) {
    if let Some(moves) = of(cx) {
        moves.changed.push(instance);
    }
    changed(cx, instance);
}

macro_rules! lifecycle {
    ($component:ident, $changed:ident) => {
        impl WorldActor for $component {
            fn enabled(&self) -> bool {
                self.enabled
            }

            fn construct(_: &mut World, cx: &mut ActorCx<'_>, instance: Entity) {
                $changed(cx, instance);
            }

            fn begin_play(_: &mut World, cx: &mut ActorCx<'_>, instance: Entity) {
                $changed(cx, instance);
            }

            fn end_play(_: &mut World, cx: &mut ActorCx<'_>) {
                ended(cx);
            }
        }
    };
}

lifecycle!(AudioSourceComponent, changed_source);
lifecycle!(AmbientSoundComponent, changed);
lifecycle!(SoundEffectComponent, changed);
lifecycle!(MusicComponent, changed);

impl WorldActor for ImpactSoundComponent {
    fn enabled(&self) -> bool {
        self.enabled
    }
}

/// The [`HIT`]s of an Impact Sound component's object.
pub fn struck(
    _: &mut World,
    cx: &mut ActorCx<'_>,
    instance: Entity,
    name: &str,
    fields: &[DynValue],
) {
    let struck = Struck::read(instance, cx, fields);
    let Some(moves) = of(cx) else {
        return;
    };
    match struck {
        Some(struck) => moves.struck.push(struck),
        None => tracing::warn!(event = name, "audio: a hit with unexpected fields"),
    }
}

impl WorldActor for FootstepComponent {
    fn enabled(&self) -> bool {
        self.enabled
    }

    fn construct(world: &mut World, cx: &mut ActorCx<'_>, instance: Entity) {
        let object = cx.entity;
        if let Some(moves) = cx.session().resource_mut::<Moves>() {
            moves.walkers.told(world, object, instance);
        }
    }

    fn begin_play(world: &mut World, cx: &mut ActorCx<'_>, instance: Entity) {
        let object = cx.entity;
        if let Some(moves) = of(cx) {
            moves.walkers.add(world, object, instance);
        }
        // Its first step comes at once.
        #[cfg(feature = "playback")]
        crate::system::opened(cx);
    }

    fn end_play(world: &mut World, cx: &mut ActorCx<'_>) {
        if let (Some(instance), Some(moves)) = (cx.instance, cx.session().resource_mut::<Moves>()) {
            moves.walkers.remove(world, instance);
        }
        ended(cx);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use glam::Vec3;
    use physics_api::world::{
        Blast, Bulk, Filter, Found, Hit, LayerMask, Physics, PhysicsHere, Placed, Push, Ray,
    };
    use pulsar_events::EventHub;
    use pulsar_scene_model::attachments::ComponentOwner;
    use pulsar_scene_model::components::{Transform, TransformValue};
    use pulsar_world_registry::SessionKind;

    use super::*;

    /// Level ground at a height of 0 that is grass, and gravel from an x of 0
    /// on, or all of it `floor`'s; and crates of a metre.
    pub struct Level {
        pub floor: Option<Entity>,
        pub crates: Vec<Entity>,
    }

    impl Physics for Level {
        fn layers(&self, _: &str) -> LayerMask {
            LayerMask::ALL
        }

        fn raycast(&self, ray: &Ray, _: &Filter) -> Option<Hit> {
            let distance = ray.origin.y as f32;
            let gravel = ray.origin.x >= 0.0;
            let is_met = ray.direction.y < 0.0 && (0.0..=ray.length).contains(&distance);
            is_met.then(|| Hit {
                found: Found {
                    object: self.floor,
                    component: None,
                    layers: LayerMask::ALL,
                    surface: if gravel { "gravel" } else { "grass" },
                },
                point: DVec3::new(ray.origin.x, 0.0, ray.origin.z),
                normal: Vec3::Y,
                distance,
            })
        }

        fn raycast_all(&self, _: &Ray, _: &Filter) -> Vec<Hit> {
            Vec::new()
        }

        fn sweep(&self, _: &Placed, _: Vec3, _: f32, _: &Filter) -> Option<Hit> {
            None
        }

        fn overlaps(&self, _: &Placed, _: &Filter) -> Vec<Found> {
            Vec::new()
        }

        fn bulk(&self, object: Entity) -> Option<Bulk> {
            self.crates.contains(&object).then_some(Bulk {
                size: Vec3::ONE,
                bottom: 0.0,
            })
        }

        fn push(&self, _: Push) {}

        fn blast(&self, _: Blast) {}
    }

    const TICK: f32 = 1.0 / 60.0;

    /// A level with characters that listen, and nobody who plays anything.
    struct Game {
        world: World,
        scope: SessionScope,
        ears: Entity,
    }

    impl Game {
        fn new() -> Self {
            let mut world = World::new();
            let (ears, physics) = (world.spawn(), world.spawn());
            world.insert(ears, Noises::default());
            let level = Level {
                floor: None,
                crates: Vec::new(),
            };
            world.insert(physics, PhysicsHere(Arc::new(level)));
            Self {
                world,
                scope: SessionScope::new(SessionKind::Headless),
                ears,
            }
        }

        fn put(&mut self, object: Entity, at: [f64; 3]) {
            let transform = TransformValue {
                position: at,
                ..TransformValue::default()
            };
            self.world.insert(object, Transform::new(transform));
        }

        /// An object at x = 0 with `component`, which begins to play.
        fn begin<T: WorldActor>(&mut self, component: T) -> Entity {
            let object = self.world.spawn();
            self.put(object, [0.0; 3]);
            self.world.insert(object, ComponentOwner::new(object, true));
            self.world.insert(object, component);
            let hub = EventHub::default();
            let mut cx = ActorCx::new(object, Some(object), &hub, &mut self.scope);
            T::begin_play(&mut self.world, &mut cx, object);
            object
        }

        /// What characters hear of the next tick.
        fn tick(&mut self) -> Vec<Made> {
            let requests = take_requests(&mut self.world);
            let moves = self.scope.get_or_insert_with(Moves::default);
            moves.take(&mut self.world, &requests, TICK, |_, _| false);
            let mut ears = self.world.get_mut::<Noises>(self.ears).unwrap();
            ears.take_made().into()
        }

        fn seconds(&mut self, seconds: f32) -> Vec<Made> {
            let ticks = (seconds / TICK).round() as u32;
            (0..ticks).flat_map(|_| self.tick()).collect()
        }

        /// `walkers` go along x at `speed` for ten seconds.
        fn walk(&mut self, walkers: &[Entity], speed: f64) -> Vec<Made> {
            let mut heard = Vec::new();
            for tick in 0..600 {
                for (n, walker) in walkers.iter().enumerate() {
                    let at = f64::from(tick) * f64::from(TICK) * speed;
                    self.put(*walker, [at, 0.0, n as f64]);
                }
                heard.extend(self.tick());
            }
            heard
        }
    }

    #[test]
    fn a_run_carries_further_than_a_walk() {
        let mut game = Game::new();
        let walker = game.begin(FootstepComponent {
            noise_reach: 10.0,
            ..FootstepComponent::default()
        });
        let walk = game.walk(&[walker], 1.4);
        assert!((18..=20).contains(&walk.len()), "{}", walk.len());
        let is_step = |made: &Made| made.cause == Cause::Step && made.by == walker;
        assert!(walk.iter().all(is_step), "{walk:?}");
        let run = game.walk(&[walker], 4.5);
        let reach = |made: &[Made]| made[made.len() / 2].reach;
        assert!((4.9..5.1).contains(&reach(&walk)), "{}", reach(&walk));
        assert!((9.9..=10.0).contains(&reach(&run)), "{}", reach(&run));

        // Whoever nobody listens to is not followed.
        game.world
            .get_mut::<FootstepComponent>(walker)
            .unwrap()
            .noise_reach = 0.0;
        assert!(game.walk(&[walker], 1.4).is_empty());
    }

    /// Of a crowd only so many are followed at once, and each takes about as
    /// many steps as it would alone.
    #[test]
    fn everyone_in_a_crowd_is_heard_walking() {
        let mut game = Game::new();
        let crowd: Vec<Entity> = (0..1000)
            .map(|_| game.begin(FootstepComponent::default()))
            .collect();
        let steps = game.walk(&crowd, 1.4);
        for walker in crowd {
            let own = steps.iter().filter(|made| made.by == walker).count();
            assert!((16..=20).contains(&own), "{own}");
        }
    }

    #[test]
    fn a_hit_carries_as_far_as_it_is_hard() {
        let mut game = Game::new();
        let object = game.begin(ImpactSoundComponent {
            noise_reach: 20.0,
            min_speed: 0.5,
            ..ImpactSoundComponent::default()
        });
        let floor = game.world.spawn();
        let mut hit = |speed: f64| {
            let fields = [
                DynValue::U64(object.bits()),
                DynValue::U64(floor.bits()),
                DynValue::F64(1.0),
                DynValue::F64(1.0),
                DynValue::F64(2.0),
                DynValue::F64(3.0),
                DynValue::F64(0.0),
                DynValue::F64(1.0),
                DynValue::F64(0.0),
                DynValue::F64(speed),
                DynValue::Str("wood".into()),
                DynValue::Str("concrete".into()),
            ];
            let hub = EventHub::default();
            let mut cx = ActorCx::new(object, Some(object), &hub, &mut game.scope);
            struck(&mut game.world, &mut cx, object, HIT, &fields);
            game.tick()
        };
        let expected = Made {
            at: DVec3::new(1.0, 2.0, 3.0),
            reach: 20.0,
            by: object,
            cause: Cause::Hit(floor),
        };
        assert_eq!(hit(8.0), [expected]);
        assert!((6.0..7.0).contains(&hit(1.0)[0].reach));
        assert!(hit(0.4).is_empty());
    }

    #[test]
    fn an_alarm_is_heard_until_it_stops_and_a_bell_once() {
        let mut game = Game::new();
        let sound = |looping, play_on_start, noise_reach| AudioSourceComponent {
            sound_asset: "alarm.wav".into(),
            looping,
            play_on_start,
            noise_reach,
            ..AudioSourceComponent::default()
        };
        // Nobody minds a radio unless it is told to carry.
        game.begin(sound(true, true, 0.0));
        assert!(game.seconds(2.5).is_empty());

        let alarm = game.begin(sound(true, true, 50.0));
        let rings = game.seconds(2.5);
        assert_eq!(rings.len(), 3, "{rings:?}");
        assert!(
            rings
                .iter()
                .all(|made| made.reach == 50.0 && made.by == alarm)
        );
        let player = Player::Component(alarm);
        request(&mut game.world, AudioRequest::Stop { player, fade: 0.0 });
        assert!(game.seconds(2.5).is_empty());

        // As it comes back with its object, or from a save.
        game.begin(AudioSourceComponent {
            is_stopped: true,
            ..sound(true, true, 50.0)
        });
        assert!(game.seconds(2.5).is_empty());

        let bell = game.begin(sound(false, false, 30.0));
        assert!(game.seconds(1.0).is_empty());
        let source = game.world.get::<AudioSourceComponent>(bell).unwrap();
        let sound = source.sound(&game.world, bell);
        let player = Player::Component(bell);
        request(&mut game.world, AudioRequest::Play { player, sound });
        assert_eq!(game.seconds(2.5).len(), 1);
        assert_eq!(game.seconds(1.0).len(), 0);
    }
}
