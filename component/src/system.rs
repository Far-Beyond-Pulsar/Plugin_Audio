//! The audio system: once a tick it starts what scripts and starting sources
//! asked for, and sets every playing sound's level from where the view is.
//!
//! The session's state (and with it the audio threads) is made when the
//! session has its first sound component or request, and dropped with the
//! session, which silences everything. The editor's own, unplayed world makes
//! no sound.
//!
//! The components' lifecycle says which sources began, changed or ended, so a
//! tick costs what is playing, not what the level holds.

use std::collections::HashSet;
use std::sync::Arc;

use audio_mixer::{MixerStats, Start, StereoGain, VoiceControl};
use pulsar_component_lifecycle::{ActorCx, WorldActor};
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};
use pulsar_settings::project::Watch;
use pulsar_world_registry::{SessionKind, SessionScope, SystemContext, ViewPose};

use crate::component::*;
use crate::engine::{AudioEngine, Listening, PlayCommand};
use crate::settings::AudioConfig;
use crate::spatial::{positional_gain, zone_level};

struct Playing {
    player: Player,
    control: Arc<VoiceControl>,
    sound: Sound,
}

/// One session's audio.
struct AudioSession {
    engine: AudioEngine,
    /// The project's mix, re-read when `settings` reports a change.
    config: AudioConfig,
    settings: Watch,
    playing: Vec<Playing>,
    /// Sources whose play-on-start has been taken.
    started: HashSet<Entity>,
    /// Sources that began or were written since the last tick.
    changed: Vec<Entity>,
    /// Sources that ended since the last tick.
    ended: Vec<Entity>,
}

/// What `sound` is heard as from `listener`, mixed as `config` says.
fn gain(config: &AudioConfig, listener: Option<&ViewPose>, sound: &Sound) -> StereoGain {
    let volume = sound.volume * config.volume(sound.bus);
    match sound.place {
        Place::Screen => StereoGain::centred(volume),
        Place::Point {
            position,
            min_distance,
            max_distance,
        } => positional_gain(
            listener,
            position,
            volume,
            min_distance,
            max_distance,
            config,
        ),
        Place::Zone {
            position,
            radius,
            fade,
        } => {
            let distance = listener.map_or(0.0, |l| {
                (0..3)
                    .map(|i| ((position[i] - l.position[i]) as f32).powi(2))
                    .sum::<f32>()
                    .sqrt()
            });
            StereoGain::centred(volume * zone_level(distance, radius, fade))
        }
    }
}

/// The sound of an enabled source, and whether it starts with the game.
fn source(world: &World, instance: Entity) -> Option<(Sound, bool)> {
    if !attachments::is_enabled(world, instance) {
        return None;
    }
    let (enabled, sound, play_on_start) =
        if let Some(c) = world.get::<AudioSourceComponent>(instance) {
            (c.enabled, c.sound(world, instance), c.play_on_start)
        } else if let Some(c) = world.get::<AmbientSoundComponent>(instance) {
            (c.enabled, c.sound(world, instance), c.play_on_start)
        } else {
            let c = world.get::<SoundEffectComponent>(instance)?;
            (c.enabled, c.sound(world, instance), false)
        };
    (enabled && !sound.asset.is_empty()).then_some((sound, play_on_start))
}

impl AudioSession {
    fn new(listening: Listening) -> Self {
        Self {
            engine: AudioEngine::start(listening),
            config: AudioConfig::default(),
            settings: Watch::new(
                engine_state::settings::global_config(),
                crate::settings::OWNER,
            ),
            playing: Vec::new(),
            started: HashSet::new(),
            changed: Vec::new(),
            ended: Vec::new(),
        }
    }

    fn of(scope: &mut SessionScope) -> &mut Self {
        let listening = match scope.kind() {
            SessionKind::Headless => Listening::Nobody,
            _ => Listening::Device,
        };
        scope.get_or_insert_with(|| Self::new(listening))
    }

    fn tick(
        &mut self,
        world: &mut World,
        requests: Vec<AudioRequest>,
        listener: Option<&ViewPose>,
    ) {
        self.apply_settings(engine_state::settings::global_config());
        self.engine.tick();
        self.take_ended();
        self.take_changed(world, listener);
        for request in requests {
            self.take_request(request, listener);
        }
        let ended = self.follow(world, listener);
        crate::component::ended(world, &ended);
    }

    fn start(&mut self, player: Player, sound: Sound, listener: Option<&ViewPose>) {
        let control = VoiceControl::new(
            gain(&self.config, listener, &sound),
            sound.pitch,
            sound.priority,
        );
        self.engine.play(PlayCommand {
            asset: sound.asset.clone(),
            control: Arc::clone(&control),
            start: Start {
                looping: sound.looping,
                mono: matches!(sound.place, Place::Point { .. }),
                fade_in: sound.fade_in,
                from: 0.0,
            },
        });
        self.playing.push(Playing {
            player,
            control,
            sound,
        });
    }

    fn stop(&mut self, player: Player, fade: f32) {
        for playing in self.playing.iter().filter(|p| p.player == player) {
            playing.control.stop(fade);
        }
    }

    /// Take the project's settings when they changed.
    fn apply_settings(&mut self, config: &engine_state::settings::ConfigManager) {
        if self.settings.take() {
            self.config = AudioConfig::from_config(config);
            self.engine.set_clip_budget(self.config.clip_cache_bytes);
            self.engine.set_most_heard(self.config.max_voices);
        }
    }

    /// A source that went away: its loop ends with it, a one-shot plays out
    /// where it was. It may start again if it comes back.
    fn take_ended(&mut self) {
        if self.ended.is_empty() {
            return;
        }
        let ended: HashSet<Entity> = self.ended.drain(..).collect();
        for playing in &self.playing {
            if let Player::Component(instance) = playing.player
                && playing.sound.looping
                && ended.contains(&instance)
            {
                playing.control.stop(0.0);
            }
        }
        self.started.retain(|instance| !ended.contains(instance));
    }

    /// Sources that began or were written: what plays follows its component,
    /// and one that starts with the game starts.
    fn take_changed(&mut self, world: &World, listener: Option<&ViewPose>) {
        if self.changed.is_empty() {
            return;
        }
        // Each once, in the order they began.
        let mut seen = HashSet::new();
        let mut changed = std::mem::take(&mut self.changed);
        changed.retain(|instance| seen.insert(*instance));
        for playing in &mut self.playing {
            if let Player::Component(instance) = playing.player
                && seen.contains(&instance)
                && let Some((sound, _)) = source(world, instance)
            {
                playing.control.set_pitch(sound.pitch);
                playing.control.set_priority(sound.priority);
                // What it plays, and how it started, stay.
                playing.sound = Sound {
                    asset: std::mem::take(&mut playing.sound.asset),
                    looping: playing.sound.looping,
                    fade_in: playing.sound.fade_in,
                    ..sound
                };
            }
        }
        for instance in changed {
            let Some((sound, play_on_start)) = source(world, instance) else {
                continue;
            };
            if play_on_start && self.started.insert(instance) {
                self.start(Player::Component(instance), sound, listener);
            } else {
                self.engine.preload(&sound.asset, sound.looping);
            }
        }
    }

    fn take_request(&mut self, request: AudioRequest, listener: Option<&ViewPose>) {
        match request {
            AudioRequest::Play { player, sound } => {
                // A looping sound plays once per source; one-shots overlap.
                if sound.looping {
                    self.stop(player, 0.0);
                }
                self.start(player, sound, listener);
            }
            AudioRequest::Stop { player, fade } => self.stop(player, fade),
            AudioRequest::SetVolume { handle, volume } => {
                for playing in self.of_handle(handle) {
                    playing.sound.volume = volume;
                }
            }
            AudioRequest::SetPitch { handle, pitch } => {
                for playing in self.of_handle(handle) {
                    playing.control.set_pitch(pitch);
                }
            }
        }
    }

    fn of_handle(&mut self, handle: i64) -> impl Iterator<Item = &mut Playing> {
        self.playing
            .iter_mut()
            .filter(move |playing| playing.player == Player::Handle(handle))
    }

    /// Every playing sound from where its object and the view are now.
    /// Returns the handles whose sounds have ended.
    fn follow(&mut self, world: &World, listener: Option<&ViewPose>) -> Vec<i64> {
        let mut ended = Vec::new();
        self.playing.retain_mut(|playing| {
            if playing.control.is_finished() {
                if let Player::Handle(handle) = playing.player {
                    ended.push(handle);
                }
                return false;
            }
            if let Player::Component(instance) = playing.player
                && let Place::Point { position, .. } | Place::Zone { position, .. } =
                    &mut playing.sound.place
                && world.is_alive(instance)
            {
                *position = position_of(world, instance);
            }
            playing
                .control
                .set_gain(gain(&self.config, listener, &playing.sound));
            true
        });
        ended
    }
}

// ── The components' lifecycle ───────────────────────────────────────────────

/// `instance` began or was written, in a session that is played.
fn changed(cx: &mut ActorCx<'_>, instance: Entity) {
    if cx.kind().is_playing() {
        AudioSession::of(cx.session()).changed.push(instance);
    }
}

fn ended(cx: &mut ActorCx<'_>) {
    let instance = cx.instance;
    if let Some(session) = cx.session().resource_mut::<AudioSession>() {
        session.ended.extend(instance);
    }
}

macro_rules! lifecycle {
    ($component:ident) => {
        impl WorldActor for $component {
            fn enabled(&self) -> bool {
                self.enabled
            }

            fn construct(_: &mut World, cx: &mut ActorCx<'_>, instance: Entity) {
                changed(cx, instance);
            }

            fn begin_play(_: &mut World, cx: &mut ActorCx<'_>, instance: Entity) {
                changed(cx, instance);
            }

            fn end_play(_: &mut World, cx: &mut ActorCx<'_>) {
                ended(cx);
            }
        }
    };
}

lifecycle!(AudioSourceComponent);
lifecycle!(AmbientSoundComponent);
lifecycle!(SoundEffectComponent);

// ── The session's hooks ─────────────────────────────────────────────────────

/// The game left a level for another one, with the level's objects gone: what
/// they were playing stops (one-shots included), and so does what scripts
/// started by a function. What was asked for is dropped with them. Sounds of
/// objects that persist (the game instance's) play on.
pub fn level_ended(world: &mut World, scope: &mut SessionScope) {
    let gone = |world: &World, player: Player| match player {
        Player::Component(instance) => !world.is_alive(instance),
        Player::Handle(_) => true,
    };
    let mut never_started = Vec::new();
    for request in take_requests(world) {
        match &request {
            AudioRequest::Play { player, .. } | AudioRequest::Stop { player, .. }
                if !gone(world, *player) =>
            {
                crate::component::request(world, request);
            }
            AudioRequest::Play {
                player: Player::Handle(handle),
                ..
            } => never_started.push(*handle),
            _ => {}
        }
    }
    crate::component::ended(world, &never_started);
    let Some(session) = scope.resource_mut::<AudioSession>() else {
        return;
    };
    session.take_ended();
    for playing in &session.playing {
        if gone(world, playing.player) {
            playing.control.stop(0.0);
        }
    }
}

/// The game was paused: every sound is silent at once and keeps its place.
/// The next tick lets them go on.
pub fn paused(scope: &mut SessionScope) {
    if let Some(session) = scope.resource_mut::<AudioSession>() {
        session.engine.hold(true);
    }
}

/// What the session's mixer is doing, once it has one.
pub fn stats(scope: &SessionScope) -> Option<MixerStats> {
    scope
        .resource::<AudioSession>()
        .map(|session| session.engine.stats())
}

/// The `pulsar.audio.update` system.
pub fn update(ctx: &mut SystemContext<'_>) {
    if !ctx.runtime.kind().is_playing() {
        return;
    }
    let requests = take_requests(ctx.world);
    let scope = ctx.runtime.scope_mut();
    if scope.resource::<AudioSession>().is_none() && requests.is_empty() {
        return;
    }
    profiling::profile_scope!("Audio::Update");
    let listener = scope.resource::<ViewPose>().copied();
    let listener = listener.as_ref();
    AudioSession::of(scope).tick(ctx.world, requests, listener);
}

#[cfg(test)]
mod tests {
    use audio_mixer::BLOCK;

    use super::*;
    use crate::engine::tests::{tone, until};

    /// A world and its session, heard by the test.
    struct Game {
        world: World,
        session: AudioSession,
        listener: ViewPose,
    }

    impl Game {
        fn new() -> Self {
            Self {
                world: World::new(),
                session: AudioSession::new(Listening::Caller),
                listener: ViewPose {
                    position: [0.0; 3],
                    forward: [0.0, 0.0, -1.0],
                    up: [0.0, 1.0, 0.0],
                },
            }
        }

        fn play(&mut self, asset: &str, volume: f32, looping: bool, place: Place) -> i64 {
            let sound = Sound {
                asset: asset.to_owned(),
                volume,
                pitch: 1.0,
                priority: 1.0,
                looping,
                fade_in: 0.0,
                place,
                bus: crate::settings::Bus::Source,
            };
            play(&mut self.world, sound)
        }

        /// One tick, and a little of what is heard.
        fn tick(&mut self) -> Vec<[f32; 2]> {
            let requests = take_requests(&mut self.world);
            self.session
                .tick(&mut self.world, requests, Some(&self.listener));
            let mut heard = vec![[0.0; 2]; 4 * BLOCK];
            self.session.engine.render(&mut heard);
            heard
        }

        fn is_heard(&self, handle: i64) -> bool {
            self.session
                .playing
                .iter()
                .any(|p| p.player == Player::Handle(handle) && p.control.is_mixed())
        }
    }

    /// The bug of a level with more loops than voices: the last ones were
    /// refused, and stayed silent for good.
    #[test]
    fn every_loop_of_a_crowded_level_is_heard_when_the_view_comes_near() {
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "hum.wav", 0.5);
        let mut game = Game::new();
        game.session.engine.set_most_heard(8);
        let place = |n: i32| Place::Point {
            position: [f64::from(n) * 10.0, 0.0, 0.0],
            min_distance: 2.0,
            max_distance: 60.0,
        };
        let loops: Vec<i64> = (0..200)
            .map(|n| game.play(&asset, 1.0, true, place(n)))
            .collect();
        until("the nearest is heard", || {
            game.tick();
            game.is_heard(loops[0])
        });
        assert!(!game.is_heard(loops[199]));
        assert_eq!(game.session.engine.stats().playing, 200);
        for n in [199, 100, 7] {
            game.listener.position[0] = f64::from(n) * 10.0;
            // Two ticks: the first tells the mixer, the second is all it is.
            game.tick();
            game.tick();
            assert!(game.is_heard(loops[n as usize]), "{n}");
            assert!(game.session.engine.stats().mixed <= 16, "{n}");
        }
        assert!(loops.iter().all(|handle| is_playing(&game.world, *handle)));
    }

    #[test]
    fn a_sound_is_heard_on_its_side_and_its_handle_ends_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "tick.wav", 0.1);
        let mut game = Game::new();
        let right = Place::Point {
            position: [5.0, 0.0, 0.0],
            min_distance: 2.0,
            max_distance: 30.0,
        };
        let handle = game.play(&asset, 1.0, false, right);
        let mut loudest = [0.0f32; 2];
        until("it ends", || {
            for frame in game.tick() {
                loudest = [0, 1].map(|ear| loudest[ear].max(frame[ear].abs()));
            }
            !is_playing(&game.world, handle)
        });
        assert!(
            loudest[1] > 0.1 && loudest[0] < 0.1 * loudest[1],
            "{loudest:?}"
        );
        assert!(game.session.playing.is_empty());
    }

    #[test]
    fn a_script_changes_and_stops_its_sound_by_the_handle() {
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "hum.wav", 0.5);
        let mut game = Game::new();
        let handle = game.play(&asset, 1.0, true, Place::Screen);
        until("it is heard", || {
            game.tick();
            game.is_heard(handle)
        });
        let volume = 0.0;
        request(&mut game.world, AudioRequest::SetVolume { handle, volume });
        game.tick();
        game.tick();
        assert!(!game.is_heard(handle) && is_playing(&game.world, handle));
        let player = Player::Handle(handle);
        request(&mut game.world, AudioRequest::Stop { player, fade: 0.0 });
        game.tick();
        game.tick();
        assert!(!is_playing(&game.world, handle));
    }
}
