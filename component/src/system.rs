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

use audio_mixer::voice::Start;
use audio_mixer::{StereoGain, VoiceControl};
use pulsar_component_lifecycle::{ActorCx, WorldActor};
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};
use pulsar_settings::project::Watch;
use pulsar_world_registry::{SessionKind, SessionScope, SystemContext, ViewPose};

use crate::component::*;
use crate::engine::{AudioEngine, PlayCommand};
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
    fn new(kind: SessionKind) -> Self {
        Self {
            engine: AudioEngine::start(kind != SessionKind::Headless),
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
        let kind = scope.kind();
        scope.get_or_insert_with(|| Self::new(kind))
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
        session.engine.hold();
    }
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
    let session = AudioSession::of(scope);
    session.apply_settings(engine_state::settings::global_config());
    session.engine.tick();
    session.take_ended();
    session.take_changed(ctx.world, listener);
    for request in requests {
        session.take_request(request, listener);
    }
    let ended = session.follow(ctx.world, listener);
    crate::component::ended(ctx.world, &ended);
}
