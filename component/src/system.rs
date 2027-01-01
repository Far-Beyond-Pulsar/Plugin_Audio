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

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use audio_api::{Told, Voice as DrivenVoice, Voices};
use glam::DVec3;
use pulsar_class::replication::local_player;
use pulsar_component_lifecycle::ActorCx;
use pulsar_events::gamma::DynValue;
use pulsar_scene_model::{attachments, talk};
use pulsar_scenedb::{Entity, World};
use pulsar_settings::project::Watch;
use pulsar_world_registry::{
    SessionKind, SessionScope, SystemContext, ViewPose, queue_component_event,
};
use quasar_audio::mixer::INAUDIBLE;
use quasar_audio::{
    Air, LATEST, MOST_THROWN, MixerStats, Placed, Stage, Start, Thrown, Voice, VoiceControl,
};
use quasar_voice::Opens;

use crate::asset::Asset;
use crate::component::*;
use crate::cue::{self, Cue, roll};
use crate::engine::{AudioEngine, Listening, PlayCommand};
use crate::graph::{self, Parameters, Value};
use crate::live::{self, LiveSession, PlayingSound, Snapshot};
use crate::microphone::{Microphone, Wants};
use crate::mixing::Mixing;
use crate::moves::{Moved, Moves};
use crate::music::Time;
use crate::recorded::Recording;
use crate::settings::{AudioConfig, HeardOn};
use crate::space::{self, Space, Walls, Way};
use crate::spatial::{SPEED_OF_SOUND, distance, doppler, placed, zone_level};
use crate::talk::played::{Talkers, own_voice};
use crate::thunder::OnItsWay;
use crate::timeline;
use crate::{steps, strikes};

struct Playing {
    /// Unlike any other's of the session.
    id: u64,
    player: Player,
    /// The recordings it is made of.
    cue: Cue,
    sound: Sound,
    /// Its bus as voices know it.
    bus: u32,
    way: Way,
    walls: Walls,
    /// Where a point source was at the last tick, and what its movement and
    /// the listener's make of its pitch ([`doppler`]).
    was_at: Option<[f64; 3]>,
    shift: f32,
}

/// One session's audio.
struct AudioSession {
    engine: AudioEngine,
    listening: Listening,
    /// The project's mix, re-read when `settings` reports a change.
    config: AudioConfig,
    settings: Watch,
    /// What the player chose to listen with, over the project's setting.
    heard_on: Option<HeardOn>,
    mixing: Mixing,
    live: Arc<LiveSession>,
    playing: Vec<Playing>,
    /// What starts at the end of the tick, all of it together.
    starting: Vec<PlayCommand>,
    beats: Beats,
    last_id: u64,
    /// While the project's sounds go around walls or echo.
    space: Option<Space>,
    /// How loud the place the listener is in echoes ([`quasar_space::Place::fill`]).
    fill: f32,
    /// What a sound's score has to be for its walls to be heard.
    important: f32,
    last_tick: Instant,
    /// Sources whose play-on-start has been taken.
    started: HashSet<Entity>,
    /// Sources that began or were written since the last tick.
    changed: Vec<Entity>,
    /// Sources that ended since the last tick.
    ended: Vec<Entity>,
    /// The other players who talk, and the microphone of the one here, once
    /// they can.
    talkers: Talkers,
    microphone: Option<Microphone>,
    /// What the player here said to hear it themselves.
    tried: Vec<talk::Heard>,
    /// The last step of each Footstep component.
    trod: HashMap<Entity, Recording>,
    /// What scripts told all sounds.
    parameters: Parameters,
    /// What plays for the sequences' audio tracks.
    clips: timeline::Voices,
    /// What they told the sounds of a component, also those it has yet to
    /// play.
    told: HashMap<Entity, Parameters>,
    /// What another plugin's voices are told this tick.
    driven: Vec<Told>,
    /// What the Audio Source of each looping voice's object makes of its
    /// volume and pitch.
    sources: HashMap<DrivenVoice, (f32, f32)>,
    /// [`graph::changes`] when the sound graphs were read.
    graphs: u64,
    /// What [`roll`] rolls.
    dice: u64,
    /// [`crate::pace`] of the world at the last tick.
    time_pitch: f32,
    /// Where the listener was at the last tick.
    listened_at: Option<[f64; 3]>,
}

/// When the next beat, bar and end of a section are in the music that began
/// last, on its clock.
#[derive(Default)]
struct Beats([Option<(Arc<VoiceControl>, f64)>; Time::ALL.len()]);

impl Beats {
    fn of(playing: &[Playing]) -> Self {
        let mut last = playing.iter().rev();
        let music = last.find(|playing| playing.cue.beat(Time::Beat).is_some());
        music.map_or_else(Self::default, |music| {
            Self(Time::ALL.map(|on| music.cue.beat(on)))
        })
    }

    fn next(&self, on: Time) -> Option<(Arc<VoiceControl>, f64)> {
        self.0[on as usize].clone()
    }
}

impl Playing {
    /// Go on for a tick ([`Cue::tick`]). What starts is added to `starting`.
    fn go_on(&mut self, ears: &Ears<'_>, with: &mut With<'_>) -> bool {
        let (sound, all) = (&self.sound, with.parameters);
        let far = match (ears.listener, sound.place) {
            (Some(listener), Place::Point { position, .. } | Place::Zone { position, .. }) => {
                finite(distance(listener, position), 0.0)
            }
            _ => 0.0,
        };
        let parameter = |name: &str| match name {
            graph::DISTANCE => Some(Value::Number(far)),
            _ => cue::parameter(name, &sound.parameters, all),
        };
        self.cue.tick(&mut cue::Playing {
            engine: with.engine,
            dice: with.dice,
            starting: with.starting,
            seconds: ears.seconds,
            parameter: &parameter,
            pitch: finite(sound.pitch, 1.0) * ears.time_pitch,
            doppler: self.shift,
            priority: finite(sound.priority, 0.0),
            bus: self.bus,
            channel: sound.channel,
            mono: matches!(sound.place, Place::Point { .. }),
            beat: &|on| with.beats.next(on),
        })
    }
}

/// What a tick has for every sound.
struct With<'a> {
    engine: &'a AudioEngine,
    parameters: &'a Parameters,
    starting: &'a mut Vec<PlayCommand>,
    dice: &'a mut u64,
    beats: &'a Beats,
}

/// How loud a place echoes against its sounds, at the setting of 1: what is
/// recorded has some of its own.
const ECHO: f32 = 0.7;
/// Seconds in which one place's echo turns into the next one's.
const NEXT_PLACE: f32 = 0.3;

/// Seconds in which a voice that is cut off fades.
const NO_CLICK: f32 = 0.05;
/// How much of the echo stays when all of it could be the nearest walls'.
const REST_OF_ECHO: f32 = 0.5;
/// How much louder another sound has to be to have its walls heard instead.
const MORE_IMPORTANT: f32 = 1.25;
/// Seconds over which the Doppler shift follows the movement, so uneven ticks
/// do not make the pitch tremble.
const DOPPLER_EASE: f32 = 0.1;

/// Where sounds are heard from in a tick.
struct Ears<'a> {
    config: &'a AudioConfig,
    listener: Option<&'a ViewPose>,
    space: Option<&'a mut Space>,
    fill: f32,
    important: f32,
    /// Since the last tick.
    seconds: f32,
    /// What game time's factor multiplies every pitch by.
    time_pitch: f32,
}

impl Ears<'_> {
    /// Set how `playing` is heard, before its bus: all its recordings from the
    /// same place.
    fn hear(&mut self, playing: &mut Playing) {
        let volume = playing.sound.volume;
        let loudest = {
            let parts = playing.cue.parts();
            parts.iter().fold(0.0f32, |most, part| most.max(part.gain))
        };
        let mut thrown = [Thrown::NOTHING; MOST_THROWN];
        let (gain, air) = match playing.sound.place {
            Place::Screen => (Placed::centred(volume), Air::CLEAR),
            Place::Zone {
                position,
                radius,
                fade,
            } => {
                let distance = self.listener.map_or(0.0, |l| distance(l, position));
                let level = volume * zone_level(distance, radius, fade);
                (Placed::centred(level), Air::CLEAR)
            }
            Place::Point {
                position,
                min_distance,
                max_distance,
                ignores_walls,
            } => {
                let gain = |position, volume| {
                    let (min, max) = (min_distance, max_distance);
                    placed(self.listener, position, volume, min, max, self.config)
                };
                match (&mut self.space, self.listener) {
                    (Some(space), Some(listener))
                        if space.distance(listener.position, position)
                            < f64::from(max_distance) =>
                    {
                        let way = &mut playing.way;
                        let heard = if self.config.walls && !ignores_walls {
                            space.heard(playing.id, position, way)
                        } else {
                            quasar_space::Heard::clear(position)
                        };
                        let heard = way.follow(heard, listener.position, self.seconds);
                        let from = heard.from;
                        // The echo is as loud all through a place, up to
                        // where the sound itself ends.
                        let far = distance(listener, from) / max_distance.max(0.01);
                        let echo = (self.fill * min_distance).min(1.0) * (1.0 - far * far).max(0.0);
                        let room = volume * heard.echo * echo * ECHO * self.config.reverb;
                        let (level, mut air) = space::air(heard.loss, room);
                        let placed = gain(from, volume * level);
                        if self.config.reflections > 0 && !ignores_walls {
                            let score = placed.level * loudest * playing.sound.priority;
                            let is_important = score > self.important;
                            let found = space.bounces(playing.id, position, is_important);
                            let near = distance(listener, position);
                            let way = distance(listener, from);
                            let walls = playing.walls.follow(found).iter();
                            for (thrown, wall) in thrown.iter_mut().zip(walls) {
                                let Some(wall) = wall else { continue };
                                let long = distance(listener, wall.from).max(0.01);
                                let (left, dull) = space::air(wall.loss, 0.0);
                                // Also next to the sound, where it gets no
                                // louder, a wall is as much further as it is.
                                let loud = volume * left * self.config.reverb;
                                let most = gain(position, loud).level * (near / long).min(1.0);
                                let mut placed = gain(wall.from, loud);
                                placed.level = placed.level.min(most);
                                *thrown = Thrown {
                                    placed,
                                    late: ((long - way) / SPEED_OF_SOUND).clamp(0.0, LATEST),
                                    air: dull,
                                };
                            }
                            // They are part of the echo: it is as loud as
                            // before.
                            let walls = thrown.iter().map(|wall| wall.placed.level.powi(2));
                            let rest = air.room.powi(2) - walls.sum::<f32>();
                            air.room = rest.max(0.0).sqrt().max(air.room * REST_OF_ECHO);
                        }
                        (placed, air)
                    }
                    _ => (gain(position, volume), Air::CLEAR),
                }
            }
        };
        for part in playing.cue.parts() {
            let with = |placed: Placed| {
                sane(Placed {
                    level: placed.level * part.gain,
                    ..placed
                })
            };
            part.control.place(with(gain));
            part.control.set_air(sane_air(Air {
                room: air.room * part.gain,
                ..air
            }));
            for (at, thrown) in thrown.iter().enumerate() {
                let thrown = Thrown {
                    placed: with(thrown.placed),
                    late: finite(thrown.late, 0.0),
                    air: sane_air(thrown.air),
                };
                part.control.set_thrown(at, thrown);
            }
        }
    }
}

// Positions, volumes and pitches come from scripts and physics. The mixer
// ramps towards what it is told, so one number that is none could stay in it:
// nothing of the kind is passed on.

fn finite(value: f32, otherwise: f32) -> f32 {
    if value.is_finite() { value } else { otherwise }
}

/// `placed`, silent or centred where it is not of numbers.
pub(crate) fn sane(placed: Placed) -> Placed {
    Placed {
        level: finite(placed.level, 0.0),
        to: placed.to.map(|side| finite(side, 0.0)),
    }
}

fn sane_air(air: Air) -> Air {
    Air {
        middle: finite(air.middle, 1.0),
        high: finite(air.high, 1.0),
        room: finite(air.room, 0.0),
    }
}

/// The sound `file` as a voice of `instance` plays it: on the bus and with the
/// distances of its object's Audio Source, and what that one makes of volume
/// and pitch.
fn voiced(world: &World, instance: Entity, file: &str) -> (Sound, (f32, f32)) {
    let object = attachments::object_of(world, instance);
    let sources = attachments::enabled_components_of::<AudioSourceComponent>(world, object);
    let fallback;
    let source = match sources.first() {
        Some((_, source)) => *source,
        None => {
            fallback = AudioSourceComponent::default();
            &fallback
        }
    };
    let mut sound = source.sound(world, instance);
    sound.asset = file.into();
    (sound.channel, sound.looping) = (0, false);
    (sound, (source.volume, source.pitch))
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
        } else if let Some(c) = world.get::<MusicComponent>(instance) {
            (c.enabled, c.sound(world, instance), c.play_on_start)
        } else {
            let c = world.get::<SoundEffectComponent>(instance)?;
            (c.enabled, c.sound(world, instance), false)
        };
    (enabled && !sound.asset.is_empty()).then_some((sound, play_on_start))
}

impl AudioSession {
    fn new(listening: Listening) -> Self {
        Self::with(AudioEngine::start(listening), listening)
    }

    fn with(engine: AudioEngine, listening: Listening) -> Self {
        Self {
            live: LiveSession::new(engine.mixer().clone(), Arc::clone(engine.output())),
            engine,
            listening,
            mixing: Mixing::new(),
            config: AudioConfig::default(),
            settings: Watch::new(
                engine_state::settings::global_config(),
                crate::settings::OWNER,
            ),
            heard_on: None,
            playing: Vec::new(),
            starting: Vec::new(),
            beats: Beats::default(),
            last_id: 0,
            space: None,
            fill: 0.0,
            important: 0.0,
            last_tick: Instant::now(),
            started: HashSet::new(),
            changed: Vec::new(),
            ended: Vec::new(),
            talkers: Talkers::default(),
            microphone: None,
            tried: Vec::new(),
            trod: HashMap::new(),
            parameters: Parameters::new(),
            clips: timeline::Voices::default(),
            told: HashMap::new(),
            driven: Vec::new(),
            sources: HashMap::new(),
            graphs: graph::changes(),
            dice: 0,
            time_pitch: 1.0,
            listened_at: None,
        }
    }

    /// The session of a world a movie captures: mixing offline, whatever it
    /// was made as before the capture was known.
    fn captured(scope: &mut SessionScope) -> &mut Self {
        let offline = || Self::with(AudioEngine::offline(), Listening::Caller);
        let session: &mut Self = scope.get_or_insert_with(offline);
        if session.listening != Listening::Caller {
            let changed = std::mem::take(&mut session.changed);
            *session = offline();
            session.changed = changed;
        }
        session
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
        moved: Moved,
        thunder: Vec<Sound>,
        listener: Option<&ViewPose>,
        capture: Option<crate::capture::Step>,
    ) {
        self.time_pitch = crate::pace::pitch_of(crate::pace::time_scale(world));
        self.apply_settings(engine_state::settings::global_config());
        if let Some(wanted) = take_wanted(world) {
            self.heard_on = wanted.heard_on;
            self.parameters.clone_from(&wanted.parameters);
            self.mixing.want(wanted);
        }
        let heard_on = self.heard_on.unwrap_or(self.config.heard_on);
        self.engine.set_heard_on(heard_on);
        self.engine.tick();
        // What plays is mixed up to the movie's time before anything new
        // starts, at that time.
        if let Some(step) = capture {
            crate::capture::mix(world, &self.engine, step);
        }
        let seconds = capture.map_or_else(
            || self.last_tick.elapsed().as_secs_f32(),
            |step| step.seconds(),
        );
        self.last_tick = Instant::now();
        self.enter_place(seconds, listener);
        self.beats = Beats::of(&self.playing);
        self.take_ended();
        self.take_changed(world, listener);
        for request in requests {
            self.take_request(request, listener);
        }
        self.take_driven(world, listener);
        self.take_moves(world, moved, listener);
        for mut sound in thunder {
            sound.volume *= self.config.thunder;
            if sound.volume > 0.0 {
                self.start(Player::Nobody, sound, listener);
            }
        }
        self.take_voices(world, listener, seconds);
        self.send_voice(world, capture.is_some());
        let ended = self.follow(world, listener, seconds);
        self.tell_beats(world);
        let starting = std::mem::take(&mut self.starting);
        if !starting.is_empty() {
            self.engine.play_together(starting);
        }
        self.tell_space(world, listener);
        if self.listening != Listening::Nobody {
            let (voices, engine) = (&mut self.clips, &self.engine);
            let (config, mixing) = (&self.config, &mut self.mixing);
            let now = capture.map_or_else(Instant::now, |step| step.now);
            timeline::play(world, voices, engine, listener, config, mixing, now);
        }
        crate::component::ended(world, &ended);
        if self.live.is_watched() {
            self.live.tell(self.snapshot(world, listener));
        }
    }

    /// Raise the events of the music's beats.
    fn tell_beats(&mut self, world: &mut World) {
        for playing in &mut self.playing {
            let beats = playing.cue.take_beats();
            let Player::Component(instance) = playing.player else {
                continue;
            };
            if beats.is_empty() || world.get::<MusicComponent>(instance).is_none() {
                continue;
            }
            for beat in beats {
                let (at, bar) = (i64::from(beat.beat), i64::from(beat.bar));
                let (at, bar) = (DynValue::I64(at), DynValue::I64(bar));
                let section = DynValue::Str(beat.section.to_string());
                if beat.is_new {
                    let fields = vec![section.clone()];
                    queue_component_event(world, instance, SECTION_BEGAN, fields);
                }
                if beat.beat == 1 {
                    queue_component_event(world, instance, BAR, vec![bar.clone(), section]);
                }
                queue_component_event(world, instance, BEAT, vec![at, bar]);
            }
        }
    }

    /// What plays, for whoever watches.
    fn snapshot(&self, world: &World, listener: Option<&ViewPose>) -> Snapshot {
        let mixing = &self.mixing;
        let sounds = self.playing.iter().map(|playing| {
            let sound = &playing.sound;
            let parts = playing.cue.parts();
            let gains = parts.iter().map(|part| part.control.placed().level);
            let seen = live::Seen {
                sound,
                gain: gains.fold(0.0, f32::max),
                listener,
                is_mixed: parts.iter().any(|part| part.control.is_mixed()),
                is_loading: playing.cue.is_loading(&self.engine),
                channels: self.engine.channels(&sound.asset),
            };
            let (level, state) = live::state(&seen, mixing);
            let made_of = parts.iter().filter(|_| playing.cue.is_made());
            PlayingSound {
                asset: sound.asset.to_string(),
                made_of: made_of.map(|part| part.asset.to_string()).collect(),
                channel: sound.channel,
                object: match playing.player {
                    Player::Component(instance) => name_of(world, instance),
                    Player::Voice(voice) => name_of(world, voice.on),
                    Player::Talker(player) => {
                        let character = self.talkers.character(player);
                        character.and_then(|character| name_of(world, character))
                    }
                    Player::Handle(_) | Player::Nobody => None,
                },
                bus: sound.bus.clone(),
                looping: sound.looping,
                seconds: parts.first().map_or(0.0, |part| part.control.seconds()),
                level,
                behind: playing.way.behind(),
                state,
            }
        });
        let buses = mixing.file.buses.iter().enumerate();
        let mixes = mixing.file.mixes.iter();
        Snapshot {
            most_heard: self.config.max_voices,
            sounds: sounds.collect(),
            buses: buses
                .map(|(at, bus)| (bus.name.clone(), Arc::clone(mixing.bus(at))))
                .collect(),
            mixes: mixes
                .filter_map(|mix| Some((mix.name.clone(), Arc::clone(mixing.mix(&mix.name)?))))
                .collect(),
        }
    }

    /// Take what was found of the space around the listener.
    fn enter_place(&mut self, seconds: f32, listener: Option<&ViewPose>) {
        let is_wanted = self.config.walls || self.config.reverb > 0.0;
        if !is_wanted || self.listening == Listening::Nobody {
            self.space = None;
            self.fill = 0.0;
            return;
        }
        let space = self.space.get_or_insert_with(Space::start);
        space.take(listener.map(|listener| listener.position));
        let place = space.place();
        self.fill += (place.fill() - self.fill) * (1.0 - (-seconds / NEXT_PLACE).exp());
        self.fill = finite(self.fill, 0.0);
        self.engine.mixer().set_room(place.decay());
    }

    /// Say where the listener and the sounds are now.
    fn tell_space(&mut self, world: &World, listener: Option<&ViewPose>) {
        let (Some(space), Some(listener)) = (&mut self.space, listener) else {
            return;
        };
        let walls = self.config.walls;
        let is_near =
            |position, reach: f32| space.distance(listener.position, position) < f64::from(reach);
        let sounds = self
            .playing
            .iter()
            .filter_map(|playing| match playing.sound.place {
                Place::Point {
                    position,
                    max_distance,
                    ignores_walls: false,
                    ..
                } if walls && is_near(position, max_distance) => Some((playing.id, position)),
                _ => None,
            });
        let sounds = sounds.collect();
        // The loudest, and those that are already heard so a little longer.
        let most = self.config.reflections;
        let mut important: Vec<_> = self
            .playing
            .iter()
            .filter(|_| most > 0)
            .filter_map(|playing| {
                let Place::Point {
                    position,
                    max_distance,
                    ignores_walls: false,
                    ..
                } = playing.sound.place
                else {
                    return None;
                };
                let parts = playing.cue.parts();
                let parts = parts.iter().filter(|part| !part.control.is_finished());
                let score = parts.map(|part| part.control.score()).fold(0.0, f32::max);
                let is_heard = score > INAUDIBLE;
                let more = if playing.walls.are_any() {
                    MORE_IMPORTANT
                } else {
                    1.0
                };
                (is_heard && is_near(position, max_distance))
                    .then_some((score * more, (playing.id, position)))
            })
            .collect();
        self.important = INAUDIBLE;
        if important.len() > most {
            let by_score = |a: &(f32, _), b: &(f32, _)| b.0.total_cmp(&a.0);
            important.select_nth_unstable_by(most, by_score);
            self.important = important[most].0;
            important.truncate(most);
        }
        let important = important.into_iter().map(|(_, sound)| sound).collect();
        space.tell(world, listener.position, sounds, important);
    }

    fn start(&mut self, player: Player, mut sound: Sound, listener: Option<&ViewPose>) {
        if let Player::Component(instance) = player
            && let Some(told) = self.told.get(&instance)
        {
            sound.parameters.clone_from(told);
        }
        let cue = Cue::new(
            sound.asset.clone(),
            sound.looping,
            finite(sound.fade_in, 0.0),
            sound.on,
        );
        self.begin(player, sound, cue, listener);
    }

    fn begin(&mut self, player: Player, sound: Sound, cue: Cue, listener: Option<&ViewPose>) {
        self.last_id += 1;
        let playing = Playing {
            id: self.last_id,
            player,
            cue,
            bus: self.mixing.id(&sound.bus),
            sound,
            way: Way::default(),
            walls: Walls::default(),
            was_at: None,
            shift: 1.0,
        };
        self.playing.push(playing);
        // As it is heard from its first sample on.
        let last = self.playing.len() - 1;
        self.go_on(last..last + 1, listener, 0.0);
    }

    /// Go on with those of `playing` that `which` has.
    fn go_on(&mut self, which: std::ops::Range<usize>, listener: Option<&ViewPose>, seconds: f32) {
        let mut ears = Ears {
            time_pitch: self.time_pitch,
            config: &self.config,
            listener,
            space: self.space.as_mut(),
            fill: self.fill,
            important: self.important,
            seconds,
        };
        let mut with = With {
            engine: &self.engine,
            parameters: &self.parameters,
            starting: &mut self.starting,
            dice: &mut self.dice,
            beats: &self.beats,
        };
        for playing in &mut self.playing[which] {
            if playing.go_on(&ears, &mut with) {
                ears.hear(playing);
            }
        }
    }

    /// Start what the player hears of the hits and the steps since the last
    /// tick.
    fn take_moves(&mut self, world: &World, moved: Moved, listener: Option<&ViewPose>) {
        let mut dice = || roll(&mut self.dice);
        let mut sounds = strikes::played::sounds(world, moved.struck, listener, &mut dice);
        let steps = steps::played::sounds(world, &moved.steps, &mut self.trod, &mut dice);
        sounds.extend(steps);
        for sound in sounds {
            self.start(Player::Nobody, sound, listener);
        }
    }

    /// Play what the other players said since the last tick, each from where
    /// they are now.
    fn take_voices(&mut self, world: &mut World, listener: Option<&ViewPose>, seconds: f32) {
        let mut heard = talk::take_heard(world);
        heard.extend(self.tried.drain(..));
        if self.listening == Listening::Nobody {
            return;
        }
        let silenced = wanted(world).map(|wanted| wanted.silenced.clone());
        let silenced = silenced.unwrap_or_default();
        for (player, hearing) in self.talkers.take(heard, &silenced) {
            let sound = self.talkers.sound(world, player, listener);
            let control = VoiceControl::new(Placed::default(), 1.0, sound.priority);
            let cue = Cue::live(sound.asset.clone(), Arc::clone(&control));
            // It is placed before it plays.
            self.begin(Player::Talker(player), sound, cue, listener);
            let start = Start {
                mono: true,
                ..Start::default()
            };
            let live = quasar_audio::Sound::live(hearing);
            self.engine.mixer().play(Voice::new(control, live, start));
        }
        for playing in &mut self.playing {
            let Player::Talker(player) = playing.player else {
                continue;
            };
            if self.talkers.go_on(player, seconds, &silenced) {
                let sound = self.talkers.sound(world, player, listener);
                playing.bus = self.mixing.id(&sound.bus);
                playing.sound = sound;
            } else {
                playing.cue.stop(NO_CLICK);
            }
        }
    }

    /// Send what the player here says, and tell who talks.
    fn send_voice(&mut self, world: &mut World, is_movie: bool) {
        let none = Wanted::default();
        let wanted = wanted(world).unwrap_or(&none);
        let tries = wanted.tries_microphone && !wanted.is_mute;
        let voice = own_voice(world).filter(|_| talk::is_connected(world) && !wanted.is_mute);
        let opens = match voice.map(|voice| voice.talks) {
            _ if tries => Some(Opens::Always),
            Some(Talks::WhenSpeaking) => Some(Opens::WithSpeech),
            Some(Talks::PushToTalk) if wanted.talks => Some(Opens::Always),
            Some(Talks::PushToTalk) => Some(Opens::Never),
            None => None,
        };
        let wants = opens.map(|opens| Wants {
            opens,
            hears_game: self.engine.stage() != Stage::Headphones,
            is_cleaned: self.config.clean_voices,
        });
        // Nobody talks into a movie.
        let opens = self.listening != Listening::Nobody && !is_movie;
        if self.microphone.is_none() && wants.is_some() && opens {
            self.microphone = Some(Microphone::new(self.engine.mixer().clone()));
        }
        let mut talking: BTreeMap<_, _> = self.talkers.talking().collect();
        if let Some(microphone) = &mut self.microphone {
            microphone.choose(&wanted.microphone);
            microphone.want(wants);
            if self.listening == Listening::Device {
                microphone.listen();
            }
            let me = local_player(world);
            for packet in microphone.take() {
                if tries {
                    self.tried.push(talk::Heard {
                        player: me,
                        character: None,
                        by_channel: true,
                        packet,
                    });
                } else {
                    talk::say(world, packet);
                }
            }
            let level = microphone.talking();
            talking.extend(level.map(|level| (me, level)));
            set_open_microphone(world, microphone.open());
        }
        set_talking(world, talking);
    }

    fn stop(&mut self, player: Player, fade: f32) {
        for playing in self.playing.iter_mut().filter(|p| p.player == player) {
            playing.cue.stop(finite(fade, 0.0));
        }
    }

    /// Take the project's settings and its mixer when they changed.
    fn apply_settings(&mut self, config: &engine_state::settings::ConfigManager) {
        if self.settings.take() {
            self.config = AudioConfig::from_config(config);
            self.engine.set_clip_budget(self.config.clip_cache_bytes);
            self.engine.set_most_heard(self.config.max_voices);
            self.engine
                .set_output(self.config.speaker_layout, &self.config.channel_order);
        }
        if let Some(desk) = self.mixing.follow(&self.config.mixer) {
            self.engine.set_desk(desk);
        }
        let graphs = graph::changes();
        if std::mem::replace(&mut self.graphs, graphs) != graphs {
            self.engine.forget_made();
        }
    }

    /// A source that went away: its loop ends with it, a one-shot plays out
    /// where it was. It may start again if it comes back.
    fn take_ended(&mut self) {
        if self.ended.is_empty() {
            return;
        }
        let ended: HashSet<Entity> = self.ended.drain(..).collect();
        for playing in &mut self.playing {
            if let Player::Component(instance) = playing.player
                && playing.sound.looping
                && ended.contains(&instance)
            {
                playing.cue.stop(0.0);
            }
        }
        self.told.retain(|instance, _| !ended.contains(instance));
        self.trod.retain(|instance, _| !ended.contains(instance));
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
                playing.bus = self.mixing.id(&sound.bus);
                // What it plays, how it started and what it was told stay.
                playing.sound = Sound {
                    asset: playing.sound.asset.clone(),
                    looping: playing.sound.looping,
                    fade_in: playing.sound.fade_in,
                    on: playing.sound.on,
                    parameters: std::mem::take(&mut playing.sound.parameters),
                    ..sound
                };
            }
        }
        for instance in changed {
            let Some((sound, play_on_start)) = source(world, instance) else {
                continue;
            };
            // One that was stopped counts as started too: to play it writes
            // that it is not stopped any more, and it would start twice.
            let is_first = play_on_start && self.started.insert(instance);
            if is_first && !crate::component::is_stopped(world, instance) {
                self.start(Player::Component(instance), sound, listener);
            } else {
                self.engine.preload(&sound.asset);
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
            // A number that is none changes nothing.
            AudioRequest::SetVolume { volume, .. } if !volume.is_finite() => {}
            AudioRequest::SetPitch { pitch, .. } if !pitch.is_finite() => {}
            AudioRequest::SetVolume { handle, volume } => {
                for playing in self.of_handle(handle) {
                    playing.sound.volume = volume;
                }
            }
            AudioRequest::SetBus { handle, bus } => {
                let id = self.mixing.id(&bus);
                for playing in self.of_handle(handle) {
                    playing.bus = id;
                    playing.sound.bus.clone_from(&bus);
                }
            }
            AudioRequest::SetPitch { handle, pitch } => {
                for playing in self.of_handle(handle) {
                    playing.sound.pitch = pitch;
                }
            }
            AudioRequest::SetParameter {
                player,
                name,
                value,
            } => {
                if let Player::Component(instance) = player {
                    let told = self.told.entry(instance).or_default();
                    told.insert(name.clone(), value.clone());
                }
                for playing in self.playing.iter_mut().filter(|p| p.player == player) {
                    let parameters = &mut playing.sound.parameters;
                    parameters.insert(name.clone(), value.clone());
                }
            }
        }
    }

    /// Play what another plugin's voices are told ([`audio_api::Voices`]).
    fn take_driven(&mut self, world: &World, listener: Option<&ViewPose>) {
        if self.driven.is_empty() {
            return;
        }
        let mut driven = std::mem::take(&mut self.driven);
        // The loops by voice, so that what plays is gone over once. Of two
        // words to a voice the later holds.
        let mut loops = HashMap::new();
        for told in driven.drain(..) {
            match told {
                Told::Loop {
                    voice,
                    sound,
                    volume,
                    pitch,
                } => {
                    loops.insert(voice, (sound, finite(volume, 0.0), finite(pitch, 1.0)));
                }
                Told::Stop { voice } => {
                    loops.remove(&voice);
                    self.sources.remove(&voice);
                    self.stop(Player::Voice(voice), NO_CLICK);
                }
                Told::Once {
                    voice,
                    sound,
                    volume,
                    pitch,
                } => {
                    let (mut sound, (loud, high)) = voiced(world, voice.on, &sound);
                    sound.volume = finite(volume, 0.0) * loud;
                    sound.pitch = finite(pitch, 1.0) * high;
                    self.start(Player::Voice(voice), sound, listener);
                }
            }
        }
        self.driven = driven;
        for playing in &mut self.playing {
            let Player::Voice(voice) = playing.player else {
                continue;
            };
            if !playing.sound.looping || playing.cue.is_stopping() {
                continue;
            }
            let Some((sound, volume, pitch)) = loops.get(&voice) else {
                continue;
            };
            if matches!(&playing.sound.asset, Asset::File(file) if **file == **sound) {
                let (loud, high) = self.sources.get(&voice).copied().unwrap_or((1.0, 1.0));
                (playing.sound.volume, playing.sound.pitch) = (volume * loud, pitch * high);
                loops.remove(&voice);
            } else {
                // Another file: the new one takes over.
                playing.cue.stop(NO_CLICK);
            }
        }
        for (voice, (sound, volume, pitch)) in loops {
            let (mut sound, (loud, high)) = voiced(world, voice.on, &sound);
            (sound.looping, sound.fade_in) = (true, NO_CLICK);
            (sound.volume, sound.pitch) = (volume * loud, pitch * high);
            self.sources.insert(voice, (loud, high));
            self.start(Player::Voice(voice), sound, listener);
        }
    }

    fn of_handle(&mut self, handle: i64) -> impl Iterator<Item = &mut Playing> {
        self.playing
            .iter_mut()
            .filter(move |playing| playing.player == Player::Handle(handle))
    }

    /// What moving does to each point source's pitch, from where it and the
    /// listener were at the last tick. A source that shares its reading with
    /// others keeps the pitch they have together ([`cue`]).
    fn shift(&mut self, listener: Option<&ViewPose>, seconds: f32) {
        let ears = listener.map(|listener| listener.position);
        let before = std::mem::replace(&mut self.listened_at, ears);
        let ease = (seconds / DOPPLER_EASE).min(1.0);
        for playing in &mut self.playing {
            let Place::Point { position, .. } = playing.sound.place else {
                continue;
            };
            let was = playing.was_at.replace(position);
            let to = match (before, ears, was) {
                (Some(before), Some(now), Some(was)) => {
                    doppler([before, now], [was, position], seconds, self.config.doppler)
                }
                _ => 1.0,
            };
            playing.shift += (to - playing.shift) * ease;
        }
    }

    /// Every playing sound from where its object and the view are now.
    /// Returns the handles whose sounds have ended.
    fn follow(&mut self, world: &World, listener: Option<&ViewPose>, seconds: f32) -> Vec<i64> {
        for playing in &mut self.playing {
            let instance = match playing.player {
                Player::Component(instance) => instance,
                // What drives it says when it ends; one whose component is
                // gone ends here.
                Player::Voice(voice) => {
                    if playing.sound.looping && !world.is_alive(voice.on) {
                        playing.cue.stop(0.0);
                    }
                    voice.on
                }
                _ => continue,
            };
            if let Place::Point { position, .. } | Place::Zone { position, .. } =
                &mut playing.sound.place
                && world.is_alive(instance)
            {
                *position = position_of(world, instance);
            }
        }
        self.shift(listener, seconds);
        self.go_on(0..self.playing.len(), listener, seconds);
        let over = self.playing.extract_if(.., |playing| playing.cue.is_over());
        over.filter_map(|playing| match playing.player {
            Player::Handle(handle) => Some(handle),
            Player::Component(_) | Player::Voice(_) | Player::Talker(_) | Player::Nobody => None,
        })
        .collect()
    }
}

// ── The components' lifecycle ───────────────────────────────────────────────

/// Have the output open for what is to be heard at once.
pub(crate) fn opened(cx: &mut ActorCx<'_>) {
    if cx.kind().is_playing() {
        AudioSession::of(cx.session());
    }
}

/// `instance` began or was written, in a session that is played.
pub(crate) fn changed(cx: &mut ActorCx<'_>, instance: Entity) {
    if cx.kind().is_playing() {
        AudioSession::of(cx.session()).changed.push(instance);
    }
}

pub(crate) fn ended(cx: &mut ActorCx<'_>, instance: Entity) {
    if let Some(session) = cx.session().resource_mut::<AudioSession>() {
        session.ended.push(instance);
    }
}

// ── The session's hooks ─────────────────────────────────────────────────────

/// The game left a level for another one, with the level's objects gone: what
/// they were playing stops (one-shots included), and so does what scripts
/// started by a function. What was asked for is dropped with them, and the
/// saved mixes it switched on are off: no level begins behind a pause menu,
/// or with a microphone that is still held open.
/// Sounds of objects that persist (the game instance's) play on.
pub fn level_ended(world: &mut World, scope: &mut SessionScope) {
    timeline::level_ended(world);
    let is_held = |wanted: &Wanted| wanted.talks || wanted.tries_microphone;
    if wanted(world).is_some_and(|wanted| !wanted.mixes.is_empty() || is_held(wanted)) {
        want(world, |wanted| {
            wanted.mixes.clear();
            (wanted.talks, wanted.tries_microphone) = (false, false);
        });
    }
    let gone = |world: &World, player: Player| match player {
        Player::Component(instance) => !world.is_alive(instance),
        Player::Voice(voice) => !world.is_alive(voice.on),
        Player::Handle(_) | Player::Talker(_) | Player::Nobody => true,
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
    session.talkers.forget();
    for playing in &mut session.playing {
        if gone(world, playing.player) {
            playing.cue.stop(0.0);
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

/// What the session of `scope` mixes for.
pub fn stage(scope: &SessionScope) -> Option<Stage> {
    let session = scope.resource::<AudioSession>()?;
    Some(session.engine.stage())
}

/// The `pulsar.audio.update` system.
pub fn update(ctx: &mut SystemContext<'_>) {
    if !ctx.runtime.kind().is_playing() {
        return;
    }
    let requests = take_requests(ctx.world);
    let has_clips = timeline::host(ctx.world);
    let capture = crate::capture::step(ctx.world);
    let scope = ctx.runtime.scope_mut();
    let listener = capture
        .and_then(|step| step.listener)
        .or_else(|| scope.resource::<ViewPose>().copied());
    let listener = listener.as_ref();
    let is_near = |at: DVec3, within: f32| {
        listener.is_none_or(|listener| distance(listener, at.to_array()) <= within)
    };
    let moves = scope.resource_mut::<Moves>();
    let moved = moves.map(|moves| moves.take(ctx.world, &requests, ctx.delta_seconds, is_near));
    let moved = moved.unwrap_or_default();
    let (mut thunder, mut later) = (Vec::new(), Vec::new());
    let is_heard = scope.kind() != SessionKind::Headless || capture.is_some();
    if let (Some(ear), true) = (listener, is_heard) {
        let seconds = f64::from(ctx.delta_seconds);
        let on_its_way = scope.get_or_insert_with(OnItsWay::default);
        (thunder, later) = on_its_way.go_on(ctx.world, ear, seconds);
    }
    let mut driven = Vec::new();
    let voices = ctx.world.query::<&Voices>().next();
    let voices = voices.map(|(at, voices)| (at, voices.is_told() || !voices.is_answered()));
    if let Some((at, true)) = voices
        && let Some(mut voices) = ctx.world.get_mut::<Voices>(at)
    {
        voices.answer(&mut driven);
    }
    let is_quiet = requests.is_empty()
        && moved.is_empty()
        && thunder.is_empty()
        && driven.is_empty()
        && !has_clips;
    if scope.resource::<AudioSession>().is_none() && is_quiet && capture.is_none() {
        return;
    }
    profiling::profile_scope!("Audio::Update");
    let session = match capture {
        Some(_) => AudioSession::captured(scope),
        None => AudioSession::of(scope),
    };
    if session.config.thunder > 0.0 {
        for thunder in &later {
            session.engine.preload(thunder);
        }
    }
    session.driven = driven;
    session.tick(ctx.world, requests, moved, thunder, listener, capture);
}

#[cfg(test)]
mod tests {
    use pulsar_solids::{Mover, Panel};
    use pulsar_world_registry::ComponentEventOutbox;
    use quasar_audio::BLOCK;

    use super::*;
    use crate::asset::Asset;
    use crate::engine::tests::{file, tone, until};
    use crate::ground::tests::{Leads, WallSource, Walls};
    use crate::live::State;
    use crate::mixer::MixerFile;
    use crate::recorded::Bank;

    #[test]
    fn nothing_that_is_not_a_number_reaches_the_mixer() {
        let placed = sane(Placed {
            level: f32::INFINITY,
            to: [f32::NAN, 1.0, f32::NEG_INFINITY],
        });
        assert_eq!((placed.level, placed.to), (0.0, [0.0, 1.0, 0.0]));
        let air = sane_air(Air {
            middle: f32::NAN,
            high: 0.5,
            room: f32::INFINITY,
        });
        assert_eq!((air.middle, air.high, air.room), (1.0, 0.5, 0.0));
    }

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
                asset: asset.into(),
                volume,
                pitch: 1.0,
                priority: 1.0,
                looping,
                fade_in: 0.0,
                channel: 0,
                place,
                bus: crate::mixer::EFFECTS.to_owned(),
                parameters: Parameters::new(),
                on: Time::Now,
            };
            play(&mut self.world, sound)
        }

        /// A source that begins with the next tick, at an object of its own.
        fn source<T: Send + Sync + 'static>(&mut self, entity: Entity, source: T) {
            self.world
                .insert(entity, attachments::ComponentOwner::new(entity, true));
            self.world.insert(entity, source);
            self.session.changed.push(entity);
        }

        /// One tick, and a little of what is heard.
        fn tick(&mut self) -> Vec<[f32; 2]> {
            let requests = take_requests(&mut self.world);
            self.session.tick(
                &mut self.world,
                requests,
                Moved::default(),
                Vec::new(),
                Some(&self.listener),
                None,
            );
            let mut heard = vec![[0.0; 2]; 4 * BLOCK];
            self.session.engine.render(&mut heard);
            heard
        }

        fn is_heard(&self, handle: i64) -> bool {
            self.session
                .playing
                .iter()
                .any(|p| p.player == Player::Handle(handle) && is_mixed(p))
        }
    }

    /// The engine's own CPU time with many looping sources in reach, and how
    /// many of them are heard. A measurement, not a check; run it in release:
    /// `cargo test --release ... many_sources_measured -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, which prints a table"]
    fn many_sources_measured() {
        const TICKS: usize = 240;
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "hum.wav", 0.5);
        println!(
            "| sources | playing | heard | virtual | refused | update ms (mean, p99) | mix ms per tick (mean, p99) |"
        );
        println!("|---|---|---|---|---|---|---|");
        for count in [100usize, 1000, 5000] {
            let mut game = Game::new();
            for n in 0..count {
                // Rings around the listener, all of them in reach.
                let angle = n as f64 * 2.4;
                let radius = 2.0 + (n % 50) as f64;
                let place = Place::Point {
                    position: [angle.cos() * radius, 0.0, angle.sin() * radius],
                    min_distance: 2.0,
                    max_distance: 100.0,
                    ignores_walls: false,
                };
                game.play(&asset, 1.0, true, place);
            }
            let most = game.session.config.max_voices;
            game.session.engine.set_most_heard(most);
            let expected = count.min(crate::engine::MOST_PLAYING);
            until("they all play", || {
                game.tick();
                game.session.engine.stats().playing == expected
            });
            // One frame of a 60 Hz game.
            let mut frame = vec![[0.0f32; 2]; quasar_audio::RATE as usize / 60];
            let (mut update, mut mix) = (Vec::new(), Vec::new());
            for _ in 0..TICKS {
                let requests = take_requests(&mut game.world);
                let began = std::time::Instant::now();
                game.session.tick(
                    &mut game.world,
                    requests,
                    Moved::default(),
                    Vec::new(),
                    Some(&game.listener),
                    None,
                );
                update.push(began.elapsed().as_secs_f64() * 1e3);
                let began = std::time::Instant::now();
                game.session.engine.render(&mut frame);
                mix.push(began.elapsed().as_secs_f64() * 1e3);
            }
            let spread = |times: &mut Vec<f64>| {
                times.sort_by(f64::total_cmp);
                let mean = times.iter().sum::<f64>() / times.len() as f64;
                format!("{mean:.3}, {:.3}", times[times.len() * 99 / 100])
            };
            let stats = game.session.engine.stats();
            println!(
                "| {count} | {} | {} | {} | {} | {} | {} |",
                stats.playing,
                stats.mixed,
                stats.playing - stats.mixed,
                count - stats.playing,
                spread(&mut update),
                spread(&mut mix),
            );
        }
    }

    /// Of a sound that is one recording.
    fn control(playing: &Playing) -> &quasar_audio::VoiceControl {
        &playing.cue.parts()[0].control
    }

    fn is_mixed(playing: &Playing) -> bool {
        let parts = playing.cue.parts();
        parts.iter().any(|part| part.control.is_mixed())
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
            // The level is read on a thread, which the test does not wait for.
            ignores_walls: true,
        };
        let loops: Vec<i64> = (0..200)
            .map(|n| game.play(&asset, 1.0, true, place(n)))
            .collect();
        until("the nearest is heard", || {
            game.tick();
            game.is_heard(loops[0])
        });
        assert!(!game.is_heard(loops[199]));
        // They all wait for one file, and start one after the other.
        until("all of them play", || {
            game.tick();
            game.session.engine.stats().playing == 200
        });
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

    /// A head that goes towards a sound and then past it hears it from ahead
    /// and higher, then from behind and lower, and level again at rest.
    #[test]
    fn moving_past_a_sound_turns_it_round_and_shifts_its_pitch() {
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "hum.wav", 2.0);
        let mut game = Game::new();
        game.listener.position = [0.0, 0.0, 50.0];
        let at_origin = Place::Point {
            position: [0.0; 3],
            min_distance: 1.0,
            max_distance: 500.0,
            ignores_walls: true,
        };
        let sound = game.play(&asset, 1.0, true, at_origin);
        until("it is heard", || {
            game.tick();
            game.is_heard(sound)
        });
        // Once the project's settings have been read.
        game.session.config.doppler = 1.0;
        // 34.3 m/s down -Z, a tenth of the speed of sound, a tick at a time.
        let mut go = |z: f64| {
            game.listener.position[2] = z;
            let listener = game.listener;
            game.session.shift(Some(&listener), 0.1);
            game.session
                .go_on(0..game.session.playing.len(), Some(&listener), 0.1);
            let voice = control(&game.session.playing[0]);
            (voice.pitch(), voice.placed().to)
        };
        go(20.0);
        let (pitch, to) = go(16.57);
        assert!((pitch - 1.1).abs() < 1e-3, "nearing: {pitch}");
        // Ahead of the head, which looks down -Z.
        assert!(to[2] < -0.99, "{to:?}");
        go(-16.57);
        let (pitch, to) = go(-20.0);
        assert!((pitch - 0.9).abs() < 1e-3, "leaving: {pitch}");
        assert!(to[2] > 0.99, "{to:?}");
        let (pitch, _) = go(-20.0);
        assert!((pitch - 1.0).abs() < 1e-3, "at rest: {pitch}");
    }

    /// A source and the head aboard one moving, turning thing (a ship, or a
    /// planet far from the level's middle) are heard as if it stood still:
    /// from the same side, as loud, and at its own pitch.
    #[test]
    fn aboard_a_moving_parent_a_source_is_heard_as_at_rest() {
        use pulsar_scene_model::components::{Parent, Transform, TransformValue};
        use pulsar_scene_model::hierarchy_transform::world_matrix_of;

        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "hum.wav", 2.0);
        // Metres the parent goes in a tick of 0.1 s: a ship, then an orbit.
        for (stride, far) in [(10.0, 1.0e3), (3_000.0, 1.5e11)] {
            let mut game = Game::new();
            let parent = game.world.spawn();
            let source = game.world.spawn();
            let head = game.world.spawn();
            let at = |position: [f64; 3], yaw| {
                Transform::new(TransformValue {
                    position,
                    rotation: [0.0, yaw, 0.0],
                    ..TransformValue::default()
                })
            };
            game.world.insert(parent, at([far, 0.0, 0.0], 0.0));
            for (child, offset) in [(source, [4.0, 1.0, -3.0]), (head, [0.0; 3])] {
                game.world.insert(child, Parent(parent));
                game.world.insert(child, at(offset, 0.0));
            }
            let aboard = |world: &World| {
                let matrix = world_matrix_of(world, head).unwrap();
                let axis = |v| matrix.transform_vector3(v).as_vec3().to_array();
                ViewPose {
                    position: matrix.w_axis.truncate().to_array(),
                    forward: axis(glam::DVec3::NEG_Z),
                    up: axis(glam::DVec3::Y),
                }
            };
            game.listener = aboard(&game.world);
            game.source(
                source,
                AudioSourceComponent {
                    sound_asset: crate::component::SoundAssetPath(asset.clone()),
                    ignores_walls: true,
                    ..AudioSourceComponent::default()
                },
            );
            until("it is heard", || {
                game.tick();
                game.session.playing.iter().any(is_mixed)
            });
            // Once the project's settings have been read.
            game.session.config.doppler = 1.0;

            let mut at_rest = None;
            for step in 0..20 {
                let gone = far + stride * f64::from(step);
                game.world.insert(parent, at([gone, 0.0, 0.0], step as f32));
                let listener = aboard(&game.world);
                game.session.follow(&game.world, Some(&listener), 0.1);
                let voice = control(&game.session.playing[0]);
                let (level, to) = (voice.placed().level, voice.placed().to);
                let (rest_level, rest_to) = *at_rest.get_or_insert((level, to));
                assert!(
                    (level - rest_level).abs() < 1e-3,
                    "{stride} {step}: {level}"
                );
                let off: f32 = to.iter().zip(rest_to).map(|(a, b)| (a - b).abs()).sum();
                assert!(off < 1e-3, "{stride} {step}: {to:?}, not {rest_to:?}");
                let pitch = voice.pitch();
                assert!((pitch - 1.0).abs() < 1e-3, "{stride} {step}: {pitch}");
            }
        }
    }

    #[test]
    fn a_driven_voice_loops_follows_its_numbers_and_ends() {
        let dir = tempfile::tempdir().unwrap();
        let asset: Arc<str> = tone(dir.path(), "engine.wav", 0.5).into();
        let mut game = Game::new();
        let car = game.world.spawn();
        let voice = DrivenVoice { on: car, part: 0 };
        let tell = |game: &mut Game, told| {
            game.session.driven.push(told);
            game.tick();
        };
        let turn = |sound: &Arc<str>, volume, pitch| Told::Loop {
            voice,
            sound: sound.clone(),
            volume,
            pitch,
        };
        let parts = |game: &Game| {
            let parts = game.session.playing.iter();
            let parts = parts.filter(|playing| playing.player == Player::Voice(voice));
            parts
                .map(|playing| (playing.sound.volume, playing.sound.pitch))
                .collect::<Vec<_>>()
        };
        tell(&mut game, turn(&asset, 0.5, 1.0));
        assert_eq!(parts(&game), [(0.5, 1.0)]);
        tell(&mut game, turn(&asset, 0.8, 2.0));
        assert_eq!(parts(&game), [(0.8, 2.0)], "the same one, not another");
        tell(&mut game, Told::Stop { voice });
        until("it ends", || {
            game.tick();
            parts(&game).is_empty()
        });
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
            ignores_walls: false,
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

    /// On speakers a sound from the right is the right one's alone. Around the
    /// head both ears hear it, the far one less.
    #[test]
    fn a_sound_is_placed_for_what_the_player_listens_with() {
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "hum.wav", 0.5);
        let mut game = Game::new();
        let right = Place::Point {
            position: [5.0, 0.0, 0.0],
            min_distance: 2.0,
            max_distance: 30.0,
            ignores_walls: false,
        };
        let handle = game.play(&asset, 1.0, true, right);
        until("it is heard", || {
            game.tick();
            game.is_heard(handle)
        });
        let far_ear = |game: &mut Game| {
            // The change itself is a short fade.
            for _ in 0..8 {
                game.tick();
            }
            let heard = game.tick();
            let peak = |ear: usize| heard.iter().fold(0.0f32, |most, f| most.max(f[ear].abs()));
            peak(0) / peak(1)
        };
        // Nothing says that the output is worn, so this is for speakers.
        assert_eq!(game.session.config.heard_on, HeardOn::Automatic);
        assert!(far_ear(&mut game) < 0.05);
        game.session.config.heard_on = HeardOn::Headphones;
        let around = far_ear(&mut game);
        assert!((0.1..0.95).contains(&around), "{around}");
        // What the player chose is over the project's setting.
        want(&mut game.world, |wanted| {
            wanted.heard_on = Some(HeardOn::Speakers);
        });
        assert!(far_ear(&mut game) < 0.05);
        want(&mut game.world, |wanted| {
            wanted.heard_on = Some(HeardOn::Headphones);
        });
        let again = far_ear(&mut game);
        assert!((again - around).abs() < 0.05, "{again} {around}");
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

    /// A project whose mixer is the file at `path`, played by `game`.
    fn play_through(game: &mut Game, path: &std::path::Path, mixer: &MixerFile) {
        engine_fs::virtual_fs::write_file(path, mixer.to_text().as_bytes()).unwrap();
        crate::mixer::file_changed(path);
        game.session.config.mixer = path.to_string_lossy().into_owned();
        game.session.settings.take();
    }

    fn loudest(heard: &[[f32; 2]]) -> f32 {
        heard
            .iter()
            .flatten()
            .fold(0.0, |most, s| most.max(s.abs()))
    }

    /// How loud it is once what changed has settled.
    fn level(game: &mut Game) -> f32 {
        (0..40).for_each(|_| _ = game.tick());
        (0..4).fold(0.0, |most, _| loudest(&game.tick()).max(most))
    }

    fn near(heard: f32, want: f32) {
        assert!((heard / want - 1.0).abs() < 0.03, "{heard}, want {want}");
    }

    #[test]
    fn a_sound_is_heard_through_the_projects_mixer_and_scripts_change_it() {
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "hum.wav", 0.5);
        let mut game = Game::new();
        let path = dir.path().join("game.mixer");
        let mut mixer = MixerFile::default();
        play_through(&mut game, &path, &mixer);
        let hum = game.play(&asset, 0.5, true, Place::Screen);
        until("it is heard", || {
            game.tick();
            game.is_heard(hum)
        });
        let full = level(&mut game);

        // The file changes under the running game, and then is edited.
        let effects = mixer.bus("effects").unwrap();
        mixer.buses[effects].volume = -6.02;
        play_through(&mut game, &path, &mixer);
        near(level(&mut game), full / 2.0);
        mixer.buses[effects].volume = -12.04;
        crate::mixer::preview(&path, Some(Arc::new(mixer.clone())));
        near(level(&mut game), full / 4.0);
        crate::mixer::preview(&path, None);
        near(level(&mut game), full / 2.0);

        want(&mut game.world, |w| {
            _ = w.volumes.insert("effects".into(), 0.5)
        });
        near(level(&mut game), full / 4.0);
        let bus = "Music".to_owned();
        request(&mut game.world, AudioRequest::SetBus { handle: hum, bus });
        near(level(&mut game), full);

        let told = |game: &mut Game| {
            game.session.live.watch();
            std::thread::sleep(std::time::Duration::from_millis(110));
            game.tick();
            game.session.live.watch()
        };
        let snapshot = told(&mut game);
        assert_eq!(snapshot.buses.len(), 6);
        assert_eq!(snapshot.sounds[0].bus, "Music");
        assert_eq!(snapshot.sounds[0].state, State::Heard);

        // The pause menu of the default mixer.
        let effect = AudioRequest::SetBus {
            handle: hum,
            bus: "Effects".into(),
        };
        request(&mut game.world, effect);
        want(&mut game.world, |w| _ = w.mixes.insert("paused".into()));
        assert!(level(&mut game) < 1e-3);
        let snapshot = told(&mut game);
        assert_eq!(snapshot.sounds[0].state, State::BusPaused("Effects".into()));
        want(&mut game.world, |w| w.mixes.clear());
        assert!(level(&mut game) > 0.01);
    }

    /// The bus each of three speakers in the world plays into, and the channel
    /// of one file it plays: as the level's author sets them.
    #[test]
    fn speakers_play_a_channel_each_of_one_file_into_their_buses() {
        let dir = tempfile::tempdir().unwrap();
        let level = |channel: u32| 0.1 * (channel + 1) as f32;
        let asset = file(dir.path(), "eight.wav", 1.0, 8, |channel, _| level(channel));
        let mut game = Game::new();
        play_through(
            &mut game,
            &dir.path().join("game.mixer"),
            &MixerFile::default(),
        );
        let mut speaker = |channel, bus: &str| {
            let entity = game.world.spawn();
            let source = AudioSourceComponent {
                sound_asset: asset.as_str().into(),
                source_channel: SourceChannel(channel),
                bus: bus.into(),
                ..AudioSourceComponent::default()
            };
            game.source(entity, source);
            entity
        };
        let speakers = [
            speaker(1, "Effects"),
            speaker(2, "Voice"),
            speaker(3, "Interface"),
        ];
        let peaks = |game: &mut Game| {
            (0..60).for_each(|_| _ = game.tick());
            let mixing = &game.session.mixing;
            ["Effects", "Voice", "Interface"].map(|bus| {
                let at = mixing.file.bus(bus).unwrap();
                mixing.bus(at).peak()[0]
            })
        };
        until("they are heard", || {
            game.tick();
            let playing = &game.session.playing;
            playing.len() == 3 && playing.iter().all(|p| is_mixed(p))
        });
        let heard = peaks(&mut game);
        let each = heard[0] / level(0);
        assert!(each > 0.1);
        let are = |heard: [f32; 3], channels: [u32; 3]| {
            for (heard, channel) in heard.into_iter().zip(channels) {
                near(heard, each * level(channel - 1));
            }
        };
        are(heard, [1, 2, 3]);
        let seconds = |game: &Game| -> Vec<f64> {
            let playing = game.session.playing.iter();
            playing.map(|p| control(p).seconds()).collect()
        };
        let at = seconds(&game);
        assert!(at.iter().all(|s| *s == at[0]), "{at:?}");

        // Its author, or a script, picks another channel while it plays.
        AudioSourceComponent::set_source_channel(&mut game.world, speakers[1], 8).unwrap();
        game.session.changed.push(speakers[1]);
        are(peaks(&mut game), [1, 8, 3]);
        let at = seconds(&game);
        assert!(at.iter().all(|s| *s == at[0]), "{at:?}");

        // At another speed it goes its own way, from where it was.
        let mut source = game
            .world
            .get_mut::<AudioSourceComponent>(speakers[2])
            .unwrap();
        source.pitch = 0.5;
        drop(source);
        game.session.changed.push(speakers[2]);
        are(peaks(&mut game), [1, 8, 3]);
        assert_eq!(game.session.playing.len(), 3);
        let at = seconds(&game);
        assert!(at[0] == at[1] && at[2] < at[0] && at[2] > 0.2, "{at:?}");

        // A channel the file lacks is silent, and says so.
        AudioSourceComponent::set_source_channel(&mut game.world, speakers[0], 9).unwrap();
        game.session.changed.push(speakers[0]);
        until("its meter has fallen", || peaks(&mut game)[0] < 1e-3);
        let snapshot = game.session.snapshot(&game.world, Some(&game.listener));
        assert_eq!(snapshot.sounds[0].state, State::NoChannel(8));
        assert_eq!(snapshot.sounds[1].channel, 8);
    }

    /// All of a stereo sound needs no feed, until one of its channels is
    /// chosen.
    #[test]
    fn a_playing_sound_goes_on_when_a_channel_of_it_is_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let asset = file(dir.path(), "two.wav", 2.0, 2, |channel, _| {
            0.2 + 0.4 * channel as f32
        });
        let mut game = Game::new();
        let entity = game.world.spawn();
        let source = AudioSourceComponent {
            sound_asset: asset.as_str().into(),
            ..AudioSourceComponent::default()
        };
        game.source(entity, source);
        until("it is heard", || {
            game.tick();
            game.session.playing.iter().any(|p| is_mixed(p))
        });
        let whole = level(&mut game);
        let before = control(&game.session.playing[0]).seconds();
        for (channel, share) in [(1, 0.5), (2, 1.5), (0, 1.0)] {
            AudioSourceComponent::set_source_channel(&mut game.world, entity, channel).unwrap();
            game.session.changed.push(entity);
            let heard = game.tick();
            assert!(loudest(&heard) > 0.0, "it never stops");
            near(level(&mut game), whole * share);
        }
        assert_eq!(game.session.playing.len(), 1);
        assert!(control(&game.session.playing[0]).seconds() > before);
    }

    /// The level, whole: what goes on in the background is waited for.
    fn settled(game: &mut Game, what: &str, done: impl Fn(f32, f32) -> bool) -> (f32, f32) {
        let mut ears = (0.0, 0.0);
        until(what, || {
            let heard = game.tick();
            ears = heard.iter().fold((0.0f32, 0.0f32), |most, [l, r]| {
                (most.0.max(l.abs()), most.1.max(r.abs()))
            });
            std::thread::sleep(std::time::Duration::from_millis(4));
            done(ears.0, ears.1)
        });
        ears
    }

    #[test]
    fn a_sound_behind_a_wall_comes_through_the_doorway() {
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "hum.wav", 0.5);
        let mut game = Game::new();
        game.session.config.reverb = 0.0;
        game.session.settings.take();
        // The view is at the origin and looks along -z: +x is on the right.
        // The sound is straight ahead, and a wall comes between them with a
        // doorway far to the right.
        let walls = Arc::new(WallSource::default());
        let entity = game.world.spawn();
        game.world.insert(entity, Walls(Arc::clone(&walls)));
        game.listener.position = [0.0, 1.6, 0.0];
        let ahead = Place::Point {
            position: [0.0, 1.6, -4.0],
            min_distance: 2.0,
            max_distance: 60.0,
            ignores_walls: false,
        };
        game.play(&asset, 1.0, true, ahead);
        let open = settled(&mut game, "it is heard", |l, r| {
            l > 0.1 && (l - r).abs() < 0.01
        });

        let wall = |from: f64, to: f64| [[from, 0.0, -2.25], [to, 6.0, -2.0]];
        let ceiling = [[-40.0, 6.0, -40.0], [40.0, 7.0, 40.0]];
        walls.set(vec![wall(-40.0, 5.0), wall(6.5, 40.0), ceiling]);
        settled(&mut game, "it comes by the doorway", |l, r| r > 2.0 * l);
        // It glides there.
        (0..80).for_each(|_| _ = settled(&mut game, "it goes on", |_, _| true));
        let (left, right) = settled(&mut game, "it goes on", |_, _| true);
        assert!(right < 0.6 * open.1, "{left} {right}, {open:?} before");

        // A door shuts the doorway.
        *walls.doors.lock().unwrap() = vec![Mover {
            centre: [5.75, 3.0, -2.1].into(),
            half: [
                glam::Vec3::X * 0.7,
                glam::Vec3::Y * 3.0,
                glam::Vec3::Z * 0.03,
            ],
            surface: "wood",
        }];
        settled(&mut game, "the door is shut", |_, r| r < 0.2 * right);
        walls.doors.lock().unwrap().clear();
        settled(&mut game, "it is open again", |_, r| r > 0.9 * right);

        // Digging the wall away lets it through again at once.
        walls.set(vec![ceiling]);
        settled(&mut game, "the wall is gone", |l, r| {
            (l - open.0).abs() < 0.01 && (r - open.1).abs() < 0.01
        });
    }

    #[test]
    fn a_sound_goes_on_as_one_walks_through_a_portal() {
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "hum.wav", 0.5);
        let mut game = Game::new();
        game.session.config.reverb = 0.0;
        game.session.settings.take();
        // In at z = -4 and out 200 m to the right, at z = 9, where what was
        // ahead still is.
        let opening = |x: f64, z: f64, turn: f64| pulsar_solids::Opening {
            centre: [x, 1.4, z].into(),
            turn: glam::DQuat::from_rotation_y(turn),
            half: [1.0, 1.3].into(),
        };
        let (entry, exit) = (
            opening(0.0, -4.0, 0.0),
            opening(200.0, 9.0, std::f64::consts::PI),
        );
        let back = pulsar_solids::Passage {
            entry: exit,
            exit: entry,
        };
        let leads = game.world.spawn();
        let there = pulsar_solids::Passage { entry, exit };
        game.world.insert(leads, Leads(vec![there, back]));
        game.listener.position = [0.0, 1.6, -3.9];
        let beyond = Place::Point {
            position: [201.0, 1.6, 5.0],
            min_distance: 2.0,
            max_distance: 60.0,
            ignores_walls: false,
        };
        let music = game.play(&asset, 1.0, true, beyond);
        settled(&mut game, "it is heard", |l, r| r > 1.1 * l && l > 0.1);
        (0..80).for_each(|_| _ = settled(&mut game, "it goes on", |_, _| true));

        let gain = |game: &Game| {
            let mut playing = game.session.playing.iter();
            let one = playing.find(|p| p.player == Player::Handle(music));
            control(one.unwrap()).placed()
        };
        let before = gain(&game);
        game.listener.position = [200.0, 1.6, 8.9];
        for tick in 0..60 {
            let _ = game.tick();
            let now = gain(&game);
            let off = (now.level - before.level).abs() / before.level;
            let side = (now.to[0] - before.to[0]).abs();
            assert!(
                off < 0.1 && side < 0.15,
                "{tick}: {now:?}, {before:?} before"
            );
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
    }

    /// The same thin wall of one stuff after the other, all the way across.
    #[test]
    fn a_curtain_lets_more_through_than_a_window_and_a_window_than_steel() {
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "hum.wav", 0.5);
        let mut game = Game::new();
        game.session.config.reverb = 0.0;
        game.session.settings.take();
        let walls = Arc::new(WallSource::default());
        let entity = game.world.spawn();
        game.world.insert(entity, Walls(Arc::clone(&walls)));
        game.listener.position = [0.0, 1.6, 0.0];
        let ahead = Place::Point {
            position: [0.0, 1.6, -4.0],
            min_distance: 2.0,
            max_distance: 60.0,
            ignores_walls: false,
        };
        game.play(&asset, 1.0, true, ahead);
        let (open, _) = settled(&mut game, "it is heard", |l, _| l > 0.1);
        let ceiling = [[-90.0, 6.0, -90.0], [90.0, 7.0, 90.0]];
        let mut behind = |surface, least: f32, most: f32| {
            let corner = |x: f64, y: f64| [x, y, -2.03].into();
            *walls.panes.lock().unwrap() = vec![Panel {
                corners: [
                    corner(-90.0, 0.0),
                    corner(90.0, 0.0),
                    corner(90.0, 6.0),
                    corner(-90.0, 6.0),
                ],
                thick: 0.01,
                surface,
            }];
            walls.set(vec![ceiling]);
            let range = least * open..most * open;
            let what = format!("behind {surface}");
            (0..40).for_each(|_| _ = settled(&mut game, "it goes on", |_, _| true));
            settled(&mut game, &what, |l, _| range.contains(&l))
        };
        behind("cloth", 0.5, 0.97);
        behind("glass", 0.01, 0.1);
        behind("metal", 0.0, 0.01);
        behind("cloth", 0.5, 0.97);
    }

    #[test]
    fn a_room_echoes_and_a_field_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "tick.wav", 0.05);
        let ringing = |blocks: Vec<[[f64; 3]; 2]>| {
            let mut game = Game::new();
            let walls = Arc::new(WallSource::default());
            walls.set(blocks);
            let entity = game.world.spawn();
            game.world.insert(entity, Walls(walls));
            game.listener.position = [0.0, 1.6, 0.0];
            let near = Place::Point {
                position: [1.0, 1.6, 0.0],
                min_distance: 2.0,
                max_distance: 60.0,
                ignores_walls: false,
            };
            // Long enough for the place to be known.
            until("the place is known", || {
                game.tick();
                std::thread::sleep(std::time::Duration::from_millis(4));
                let space = game.session.space.as_ref().unwrap();
                space.place() != quasar_space::Place::default()
            });
            (0..200).for_each(|_| {
                game.tick();
                std::thread::sleep(std::time::Duration::from_millis(5));
            });
            let tick = game.play(&asset, 1.0, false, near);
            until("it ends", || {
                game.tick();
                !is_playing(&game.world, tick)
            });
            // A quarter of a second later.
            (0..10).for_each(|_| _ = game.tick());
            loudest(&game.tick())
        };
        let side = |x: f64| [[x, 0.0, -20.0], [x + 0.5, 8.0, 20.0]];
        let end = |z: f64| [[-20.0, 0.0, z], [20.5, 8.0, z + 0.5]];
        let roof = [[-20.0, 8.0, -20.0], [20.5, 9.0, 20.5]];
        let hall = ringing(vec![side(-20.0), side(20.0), end(-20.0), end(20.0), roof]);
        let field = ringing(vec![]);
        assert!(hall > 1e-3 && field < 1e-5, "{hall}, {field}");
    }

    /// The walls of a sound's control that are heard.
    fn thrown(game: &Game, handle: i64) -> Vec<Thrown> {
        let mut playing = game.session.playing.iter();
        let one = playing.find(|p| p.player == Player::Handle(handle));
        let control = control(one.unwrap());
        let walls = (0..MOST_THROWN).map(|at| control.thrown(at));
        walls.filter(|wall| wall.placed.level > 0.0).collect()
    }

    #[test]
    fn the_loudest_sounds_are_heard_from_the_walls_too() {
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "hum.wav", 0.5);
        let mut game = Game::new();
        game.session.config.reflections = 1;
        game.session.settings.take();
        // A wall 2 m to the right, under the sky.
        let walls = Arc::new(WallSource::default());
        walls.set(vec![[[2.0, 0.0, -20.0], [2.5, 6.0, 20.0]]]);
        let entity = game.world.spawn();
        game.world.insert(entity, Walls(Arc::clone(&walls)));
        game.listener.position = [0.0, 1.6, 0.0];
        let ahead = Place::Point {
            position: [0.0, 1.6, -4.0],
            min_distance: 1.0,
            max_distance: 60.0,
            ignores_walls: false,
        };
        let loud = game.play(&asset, 1.0, true, ahead);
        let quiet = game.play(&asset, 0.3, true, ahead);
        let wait = |game: &mut Game, what: &str, done: &dyn Fn(&Game) -> bool| {
            until(what, || {
                game.tick();
                std::thread::sleep(std::time::Duration::from_millis(4));
                done(game)
            });
        };
        wait(&mut game, "the wall is heard", &|game| {
            let to_the_right = |wall: &Thrown| wall.placed.to[0] > 0.5;
            thrown(game, loud).iter().any(to_the_right)
        });
        let found = thrown(&game, loud);
        let wall = found.iter().find(|wall| wall.placed.to[0] > 0.5).unwrap();
        // It comes from (4, -4), where the sound is seen in the wall.
        let further = 32.0f32.sqrt() - 4.0;
        assert!(
            (wall.late - further / SPEED_OF_SOUND).abs() < 1e-4,
            "{wall:?}"
        );
        assert!((wall.placed.to[0] - 0.5f32.sqrt()).abs() < 0.01);
        let straight = control(&game.session.playing[0]).placed().level;
        assert!((0.5..0.75).contains(&(wall.placed.level / straight)));
        assert!(thrown(&game, quiet).is_empty(), "only the loudest");

        // One that is louder has its walls from its first moment on.
        let click = game.play(&asset, 3.0, false, ahead);
        game.tick();
        assert_eq!(thrown(&game, click).len(), found.len());

        // Without the wall, or the setting, there is nothing.
        walls.set(Vec::new());
        wait(&mut game, "the wall is gone", &|game| {
            let to_the_right = |wall: &Thrown| wall.placed.to[0] > 0.5;
            !thrown(game, loud).iter().any(to_the_right)
        });
        game.session.config.reflections = 0;
        game.tick();
        assert!(thrown(&game, loud).is_empty());
    }

    #[test]
    fn music_tells_its_beats_and_goes_where_a_script_says() {
        let dir = tempfile::tempdir().unwrap();
        let hum = tone(dir.path(), "hum.wav", 2.0);
        let piece = dir.path().join("piece.music");
        let sections = ["Calm", "Fight"]
            .map(|name| serde_json::json!({"name": name, "bars": 1, "layers": [{"files": [hum]}]}));
        let text = serde_json::json!({"tempo": 240, "beats": 3, "sections": sections});
        engine_fs::virtual_fs::write_file(&piece, text.to_string().as_bytes()).unwrap();
        let mut game = Game::new();
        let band = game.world.spawn();
        let music = MusicComponent {
            sound_asset: piece.to_string_lossy().into_owned().into(),
            ..MusicComponent::default()
        };
        game.source(band, music);
        let beat = "MusicComponent.beat";
        let mut told = Vec::new();
        let mut hear = |game: &mut Game, beats: usize| {
            told.clear();
            until("the beats are told", || {
                game.tick();
                let outbox = game.world.remove::<ComponentEventOutbox>(band);
                let events = outbox.into_iter().flat_map(|outbox| outbox.events);
                told.extend(events.map(|event| (event.name, event.fields)));
                told.iter().filter(|(name, _)| name == beat).count() >= beats
            });
            told.clone()
        };
        let number = DynValue::I64;
        let calm = DynValue::Str("Calm".to_owned());
        let fight = DynValue::Str("Fight".to_owned());
        let told = hear(&mut game, 4);
        let want = [
            ("MusicComponent.section", vec![calm.clone()]),
            ("MusicComponent.bar", vec![number(1), calm.clone()]),
            (beat, vec![number(1), number(1)]),
            (beat, vec![number(2), number(1)]),
            (beat, vec![number(3), number(1)]),
            ("MusicComponent.bar", vec![number(1), calm]),
            (beat, vec![number(1), number(1)]),
        ];
        assert_eq!(told, want.map(|(name, fields)| (name.to_owned(), fields)));

        // On the beat of it, once its file is read.
        let sound = Sound {
            on: Time::Beat,
            asset: hum.as_str().into(),
            ..SoundEffectComponent::default().sound(&game.world, band)
        };
        let handle = play(&mut game.world, sound);
        MusicComponent::go_to_section(&mut game.world, band, "fight".to_owned()).unwrap();
        let told = hear(&mut game, 8);
        let begins: Vec<_> = told
            .iter()
            .filter(|(name, _)| name == SECTION_BEGAN)
            .collect();
        assert_eq!(begins, [&(SECTION_BEGAN.to_owned(), vec![fight])]);
        assert!(is_playing(&game.world, handle));
        let player = Player::Component(band);
        request(&mut game.world, AudioRequest::Stop { player, fade: 0.1 });
        until("it fades out", || {
            game.tick();
            game.session.playing.iter().all(|p| p.player != player)
        });
        assert!(Beats::of(&game.session.playing).next(Time::Bar).is_none());
    }

    /// Why each sound of a scene is not heard, in words the editor shows.
    #[test]
    fn a_silent_sound_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "hum.wav", 0.5);
        let mut game = Game::new();
        let mut mixer = MixerFile::default();
        let ambience = mixer.bus("Ambience").unwrap();
        mixer.buses[ambience].muted = true;
        play_through(&mut game, &dir.path().join("game.mixer"), &mixer);
        game.session.config.max_voices = 1;
        game.session.engine.set_most_heard(1);
        let far = Place::Point {
            position: [40.0, 0.0, 0.0],
            min_distance: 2.0,
            max_distance: 30.0,
            ignores_walls: false,
        };
        let loud = game.play(&asset, 1.0, true, Place::Screen);
        game.play(&asset, 0.5, true, Place::Screen);
        game.play(&asset, 0.0, true, Place::Screen);
        game.play(&asset, 1.0, true, far);
        let muted = game.play(&asset, 1.0, true, Place::Screen);
        let bus = "Ambience".to_owned();
        request(&mut game.world, AudioRequest::SetBus { handle: muted, bus });
        game.session.live.watch();
        until("it is heard", || {
            game.tick();
            game.is_heard(loud)
        });
        until("it is told", || {
            game.tick();
            let snapshot = game.session.live.watch();
            let states: Vec<State> = snapshot.sounds.iter().map(|s| s.state.clone()).collect();
            states
                == [
                    State::Heard,
                    State::Crowded,
                    State::NoVolume,
                    State::OutOfRange(40.0, 30.0),
                    State::BusSilent("Ambience".into()),
                ]
        });
    }

    /// A sound of the engine's own is heard as any other.
    #[test]
    fn a_step_is_heard_on_its_side() {
        let mut game = Game::new();
        let step = Bank::StepGravel.take(None, 0);
        let sound = Sound {
            asset: Asset::Own(step),
            channel: 0,
            volume: 1.0,
            pitch: 1.0,
            priority: 1.0,
            looping: false,
            fade_in: 0.0,
            place: Place::Point {
                position: [2.0, 0.0, 0.0],
                min_distance: 2.0,
                max_distance: 25.0,
                // The level is read on a thread, which the test does not wait for.
                ignores_walls: true,
            },
            bus: crate::mixer::EFFECTS.to_owned(),
            parameters: Parameters::new(),
            on: Time::Now,
        };
        let listener = game.listener;
        game.session.start(Player::Nobody, sound, Some(&listener));
        let mut loudest = [0.0f32; 2];
        until("it ends", || {
            for frame in game.tick() {
                loudest = [0, 1].map(|ear| loudest[ear].max(frame[ear].abs()));
            }
            game.session.playing.is_empty()
        });
        assert!(
            loudest[1] > 0.05 && loudest[0] < 0.1 * loudest[1],
            "{loudest:?}"
        );
    }

    /// What a held key sends of a tone from the packet `number` on, 20 ms in
    /// each.
    fn said(number: u32, seconds: f32) -> Vec<Vec<u8>> {
        let mut talker = quasar_voice::Talker::new(quasar_audio::RATE);
        talker.go_on_at(number);
        talker.set_opens(Opens::Always);
        talker.set_clean(quasar_voice::Clean {
            echo: false,
            noise: false,
            loudness: false,
        });
        let mut packets = Vec::new();
        talker.say(&hum(seconds), |packet| packets.push(packet.to_vec()));
        packets
    }

    fn hum(seconds: f32) -> Vec<f32> {
        let turn = 300.0 * std::f32::consts::TAU / quasar_audio::RATE as f32;
        let frames = (seconds * quasar_audio::RATE as f32) as usize;
        (0..frames).map(|n| 0.3 * (n as f32 * turn).sin()).collect()
    }

    /// The character of `player`, `x` metres to the right.
    fn character(game: &mut Game, player: i64, x: f64) -> Entity {
        let character = game.world.spawn();
        let place = pulsar_scene_model::components::TransformValue {
            position: [x, 0.0, 0.0],
            ..Default::default()
        };
        let place = pulsar_scene_model::components::Transform::new(place);
        game.world.insert(character, place);
        pulsar_class::replication::set_owner(&mut game.world, character, Some(player));
        let voice = VoiceChatComponent {
            talks: Talks::PushToTalk,
            // The level is read on a thread, which the test does not wait for.
            ignores_walls: true,
            ..VoiceChatComponent::default()
        };
        let class = attachments::NewInstance::new(crate::component::VOICE_CHAT_CLASS_NAME);
        let instance = attachments::spawn_instance(&mut game.world, character, class);
        game.world.insert(instance.unwrap(), voice);
        character
    }

    /// Player 3 says the second that begins at `at`; what is heard of its last
    /// half in each ear.
    fn hear_her(game: &mut Game, at: u32, character: Option<Entity>, by_channel: bool) -> [f32; 2] {
        // Packets come evenly, one for each 20 ms that are heard.
        let step = BLOCK * 4;
        let (mut due, mut loudest) = (0, [0.0f32; 2]);
        let packets = said(at * 50, 1.0);
        let count = packets.len();
        for (n, packet) in packets.into_iter().enumerate() {
            let heard = talk::Heard {
                player: 3,
                character,
                by_channel,
                packet,
            };
            talk::exchange(&mut game.world, [heard]);
            due += quasar_voice::FRAME;
            while due >= step {
                due -= step;
                for frame in game.tick() {
                    if n > count / 2 {
                        loudest = [0, 1].map(|ear| loudest[ear].max(frame[ear].abs()));
                    }
                }
            }
        }
        loudest
    }

    #[test]
    fn a_player_is_heard_from_where_they_are_or_over_their_channel() {
        let mut game = Game::new();
        let near = character(&mut game, 3, 4.0);
        let [left, right] = hear_her(&mut game, 0, Some(near), false);
        assert!(right > 0.03 && left < 0.1 * right, "{left} {right}");
        assert_eq!(
            talking(&game.world).map(|(player, _)| player).next(),
            Some(3)
        );
        let level = talking(&game.world).next().unwrap().1;
        assert!((0.1..0.3).contains(&level), "{level}");

        // The same voice goes on, too far to be heard but for the channel.
        let far = character(&mut game, 3, 60.0);
        let [left, right] = hear_her(&mut game, 1, Some(far), false);
        assert!(left.max(right) < 1e-3, "{left} {right}");
        let [left, right] = hear_her(&mut game, 2, Some(far), true);
        assert!(left > 0.1 && (left - right).abs() < 1e-3, "{left} {right}");
        // One whose character is not here.
        let [left, right] = hear_her(&mut game, 3, None, true);
        assert!(left > 0.1 && (left - right).abs() < 1e-3, "{left} {right}");
        let of_her = |playing: &&Playing| playing.player == Player::Talker(3);
        assert_eq!(game.session.playing.iter().filter(of_her).count(), 1);

        want(&mut game.world, |wanted| {
            wanted.silenced.insert(3);
        });
        let [left, right] = hear_her(&mut game, 4, Some(near), true);
        assert!(left.max(right) < 1e-3, "{left} {right}");
        assert_eq!(talking(&game.world).count(), 0);
        assert!(game.session.playing.is_empty());
    }

    #[test]
    fn the_microphone_is_sent_while_the_key_is_held_and_somebody_can_hear_it() {
        let mut game = Game::new();
        character(&mut game, 0, 0.0);
        game.tick();
        assert!(game.session.microphone.is_none(), "nobody is connected");
        assert!(talk::exchange(&mut game.world, []).is_empty());
        game.tick();
        let mut line = {
            let microphone = game.session.microphone.as_ref();
            microphone.expect("it is wanted").line(quasar_audio::RATE)
        };
        // Packets of the next 200 ms, and whether the player is seen to talk.
        let mut sent = |game: &mut Game| {
            game.tick();
            line.take(&hum(0.2));
            game.tick();
            let packets = talk::exchange(&mut game.world, []);
            (packets.len(), talking(&game.world).count())
        };
        assert_eq!(sent(&mut game), (0, 0), "the key is not held");
        want(&mut game.world, |wanted| wanted.talks = true);
        assert_eq!(sent(&mut game), (10, 1));
        want(&mut game.world, |wanted| wanted.is_mute = true);
        let (packets, talking) = sent(&mut game);
        // The one that says it was the last.
        assert!(packets <= 1 && talking == 0, "{packets} {talking}");
        want(&mut game.world, |wanted| wanted.is_mute = false);
        assert_eq!(sent(&mut game), (10, 1));
        want(&mut game.world, |wanted| wanted.talks = false);
        sent(&mut game);
        assert_eq!(sent(&mut game), (0, 0));
    }

    #[test]
    fn a_player_who_tries_their_microphone_hears_themself_and_nobody_else_does() {
        let mut game = Game::new();
        game.tick();
        assert!(game.session.microphone.is_none(), "nobody wants it");
        // A hum is noise, and one that is heard again is an echo.
        game.session.config.clean_voices = false;
        // No other player, no character.
        want(&mut game.world, |wanted| {
            wanted.tries_microphone = true;
            wanted.heard_on = Some(HeardOn::Headphones);
        });
        game.tick();
        let mut line = {
            let microphone = game.session.microphone.as_ref();
            microphone.expect("it is wanted").line(quasar_audio::RATE)
        };
        // How loud the player here hears the next 400 ms they say.
        let mut heard = |game: &mut Game| {
            let mut loudest = [0.0f32; 2];
            let step = BLOCK * 4;
            let hum = hum(0.4);
            for (n, said) in hum.chunks(step).enumerate() {
                line.take(said);
                for frame in game.tick() {
                    if n > hum.len() / step / 2 {
                        loudest = [0, 1].map(|ear| loudest[ear].max(frame[ear].abs()));
                    }
                }
            }
            loudest[0].min(loudest[1])
        };
        let itself = heard(&mut game);
        assert!(itself > 0.05, "{itself}");
        let talks = talking(&game.world).collect::<Vec<_>>();
        assert!(
            matches!(talks[..], [(0, level)] if level > 0.05),
            "{talks:?}"
        );
        assert!(talk::exchange(&mut game.world, []).is_empty(), "sent");

        level_ended(&mut game.world, &mut SessionScope::default());
        let itself = heard(&mut game);
        assert!(itself < 0.001, "the level ended: {itself}");
        assert_eq!(talking(&game.world).count(), 0);
    }
}
