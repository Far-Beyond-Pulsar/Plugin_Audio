//! The components that make sounds, and their script methods.
//!
//! - [`AudioSourceComponent`]: a sound at its object, heard from the view.
//! - [`AmbientSoundComponent`]: a bed that plays everywhere, or in a zone.
//! - [`SoundEffectComponent`]: a sound with no place in the world (an
//!   interface or pickup sound).
//! - [`MusicComponent`]: music that follows the game.
//! - [`ImpactSoundComponent`]: what its object sounds like when it hits
//!   something.
//! - [`FootstepComponent`]: the steps of a character.
//! - [`VoiceChatComponent`]: a player's own voice, at their character.
//!
//! A script's `play` and `stop` do not touch a device: they queue an
//! [`AudioRequest`] in the world, which the audio system takes on the next
//! tick. A request carries everything it needs, so a sound asked for by an
//! object that is destroyed in the same script still plays. The functions
//! that play a sound with no component ([`crate::natives`]) ask the same way.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use engine_class_derive::{engine_class, world_component};
use pulsar_class::replication::PlayerId;
use pulsar_events::gamma::{EventDescriptor, FieldType};
use pulsar_reflection::{ReflectError, ReflectResult};
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};
use pulsar_script_vm::{EventDecl, EventField, Type};
use serde::{Deserialize, Serialize};

use crate::asset::Asset;
use crate::graph::{Parameters, Value, key};
use crate::mixer::{AMBIENCE, BusName, EFFECTS, INTERFACE, MUSIC, VOICE};
use crate::music::{self, Time};
use crate::settings::HeardOn;
use crate::surface::Surface;

/// The class names scripts and level files use.
pub const AUDIO_SOURCE_CLASS_NAME: &str = "AudioSourceComponent";
pub const AMBIENT_SOUND_CLASS_NAME: &str = "AmbientSoundComponent";
pub const SOUND_EFFECT_CLASS_NAME: &str = "SoundEffectComponent";
pub const MUSIC_CLASS_NAME: &str = "MusicComponent";
pub const IMPACT_SOUND_CLASS_NAME: &str = "ImpactSoundComponent";
pub const FOOTSTEP_CLASS_NAME: &str = "FootstepComponent";
pub const VOICE_CHAT_CLASS_NAME: &str = "VoiceChatComponent";

pulsar_world_registry::asset_path_type! {
    /// A sound file, project-relative: a recording, in the formats the audio
    /// threads decode, a sound graph or a piece of music.
    pub SoundAssetPath, empty = "No sound",
    extensions = ["wav", "ogg", "mp3", "flac", "sound", "music"]
}

impl SoundAssetPath {
    /// The endings of recordings: sound graphs and music are made of those.
    pub fn recordings() -> impl Iterator<Item = &'static str> {
        let all = Self::EXTENSIONS.iter().copied();
        all.filter(|extension| ![crate::graph::EXTENSION, music::EXTENSION].contains(extension))
    }
}

/// The channel of a sound file that is played, from 1 on, or all of them at 0.
/// The editor offers those the file has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourceChannel(pub u32);

fn channel_to_json(channel: &SourceChannel) -> ReflectResult<serde_json::Value> {
    Ok(channel.0.into())
}

fn channel_from_json(value: serde_json::Value) -> ReflectResult<SourceChannel> {
    let channel = Option::<SourceChannel>::deserialize(value);
    channel
        .map(Option::unwrap_or_default)
        .map_err(|error| ReflectError::DeserializationFailed(error.to_string()))
}

#[pulsar_reflection::pulsar_type(
    serialize_json_with = channel_to_json,
    deserialize_json_with = channel_from_json
)]
#[allow(dead_code)]
type RegisteredSourceChannel = SourceChannel;

/// A sound at its object's position: quieter with distance and placed left or
/// right of the view.
#[engine_class(category = "Audio", clone, debug, serialize, deserialize)]
#[category("Sound", category_color = "#3AA7D9")]
#[category("Falloff", category_color = "#3AA7D9")]
#[serde(default)]
pub struct AudioSourceComponent {
    #[property(category = "Sound")]
    pub enabled: bool,
    /// The sound file (.wav, .ogg, .mp3 or .flac) or sound graph (.sound),
    /// project-relative.
    #[property(category = "Sound")]
    pub sound_asset: SoundAssetPath,
    /// Which channel of the file it plays. Sources that start together with
    /// the same file, each with another channel, stay in time.
    #[property(category = "Sound")]
    pub source_channel: SourceChannel,
    #[property(min = 0.0, max = 4.0, step = 0.05, category = "Sound")]
    pub volume: f32,
    /// The bus of the project's mixer it plays into.
    #[property(category = "Sound")]
    pub bus: BusName,
    /// Playback speed and pitch: 2 is an octave up and half as long.
    #[property(min = 0.05, max = 4.0, step = 0.05, category = "Sound")]
    pub pitch: f32,
    #[property(category = "Sound")]
    pub looping: bool,
    /// Start when the game starts.
    #[property(category = "Sound")]
    pub play_on_start: bool,
    /// How many times as loud as it is the sound counts when more sounds are
    /// audible than are heard at once.
    #[property(min = 0.0, max = 100.0, step = 0.5, category = "Sound")]
    pub priority: f32,
    /// Full volume within this distance (metres).
    #[property(min = 0.01, max = 10000.0, step = 0.1, category = "Falloff")]
    pub min_distance: f32,
    /// Silent from this distance on (metres).
    #[property(min = 0.02, max = 100000.0, step = 0.5, category = "Falloff")]
    pub max_distance: f32,
    /// Heard as if no wall were in between.
    #[property(category = "Falloff")]
    pub ignores_walls: bool,
    /// Metres it carries to NPCs that listen, each time it starts and all the
    /// while it loops. 0 is not noticed.
    #[property(min = 0.0, max = 1000.0, step = 0.5, category = "Falloff")]
    pub noise_reach: f32,
    /// A script stopped it, so it does not start with the game until it is
    /// played. Only `play` and `stop` write it, and the editor does not show it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_stopped: bool,
}

impl Default for AudioSourceComponent {
    fn default() -> Self {
        Self {
            enabled: true,
            sound_asset: SoundAssetPath::default(),
            source_channel: SourceChannel::default(),
            volume: 1.0,
            bus: EFFECTS.into(),
            pitch: 1.0,
            looping: true,
            play_on_start: true,
            priority: 1.0,
            min_distance: 2.0,
            max_distance: 30.0,
            ignores_walls: false,
            noise_reach: 0.0,
            is_stopped: false,
        }
    }
}

/// A looping background bed, heard evenly in both ears: everywhere, or only
/// around its object.
#[engine_class(category = "Audio", clone, debug, serialize, deserialize)]
#[category("Sound", category_color = "#3AD98E")]
#[category("Zone", category_color = "#3AD98E")]
#[serde(default)]
pub struct AmbientSoundComponent {
    #[property(category = "Sound")]
    pub enabled: bool,
    /// The sound file (.wav, .ogg, .mp3 or .flac) or sound graph (.sound),
    /// project-relative.
    #[property(category = "Sound")]
    pub sound_asset: SoundAssetPath,
    #[property(min = 0.0, max = 4.0, step = 0.05, category = "Sound")]
    pub volume: f32,
    /// The bus of the project's mixer it plays into.
    #[property(category = "Sound")]
    pub bus: BusName,
    /// Start when the game starts.
    #[property(category = "Sound")]
    pub play_on_start: bool,
    /// Seconds to fade in.
    #[property(min = 0.0, max = 60.0, step = 0.1, category = "Sound")]
    pub fade_in: f32,
    /// How many times as loud as it is the sound counts when more sounds are
    /// audible than are heard at once.
    #[property(min = 0.0, max = 100.0, step = 0.5, category = "Sound")]
    pub priority: f32,
    /// Heard in full within this distance of the object; 0 is everywhere.
    #[property(min = 0.0, max = 100000.0, step = 1.0, category = "Zone")]
    pub radius: f32,
    /// Distance past the radius over which the bed fades to silence.
    #[property(min = 0.01, max = 10000.0, step = 0.5, category = "Zone")]
    pub zone_fade: f32,
    /// A script stopped it, so it does not start with the game until it is
    /// played. Only `play` and `stop` write it, and the editor does not show it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_stopped: bool,
}

impl Default for AmbientSoundComponent {
    fn default() -> Self {
        Self {
            enabled: true,
            sound_asset: SoundAssetPath::default(),
            volume: 0.5,
            bus: AMBIENCE.into(),
            play_on_start: true,
            fade_in: 2.0,
            priority: 1.0,
            radius: 0.0,
            zone_fade: 8.0,
            is_stopped: false,
        }
    }
}

/// A sound heard "on the screen": no position, played when a script asks.
#[engine_class(category = "Audio", clone, debug, serialize, deserialize)]
#[category("Sound", category_color = "#D9B23A")]
#[serde(default)]
pub struct SoundEffectComponent {
    #[property(category = "Sound")]
    pub enabled: bool,
    /// The sound file (.wav, .ogg, .mp3 or .flac) or sound graph (.sound),
    /// project-relative.
    #[property(category = "Sound")]
    pub sound_asset: SoundAssetPath,
    #[property(min = 0.0, max = 4.0, step = 0.05, category = "Sound")]
    pub volume: f32,
    /// The bus of the project's mixer it plays into.
    #[property(category = "Sound")]
    pub bus: BusName,
    #[property(min = 0.05, max = 4.0, step = 0.05, category = "Sound")]
    pub pitch: f32,
    /// How many times as loud as it is the sound counts when more sounds are
    /// audible than are heard at once.
    #[property(min = 0.0, max = 100.0, step = 0.5, category = "Sound")]
    pub priority: f32,
}

impl Default for SoundEffectComponent {
    fn default() -> Self {
        Self {
            enabled: true,
            sound_asset: SoundAssetPath::default(),
            volume: 1.0,
            bus: INTERFACE.into(),
            pitch: 1.0,
            priority: 1.0,
        }
    }
}

/// Music, the same in both ears wherever its object is. A piece of music
/// (.music) follows the game: it goes from section to section on the beat, by
/// what it is told. Its events tell each beat.
#[engine_class(category = "Audio", clone, debug, serialize, deserialize)]
#[category("Sound", category_color = "#D95C8A")]
#[serde(default)]
pub struct MusicComponent {
    #[property(category = "Sound")]
    pub enabled: bool,
    /// The piece of music (.music), or a sound file (.wav, .ogg, .mp3 or
    /// .flac), which repeats. Project-relative.
    #[property(category = "Sound")]
    pub sound_asset: SoundAssetPath,
    #[property(min = 0.0, max = 4.0, step = 0.05, category = "Sound")]
    pub volume: f32,
    /// The bus of the project's mixer it plays into.
    #[property(category = "Sound")]
    pub bus: BusName,
    /// Speed and pitch: 2 is an octave up and twice the tempo.
    #[property(min = 0.05, max = 4.0, step = 0.05, category = "Sound")]
    pub pitch: f32,
    /// Start when the game starts.
    #[property(category = "Sound")]
    pub play_on_start: bool,
    /// Seconds to fade in.
    #[property(min = 0.0, max = 60.0, step = 0.1, category = "Sound")]
    pub fade_in: f32,
    /// Seconds to fade out when it is stopped.
    #[property(min = 0.0, max = 60.0, step = 0.1, category = "Sound")]
    pub fade_out: f32,
    /// How many times as loud as it is the sound counts when more sounds are
    /// audible than are heard at once.
    #[property(min = 0.0, max = 100.0, step = 0.5, category = "Sound")]
    pub priority: f32,
}

impl Default for MusicComponent {
    fn default() -> Self {
        Self {
            enabled: true,
            sound_asset: SoundAssetPath::default(),
            volume: 1.0,
            bus: MUSIC.into(),
            pitch: 1.0,
            play_on_start: true,
            fade_in: 0.0,
            fade_out: 1.0,
            // It is missed more than any one sound.
            priority: 20.0,
        }
    }
}

/// The sound of its object hitting something, and of what it hits. The
/// engine has recordings for each surface; they are louder the faster the two
/// meet, and lower the larger the object is. It needs a collider, and a body on one of the two.
#[engine_class(category = "Audio", clone, debug, serialize, deserialize)]
#[category("Sound", category_color = "#E07B4C")]
#[category("Falloff", category_color = "#E07B4C")]
#[serde(default)]
pub struct ImpactSoundComponent {
    #[property(category = "Sound")]
    pub enabled: bool,
    /// What the object is made of; `Default` is what its physics material
    /// says.
    #[property(category = "Sound")]
    pub surface: Surface,
    /// A sound file or sound graph (.sound) in place of the engine's own:
    /// louder the harder it hits, and never twice at the same pitch.
    #[property(category = "Sound")]
    pub sound_asset: SoundAssetPath,
    #[property(min = 0.0, max = 4.0, step = 0.05, category = "Sound")]
    pub volume: f32,
    /// The bus of the project's mixer it plays into.
    #[property(category = "Sound")]
    pub bus: BusName,
    /// Metres per second below which a hit is not heard.
    #[property(min = 0.0, max = 100.0, step = 0.1, category = "Sound")]
    pub min_speed: f32,
    /// How many times as loud as it is the sound counts when more sounds are
    /// audible than are heard at once.
    #[property(min = 0.0, max = 100.0, step = 0.5, category = "Sound")]
    pub priority: f32,
    /// Full volume within this distance (metres).
    #[property(min = 0.01, max = 10000.0, step = 0.1, category = "Falloff")]
    pub min_distance: f32,
    /// Silent from this distance on (metres).
    #[property(min = 0.02, max = 100000.0, step = 0.5, category = "Falloff")]
    pub max_distance: f32,
    /// Metres a hard hit carries to NPCs that listen, and a soft one less. 0 is
    /// not noticed.
    #[property(min = 0.0, max = 1000.0, step = 0.5, category = "Falloff")]
    pub noise_reach: f32,
}

impl Default for ImpactSoundComponent {
    fn default() -> Self {
        Self {
            enabled: true,
            surface: Surface::Default,
            sound_asset: SoundAssetPath::default(),
            volume: 1.0,
            bus: EFFECTS.into(),
            min_speed: 0.5,
            priority: 1.0,
            min_distance: 2.0,
            max_distance: 40.0,
            noise_reach: 20.0,
        }
    }
}

/// The footsteps of the character it is on: one for each stride it walks, and
/// one as it lands. The engine has recordings for each surface; they are
/// louder the faster the character goes.
#[engine_class(category = "Audio", clone, debug, serialize, deserialize)]
#[category("Sound", category_color = "#B98AE0")]
#[category("Falloff", category_color = "#B98AE0")]
#[serde(default)]
pub struct FootstepComponent {
    #[property(category = "Sound")]
    pub enabled: bool,
    /// A step, a sound file or sound graph (.sound), in place of the engine's own, on
    /// any ground.
    #[property(category = "Sound")]
    pub sound_asset: SoundAssetPath,
    /// Metres from one step to the next in a walk. Steps get longer in a run.
    #[property(min = 0.1, max = 10.0, step = 0.05, category = "Sound")]
    pub stride: f32,
    #[property(min = 0.0, max = 4.0, step = 0.05, category = "Sound")]
    pub volume: f32,
    /// The bus of the project's mixer it plays into.
    #[property(category = "Sound")]
    pub bus: BusName,
    /// How many times as loud as it is the sound counts when more sounds are
    /// audible than are heard at once.
    #[property(min = 0.0, max = 100.0, step = 0.5, category = "Sound")]
    pub priority: f32,
    /// Full volume within this distance (metres).
    #[property(min = 0.01, max = 10000.0, step = 0.1, category = "Falloff")]
    pub min_distance: f32,
    /// Silent from this distance on (metres).
    #[property(min = 0.02, max = 100000.0, step = 0.5, category = "Falloff")]
    pub max_distance: f32,
    /// Metres a step in a fast run carries to NPCs of other teams that listen:
    /// half as far in a walk. 0 is not noticed.
    #[property(min = 0.0, max = 1000.0, step = 0.5, category = "Falloff")]
    pub noise_reach: f32,
}

impl Default for FootstepComponent {
    fn default() -> Self {
        Self {
            enabled: true,
            sound_asset: SoundAssetPath::default(),
            stride: 0.75,
            volume: 1.0,
            bus: EFFECTS.into(),
            priority: 1.0,
            min_distance: 2.0,
            max_distance: 25.0,
            noise_reach: 12.0,
        }
    }
}

/// When a player's microphone is sent.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    pulsar_reflection::Reflectable,
)]
pub enum Talks {
    /// While they speak.
    #[default]
    WhenSpeaking,
    /// Between Start Talking and Stop Talking, which a game calls as a key is
    /// pressed and let go.
    PushToTalk,
}

/// In a multiplayer game, lets the player of this character talk to the
/// others: from where the character is, behind walls and with the echo of the
/// place like any sound. It goes on the class of the character. Who may hear
/// them is what the server's copy of it says.
#[engine_class(category = "Audio", clone, debug, serialize, deserialize)]
#[category("Voice", category_color = "#5AC8C0")]
#[category("Falloff", category_color = "#5AC8C0")]
#[serde(default)]
pub struct VoiceChatComponent {
    #[property(category = "Voice")]
    pub enabled: bool,
    /// When the microphone is sent: while the player speaks, or while the
    /// game says so (Start Talking).
    #[property(category = "Voice")]
    pub talks: Talks,
    /// Players on the same channel hear each other wherever they are, as over
    /// a radio: the name of a team. Set it on the server. Empty is none.
    #[property(category = "Voice")]
    pub channel: String,
    #[property(min = 0.0, max = 4.0, step = 0.05, category = "Voice")]
    pub volume: f32,
    /// The bus of the project's mixer it plays into.
    #[property(category = "Voice")]
    pub bus: BusName,
    /// How many times as loud as it is the voice counts when more sounds are
    /// audible than are heard at once.
    #[property(min = 0.0, max = 100.0, step = 0.5, category = "Voice")]
    pub priority: f32,
    /// Full volume within this distance (metres).
    #[property(min = 0.01, max = 10000.0, step = 0.1, category = "Falloff")]
    pub min_distance: f32,
    /// Silent from this distance on (metres). 0: only the channel hears it.
    #[property(min = 0.0, max = 100000.0, step = 0.5, category = "Falloff")]
    pub max_distance: f32,
    /// Heard as if no wall were in between.
    #[property(category = "Falloff")]
    pub ignores_walls: bool,
}

impl Default for VoiceChatComponent {
    fn default() -> Self {
        Self {
            enabled: true,
            talks: Talks::default(),
            channel: String::new(),
            volume: 1.0,
            bus: VOICE.into(),
            // What somebody says is missed more than a step.
            priority: 10.0,
            min_distance: 2.0,
            max_distance: 25.0,
            ignores_walls: false,
        }
    }
}

#[world_component]
impl VoiceChatComponent {}
#[world_component]
impl ImpactSoundComponent {}
#[world_component]
impl FootstepComponent {}
#[world_component]
impl AudioSourceComponent {}
#[world_component]
impl AmbientSoundComponent {}
#[world_component]
impl SoundEffectComponent {}
#[world_component]
impl MusicComponent {}

// ── Requests ────────────────────────────────────────────────────────────────

/// Who a playing sound belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Player {
    /// A component instance: its sound follows its object.
    Component(Entity),
    /// A script, by the handle [`play`] gave it.
    Handle(i64),
    /// A voice another plugin drives ([`audio_api::Voices`]): it follows its
    /// object too.
    Voice(audio_api::Voice),
    /// A player of the session who talks, by their number.
    Talker(PlayerId),
    /// Nobody: it plays out where it is.
    Nobody,
}

/// What a script asked for, taken by the audio system on the next tick.
#[derive(Clone, Debug, PartialEq)]
pub enum AudioRequest {
    Play {
        player: Player,
        sound: Sound,
    },
    /// Stop what the player is playing, fading out over `fade` seconds.
    Stop {
        player: Player,
        fade: f32,
    },
    SetVolume {
        handle: i64,
        volume: f32,
    },
    SetPitch {
        handle: i64,
        pitch: f32,
    },
    SetBus {
        handle: i64,
        bus: String,
    },
    /// Tell a sound graph or music a value of the game ([`crate::graph`]). What a
    /// component is told also holds for what it plays later.
    SetParameter {
        player: Player,
        /// As [`key`] makes it.
        name: String,
        value: Value,
    },
}

/// What scripts want of the project's mixer. Buses and mixes are kept by
/// their names in lower case.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    /// The volumes of buses, times their faders: a player's settings.
    pub volumes: BTreeMap<String, f32>,
    /// The saved mixes that are on.
    pub mixes: BTreeSet<String>,
    /// What the player listens with, where they chose it.
    pub heard_on: Option<HeardOn>,
    /// What every sound graph and music goes by that was not told otherwise.
    pub parameters: Parameters,
    /// The player here pushes to talk.
    pub talks: bool,
    /// The player here switched their microphone off.
    pub is_mute: bool,
    /// The name of the microphone they chose; empty: the system's default.
    pub microphone: String,
    /// They try it: they hear themselves, and nobody else does.
    pub tries_microphone: bool,
    /// The players that the one here does not want to hear.
    pub silenced: BTreeSet<PlayerId>,
}

/// A sound as it was when it was asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    pub asset: Asset,
    /// The channel of it that is played, from 1 on; 0 for all.
    pub channel: u32,
    pub volume: f32,
    pub pitch: f32,
    pub priority: f32,
    pub looping: bool,
    pub fade_in: f32,
    pub place: Place,
    /// The name of the bus it plays into.
    pub bus: String,
    /// What a sound graph or music goes by.
    pub parameters: Parameters,
    /// When it begins in the music that plays; at once when none does.
    pub on: Time,
}

/// Where a sound is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// Nowhere: the same in both ears.
    Screen,
    /// At a world position, with its falloff.
    Point {
        position: [f64; 3],
        min_distance: f32,
        max_distance: f32,
        /// It is heard as if nothing were in between.
        ignores_walls: bool,
    },
    /// A zone around a world position; `radius` 0 is everywhere.
    Zone {
        position: [f64; 3],
        radius: f32,
        fade: f32,
    },
}

/// The queue's component, on an entity of its own: it outlives whatever
/// asked.
#[derive(Default)]
pub struct AudioRequests {
    queue: Vec<AudioRequest>,
    last_handle: i64,
    /// The handles whose sounds have not ended.
    playing: HashSet<i64>,
    wanted: Wanted,
    /// `wanted` is not what the audio system took last.
    wants: bool,
    /// The players who talk, and how loud.
    talking: BTreeMap<PlayerId, f32>,
    /// The microphone that is open.
    #[cfg(feature = "playback")]
    microphone: String,
    #[cfg(feature = "playback")]
    microphones: crate::microphones::Microphones,
}

fn requests_entity(world: &World) -> Option<Entity> {
    world.query::<&AudioRequests>().next().map(|(e, _)| e)
}

fn with_requests<R>(world: &mut World, change: impl FnOnce(&mut AudioRequests) -> R) -> Option<R> {
    let entity = requests_entity(world).unwrap_or_else(|| {
        let entity = world.spawn();
        world.insert(entity, AudioRequests::default());
        entity
    });
    world
        .get_mut::<AudioRequests>(entity)
        .map(|mut requests| change(&mut requests))
}

impl AudioRequests {
    /// The sound of `handle`, while it is still to be started.
    fn asked(&mut self, handle: i64) -> Option<&mut Sound> {
        self.queue.iter_mut().find_map(|request| match request {
            AudioRequest::Play { player, sound } if *player == Player::Handle(handle) => {
                Some(sound)
            }
            _ => None,
        })
    }

    /// Queue `request`. A change to a sound still to be started is made to
    /// what was asked for, so it holds from the first sample.
    fn push(&mut self, request: AudioRequest) {
        match request {
            AudioRequest::SetVolume { handle, volume } => match self.asked(handle) {
                Some(sound) => sound.volume = volume,
                None => self.queue.push(request),
            },
            AudioRequest::SetPitch { handle, pitch } => match self.asked(handle) {
                Some(sound) => sound.pitch = pitch,
                None => self.queue.push(request),
            },
            AudioRequest::SetBus {
                handle,
                bus: ref name,
            } => match self.asked(handle) {
                Some(sound) => sound.bus.clone_from(name),
                None => self.queue.push(request),
            },
            AudioRequest::SetParameter {
                player: Player::Handle(handle),
                ref name,
                ref value,
            } => match self.asked(handle) {
                Some(sound) => {
                    sound.parameters.insert(name.clone(), value.clone());
                }
                None => self.queue.push(request),
            },
            _ => self.queue.push(request),
        }
    }
}

/// What scripts want of the mixer now.
pub fn wanted(world: &World) -> Option<&Wanted> {
    requests_entity(world)
        .and_then(|entity| world.get::<AudioRequests>(entity))
        .map(|requests| &requests.wanted)
}

/// Change what scripts want of the mixer. A build without playback has none.
pub fn want(world: &mut World, change: impl FnOnce(&mut Wanted)) {
    if cfg!(not(feature = "playback")) {
        return;
    }
    with_requests(world, |requests| {
        change(&mut requests.wanted);
        requests.wants = true;
    });
}

/// What scripts want of the mixer, when it changed since it was last taken.
#[cfg(feature = "playback")]
pub(crate) fn take_wanted(world: &mut World) -> Option<Wanted> {
    let waiting = requests_entity(world)
        .and_then(|entity| world.get::<AudioRequests>(entity))
        .is_some_and(|requests| requests.wants);
    if !waiting {
        return None;
    }
    with_requests(world, |requests| {
        requests.wants = false;
        requests.wanted.clone()
    })
}

/// The players who talk now, and how loud each speaks, from 0 to 1: those the
/// player here may hear, and themselves.
pub fn talking(world: &World) -> impl Iterator<Item = (PlayerId, f32)> + '_ {
    let requests = requests_entity(world).and_then(|at| world.get::<AudioRequests>(at));
    let talking = requests.into_iter().flat_map(|requests| &requests.talking);
    talking.map(|(player, level)| (*player, *level))
}

#[cfg(feature = "playback")]
pub(crate) fn set_talking(world: &mut World, now: BTreeMap<PlayerId, f32>) {
    // Written only while somebody talks.
    if !now.is_empty() || talking(world).next().is_some() {
        with_requests(world, |requests| requests.talking = now);
    }
}

/// The names of the microphones the player here may choose from. A build
/// without playback has none.
pub fn microphones(world: &mut World) -> Vec<String> {
    #[cfg(feature = "playback")]
    let known = with_requests(world, |requests| requests.microphones.clone());
    #[cfg(feature = "playback")]
    return known.map(|known| known.names()).unwrap_or_default();
    #[cfg(not(feature = "playback"))]
    {
        let _ = world;
        Vec::new()
    }
}

/// The name of the microphone that listens to the player here; empty: none.
pub fn open_microphone(world: &World) -> &str {
    #[cfg(feature = "playback")]
    if let Some(at) = requests_entity(world) {
        let requests = world.get::<AudioRequests>(at);
        return requests.map_or("", |requests| &requests.microphone);
    }
    let _ = world;
    ""
}

#[cfg(feature = "playback")]
pub(crate) fn set_open_microphone(world: &mut World, name: String) {
    if open_microphone(world) != name {
        with_requests(world, |requests| requests.microphone = name);
    }
}

/// Queue `request` for the audio system. A build without playback takes only
/// what a component begins and ends, for the noise it makes.
pub fn request(world: &mut World, request: AudioRequest) {
    let is_noise = matches!(
        request,
        AudioRequest::Play {
            player: Player::Component(_),
            ..
        } | AudioRequest::Stop {
            player: Player::Component(_),
            ..
        }
    );
    if cfg!(not(feature = "playback")) && !is_noise {
        return;
    }
    with_requests(world, |requests| requests.push(request));
}

/// Play `sound` for a script: the handle it can be changed by until it ends.
/// 0, which names no sound, in a build without playback.
pub fn play(world: &mut World, sound: Sound) -> i64 {
    if cfg!(not(feature = "playback")) {
        return 0;
    }
    with_requests(world, |requests| {
        requests.last_handle += 1;
        let handle = requests.last_handle;
        requests.playing.insert(handle);
        requests.queue.push(AudioRequest::Play {
            player: Player::Handle(handle),
            sound,
        });
        handle
    })
    .unwrap_or_default()
}

/// Whether the sound of a handle has yet to end.
pub fn is_playing(world: &World, handle: i64) -> bool {
    requests_entity(world)
        .and_then(|entity| world.get::<AudioRequests>(entity))
        .is_some_and(|requests| requests.playing.contains(&handle))
}

/// Take every queued request.
pub fn take_requests(world: &mut World) -> Vec<AudioRequest> {
    // Written only when there is something to take.
    let waiting = requests_entity(world)
        .and_then(|entity| world.get::<AudioRequests>(entity))
        .is_some_and(|requests| !requests.queue.is_empty());
    if !waiting {
        return Vec::new();
    }
    with_requests(world, |requests| std::mem::take(&mut requests.queue)).unwrap_or_default()
}

/// The sounds of `handles` have ended.
#[cfg(feature = "playback")]
pub(crate) fn ended(world: &mut World, handles: &[i64]) {
    if !handles.is_empty() {
        with_requests(world, |requests| {
            for handle in handles {
                requests.playing.remove(handle);
            }
        });
    }
}

/// The world position of the object a component instance belongs to.
pub fn position_of(world: &World, instance: Entity) -> [f64; 3] {
    let owner = attachments::object_of(world, instance);
    pulsar_scene_model::hierarchy_transform::world_matrix_of(world, owner)
        .map(|matrix| matrix.w_axis.truncate().to_array())
        .unwrap_or_default()
}

/// The name of the object a component instance belongs to.
#[cfg(feature = "playback")]
pub(crate) fn name_of(world: &World, instance: Entity) -> Option<String> {
    let owner = attachments::object_of(world, instance);
    let name = world.get::<pulsar_scene_model::components::Name>(owner)?;
    Some(name.0.clone())
}

impl AudioSourceComponent {
    pub fn sound(&self, world: &World, instance: Entity) -> Sound {
        Sound {
            bus: self.bus.0.clone(),
            asset: self.sound_asset.0.clone().into(),
            channel: self.source_channel.0,
            volume: self.volume,
            pitch: self.pitch,
            parameters: Parameters::new(),
            on: Time::Now,
            priority: self.priority,
            looping: self.looping,
            fade_in: 0.0,
            place: Place::Point {
                position: position_of(world, instance),
                min_distance: self.min_distance,
                max_distance: self.max_distance,
                ignores_walls: self.ignores_walls,
            },
        }
    }
}

impl AmbientSoundComponent {
    pub fn sound(&self, world: &World, instance: Entity) -> Sound {
        Sound {
            bus: self.bus.0.clone(),
            asset: self.sound_asset.0.clone().into(),
            channel: 0,
            volume: self.volume,
            pitch: 1.0,
            parameters: Parameters::new(),
            on: Time::Now,
            priority: self.priority,
            looping: true,
            fade_in: self.fade_in,
            place: Place::Zone {
                position: position_of(world, instance),
                radius: self.radius,
                fade: self.zone_fade,
            },
        }
    }
}

impl SoundEffectComponent {
    pub fn sound(&self, _world: &World, _instance: Entity) -> Sound {
        Sound {
            bus: self.bus.0.clone(),
            asset: self.sound_asset.0.clone().into(),
            channel: 0,
            volume: self.volume,
            pitch: self.pitch,
            parameters: Parameters::new(),
            on: Time::Now,
            priority: self.priority,
            looping: false,
            fade_in: 0.0,
            place: Place::Screen,
        }
    }
}

impl MusicComponent {
    pub fn sound(&self, _world: &World, _instance: Entity) -> Sound {
        Sound {
            bus: self.bus.0.clone(),
            asset: self.sound_asset.0.clone().into(),
            channel: 0,
            volume: self.volume,
            pitch: self.pitch,
            parameters: Parameters::new(),
            on: Time::Now,
            priority: self.priority,
            looping: true,
            fade_in: self.fade_in,
            place: Place::Screen,
        }
    }
}

// ── Script methods ──────────────────────────────────────────────────────────

fn tell(world: &mut World, instance: Entity, name: &str, value: Value) {
    let told = AudioRequest::SetParameter {
        player: Player::Component(instance),
        name: key(name),
        value,
    };
    request(world, told);
}

/// Remember whether a source that starts with the game was stopped. Its object
/// may leave a level that streams and come back, or be loaded from a save, and
/// each is a start like any other.
fn set_stopped(world: &mut World, instance: Entity, is_stopped: bool) {
    // Written only when it changes, so that nothing counts as changed by play
    // that is not.
    if let Some(mut source) = world.get_mut::<AudioSourceComponent>(instance) {
        let is_stopped = is_stopped && source.play_on_start;
        if source.is_stopped != is_stopped {
            source.is_stopped = is_stopped;
        }
    }
    if let Some(mut zone) = world.get_mut::<AmbientSoundComponent>(instance) {
        let is_stopped = is_stopped && zone.play_on_start;
        if zone.is_stopped != is_stopped {
            zone.is_stopped = is_stopped;
        }
    }
}

/// Whether a script stopped the source or zone and has not played it since.
pub(crate) fn is_stopped(world: &World, instance: Entity) -> bool {
    let source = world.get::<AudioSourceComponent>(instance);
    let zone = world.get::<AmbientSoundComponent>(instance);
    source.is_some_and(|source| source.is_stopped) || zone.is_some_and(|zone| zone.is_stopped)
}

macro_rules! sound_methods {
    ($component:ident, $name:expr) => {
        sound_methods!($component, $name, |_: &$component| 0.0);
    };
    ($component:ident, $name:expr, $fade_out:expr) => {
        #[pulsar_scenedb::component_methods]
        impl $component {
            /// Play this component's sound from the start.
            #[world_method(category = "Audio")]
            pub fn play(world: &mut World, entity: Entity) -> Result<(), String> {
                let component = world
                    .get::<$component>(entity)
                    .ok_or_else(|| format!("{} is missing", $name))?;
                if !component.enabled {
                    return Ok(());
                }
                if component.sound_asset.is_empty() {
                    return Err(format!("{} has no sound_asset", $name));
                }
                let sound = component.sound(world, entity);
                set_stopped(world, entity, false);
                request(
                    world,
                    AudioRequest::Play {
                        player: Player::Component(entity),
                        sound,
                    },
                );
                Ok(())
            }

            /// Tell the sound graph or music of this component a number, by
            /// the name of its parameter, for what it plays now and later.
            #[world_method(category = "Audio")]
            fn set_parameter(
                world: &mut World,
                entity: Entity,
                name: String,
                value: f64,
            ) -> Result<(), String> {
                tell(world, entity, &name, Value::Number(value as f32));
                Ok(())
            }

            /// Tell the sound graph or music of this component a text, such
            /// as what something is made of, by the name of its parameter,
            /// for what it plays now and later.
            #[world_method(category = "Audio")]
            fn set_text_parameter(
                world: &mut World,
                entity: Entity,
                name: String,
                value: String,
            ) -> Result<(), String> {
                tell(world, entity, &name, Value::Text(value));
                Ok(())
            }

            /// Stop what this component is playing. An Audio Source or an
            /// Ambient Sound that starts with the game then stays silent until
            /// it is played, also when the game is loaded or its object is
            /// disabled and enabled.
            #[world_method(category = "Audio")]
            pub fn stop(world: &mut World, entity: Entity) -> Result<(), String> {
                let fade = world.get::<$component>(entity).map_or(0.0, $fade_out);
                let player = Player::Component(entity);
                request(world, AudioRequest::Stop { player, fade });
                set_stopped(world, entity, true);
                Ok(())
            }
        }
    };
}

sound_methods!(AudioSourceComponent, AUDIO_SOURCE_CLASS_NAME);
#[pulsar_scenedb::component_methods]
impl AudioSourceComponent {
    /// Play another channel of the sound file, from 1 on, or all of them at
    /// 0. A sound that is playing goes on where it is.
    #[world_method(category = "Audio")]
    pub fn set_source_channel(
        world: &mut World,
        entity: Entity,
        channel: i64,
    ) -> Result<(), String> {
        let mut source = world
            .get_mut::<AudioSourceComponent>(entity)
            .ok_or_else(|| format!("{AUDIO_SOURCE_CLASS_NAME} is missing"))?;
        source.source_channel = SourceChannel(channel.clamp(0, i64::from(u32::MAX)) as u32);
        Ok(())
    }
}
sound_methods!(AmbientSoundComponent, AMBIENT_SOUND_CLASS_NAME);
sound_methods!(SoundEffectComponent, SOUND_EFFECT_CLASS_NAME);
sound_methods!(MusicComponent, MUSIC_CLASS_NAME, |music| music.fade_out);
#[pulsar_scenedb::component_methods]
impl MusicComponent {
    /// Go to a section of the music, by its name, when the music next changes
    /// from one to another, and stay with what follows it. An empty name
    /// leaves it to the music's parameters again.
    #[world_method(category = "Audio")]
    pub fn go_to_section(world: &mut World, entity: Entity, name: String) -> Result<(), String> {
        tell(world, entity, music::SECTION, Value::Text(name));
        Ok(())
    }
}

// ── Events ──────────────────────────────────────────────────────────────────

macro_rules! music_event {
    ($(#[$doc:meta])* $id:ident = $name:literal, [$($field:literal: $kind:ident),*]) => {
        $(#[$doc])*
        pub const $id: &str = $name;
        pulsar_world_registry::inventory::submit! {
            pulsar_world_registry::ComponentEventRegistration {
                class_name: MUSIC_CLASS_NAME,
                descriptor: || EventDescriptor::dynamic($id, [$(($field, FieldType::$kind)),*]),
                declaration: || EventDecl {
                    name: $id.to_owned(),
                    fields: vec![$(EventField::new($field, script_type(FieldType::$kind))),*],
                },
            }
        }
    };
}

fn script_type(field: FieldType) -> Type {
    match field {
        FieldType::Str => Type::Str,
        _ => Type::Int,
    }
}

music_event! {
    /// Each beat of a Music component's piece: which of its bar it is, and
    /// which bar of its section, both from 1 on.
    BEAT = "MusicComponent.beat", ["beat": I64, "bar": I64]
}
music_event! {
    /// The first beat of each bar.
    BAR = "MusicComponent.bar", ["bar": I64, "section": Str]
}
music_event! {
    /// Another section begins.
    SECTION_BEGAN = "MusicComponent.section", ["section": Str]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_outlives_the_object_that_made_it() {
        let mut world = World::new();
        let coin = world.spawn();
        world.insert(
            coin,
            SoundEffectComponent {
                sound_asset: "assets/audio/coin.wav".into(),
                ..SoundEffectComponent::default()
            },
        );
        SoundEffectComponent::play(&mut world, coin).unwrap();
        world.despawn(coin);

        let taken = take_requests(&mut world);
        assert!(
            matches!(&taken[..], [AudioRequest::Play { sound, .. }]
                if sound.asset == "assets/audio/coin.wav".into() && sound.place == Place::Screen),
            "{taken:?}"
        );
        assert!(take_requests(&mut world).is_empty());
    }

    #[test]
    fn a_save_says_that_a_loop_was_stopped_until_it_is_played() {
        fn saved<T: pulsar_scenedb::Component + Serialize>(
            world: &World,
            instance: Entity,
        ) -> serde_json::Value {
            serde_json::to_value(world.get::<T>(instance).unwrap()).unwrap()
        }

        let mut world = World::new();
        let (radio, wind) = (world.spawn(), world.spawn());
        let source = AudioSourceComponent {
            sound_asset: "song.ogg".into(),
            ..AudioSourceComponent::default()
        };
        let zone = AmbientSoundComponent {
            sound_asset: "wind.ogg".into(),
            ..AmbientSoundComponent::default()
        };
        world.insert(radio, source);
        world.insert(wind, zone);
        let states = |world: &World| {
            [
                saved::<AudioSourceComponent>(world, radio),
                saved::<AmbientSoundComponent>(world, wind),
            ]
        };
        let authored = states(&world);
        for state in &authored {
            assert!(state.get("is_stopped").is_none(), "{state}");
        }

        AudioSourceComponent::stop(&mut world, radio).unwrap();
        AmbientSoundComponent::stop(&mut world, wind).unwrap();
        for state in states(&world) {
            assert_eq!(state["is_stopped"], true);
            assert_eq!(state["play_on_start"], true, "as its author set it");
        }

        AudioSourceComponent::play(&mut world, radio).unwrap();
        AmbientSoundComponent::play(&mut world, wind).unwrap();
        assert_eq!(states(&world), authored, "play left nothing to save");

        // Of a level or a save from before there was such a state.
        let [source, _] = authored;
        let source: AudioSourceComponent = serde_json::from_value(source).unwrap();
        assert!(!source.is_stopped);
    }

    #[test]
    fn a_stop_leaves_a_source_alone_that_waits_for_a_script() {
        let mut world = World::new();
        let bell = world.spawn();
        let source = AudioSourceComponent {
            play_on_start: false,
            ..AudioSourceComponent::default()
        };
        world.insert(bell, source);
        AudioSourceComponent::stop(&mut world, bell).unwrap();
        assert!(!is_stopped(&world, bell));
    }

    #[cfg(feature = "playback")]
    #[test]
    fn a_change_to_a_sound_still_to_be_started_is_part_of_it() {
        let mut world = World::new();
        let sound = SoundEffectComponent::default().sound(&world, Entity::DANGLING);
        let handle = play(&mut world, sound);
        assert!(is_playing(&world, handle) && !is_playing(&world, handle + 1));
        let volume = 0.25;
        request(&mut world, AudioRequest::SetVolume { handle, volume });
        let taken = take_requests(&mut world);
        assert!(
            matches!(&taken[..], [AudioRequest::Play { sound, .. }] if sound.volume == 0.25),
            "{taken:?}"
        );
        request(&mut world, AudioRequest::SetVolume { handle, volume });
        assert_eq!(take_requests(&mut world).len(), 1);
        ended(&mut world, &[handle]);
        assert!(!is_playing(&world, handle));
    }

    #[test]
    fn playing_nothing_is_an_error_and_a_disabled_source_is_quiet() {
        let mut world = World::new();
        let e = world.spawn();
        world.insert(e, SoundEffectComponent::default());
        assert!(SoundEffectComponent::play(&mut world, e).is_err());
        world.insert(
            e,
            SoundEffectComponent {
                enabled: false,
                ..SoundEffectComponent::default()
            },
        );
        SoundEffectComponent::play(&mut world, e).unwrap();
        assert!(take_requests(&mut world).is_empty());
    }
}
