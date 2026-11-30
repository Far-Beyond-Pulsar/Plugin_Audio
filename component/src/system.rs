//! The audio system: once a tick it starts what scripts and starting sources
//! asked for, and sets every playing voice's gains from where the view is.
//!
//! The session's state (and with it the audio thread) is made the first time
//! there is something to play, and dropped with the session, which silences
//! everything. The editor's own, unplayed world makes no sound.
//!
//! Cost per tick follows the sound sources and playing voices, not the world.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use pulsar_scene_model::attachments;
use pulsar_scenedb::{Component, Entity, World};
use pulsar_settings::project::Watch;
use pulsar_world_registry::{SessionKind, SystemContext, ViewPose};

use crate::component::*;
use crate::engine::{AudioEngine, PlayCommand};
use crate::settings::AudioConfig;
use crate::spatial::{StereoGain, positional_gain, zone_level};
use crate::voice::VoiceControl;

struct Playing {
    instance: Entity,
    control: Arc<VoiceControl>,
    sound: Sound,
}

/// One session's audio.
struct AudioSession {
    engine: AudioEngine,
    /// The project's mix, re-read when `settings` reports a change.
    config: AudioConfig,
    settings: Watch,
    voices: Vec<Playing>,
    /// Sources whose play-on-start has been taken.
    started: HashSet<Entity>,
}

/// A live source in the world, as this tick sees it.
struct Source {
    sound: Sound,
    play_on_start: bool,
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

fn collect<T: Component>(
    world: &World,
    sources: &mut HashMap<Entity, Source>,
    describe: impl Fn(&T, &World, Entity) -> Option<(Sound, bool)>,
) {
    for (instance, component) in world.query::<&T>() {
        if !attachments::is_enabled(world, instance) {
            continue;
        }
        if let Some((sound, play_on_start)) = describe(component, world, instance) {
            sources.insert(
                instance,
                Source {
                    sound,
                    play_on_start,
                },
            );
        }
    }
}

/// Every enabled source with a sound.
fn live_sources(world: &World) -> HashMap<Entity, Source> {
    let mut sources = HashMap::new();
    collect::<AudioSourceComponent>(world, &mut sources, |c, world, e| {
        (c.enabled && !c.sound_asset.is_empty()).then(|| (c.sound(world, e), c.play_on_start))
    });
    collect::<AmbientSoundComponent>(world, &mut sources, |c, world, e| {
        (c.enabled && !c.sound_asset.is_empty()).then(|| (c.sound(world, e), c.play_on_start))
    });
    collect::<SoundEffectComponent>(world, &mut sources, |c, world, e| {
        (c.enabled && !c.sound_asset.is_empty()).then(|| (c.sound(world, e), false))
    });
    sources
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
            voices: Vec::new(),
            started: HashSet::new(),
        }
    }

    fn start(&mut self, instance: Entity, sound: Sound, listener: Option<&ViewPose>) {
        if self.voices.len() >= self.config.max_voices {
            let quietest = self
                .voices
                .iter()
                .enumerate()
                .filter(|(_, v)| !v.sound.looping)
                .min_by(|a, b| {
                    a.1.control
                        .gain()
                        .peak()
                        .total_cmp(&b.1.control.gain().peak())
                })
                .map(|(i, _)| i);
            match quietest {
                Some(i) => self.voices.swap_remove(i).control.stop(),
                // Only loops are playing: the new sound is dropped.
                None => return,
            }
        }
        let control = VoiceControl::new(gain(&self.config, listener, &sound));
        self.engine.play(PlayCommand {
            asset: sound.asset.clone(),
            control: Arc::clone(&control),
            looping: sound.looping,
            pitch: sound.pitch,
            fade_seconds: sound.fade_in,
        });
        self.voices.push(Playing {
            instance,
            control,
            sound,
        });
    }

    /// Take the project's settings when they changed.
    fn apply_settings(&mut self, config: &engine_state::settings::ConfigManager) {
        if self.settings.take() {
            self.config = AudioConfig::from_config(config);
            self.engine.set_clip_budget(self.config.clip_cache_bytes);
        }
    }

    fn stop(&mut self, instance: Entity) {
        for voice in self.voices.iter().filter(|v| v.instance == instance) {
            voice.control.stop();
        }
    }
}

/// The game left a level for another one, with the level's objects gone: what
/// they were playing stops (one-shots included) and what they asked for is
/// dropped. Sounds of objects that persist (the game instance's) play on.
pub fn level_ended(world: &mut World, scope: &mut pulsar_world_registry::SessionScope) {
    let requests = take_requests(world);
    for request in requests {
        let (AudioRequest::Play { instance, .. } | AudioRequest::Stop { instance }) = &request;
        if world.is_alive(*instance) {
            crate::component::request(world, request);
        }
    }
    let Some(session) = scope.resource_mut::<AudioSession>() else {
        return;
    };
    for voice in session
        .voices
        .iter()
        .filter(|v| !world.is_alive(v.instance))
    {
        voice.control.stop();
    }
    session.started.retain(|instance| world.is_alive(*instance));
}

/// The `pulsar.audio.update` system.
pub fn update(ctx: &mut SystemContext<'_>) {
    let kind = ctx.runtime.kind();
    let requests = take_requests(ctx.world);
    if !kind.is_playing() {
        return;
    }
    profiling::profile_scope!("Audio::Update");
    let sources = live_sources(ctx.world);
    let scope = ctx.runtime.scope_mut();
    if scope.resource::<AudioSession>().is_none() && requests.is_empty() && sources.is_empty() {
        return;
    }
    let listener = scope.resource::<ViewPose>().copied();
    let listener = listener.as_ref();
    let session = scope.get_or_insert_with(|| AudioSession::new(kind));
    session.apply_settings(engine_state::settings::global_config());
    session.engine.tick();

    // Sources that start with the game.
    for (&instance, source) in &sources {
        if source.play_on_start && session.started.insert(instance) {
            session.start(instance, source.sound.clone(), listener);
        }
    }
    // A source that went away may start again if it comes back.
    session.started.retain(|i| sources.contains_key(i));

    for request in requests {
        match request {
            AudioRequest::Play { instance, sound } => {
                // A looping sound has one voice per source; one-shots overlap.
                if sound.looping {
                    session.stop(instance);
                }
                session.start(instance, sound, listener);
            }
            AudioRequest::Stop { instance } => session.stop(instance),
        }
    }

    for voice in &mut session.voices {
        match sources.get(&voice.instance) {
            // The voice follows its source as it moves or is edited.
            Some(source) => {
                voice.sound.place = source.sound.place;
                voice.sound.volume = source.sound.volume;
            }
            // A one-shot plays out where it was; a loop ends with its source.
            None if voice.sound.looping => voice.control.stop(),
            None => {}
        }
        voice
            .control
            .set_gain(gain(&session.config, listener, &voice.sound));
    }
    session.voices.retain(|v| !v.control.is_finished());
}
