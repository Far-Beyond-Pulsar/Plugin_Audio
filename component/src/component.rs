//! The three kinds of sound source, and their script methods.
//!
//! - [`AudioSourceComponent`]: a sound at its object, heard from the view.
//! - [`AmbientSoundComponent`]: a bed that plays everywhere, or in a zone.
//! - [`SoundEffectComponent`]: a sound with no place in the world (an
//!   interface or pickup sound).
//!
//! A script's `play` and `stop` do not touch a device: they queue an
//! [`AudioRequest`] in the world, which the audio system takes on the next
//! tick. A request carries everything it needs, so a sound asked for by an
//! object that is destroyed in the same script still plays.

use engine_class_derive::{engine_class, world_component};
use pulsar_scene_model::attachments;
use pulsar_scenedb::{Entity, World};

use crate::settings::Bus;

/// The class names scripts and level files use.
pub const AUDIO_SOURCE_CLASS_NAME: &str = "AudioSourceComponent";
pub const AMBIENT_SOUND_CLASS_NAME: &str = "AmbientSoundComponent";
pub const SOUND_EFFECT_CLASS_NAME: &str = "SoundEffectComponent";

pulsar_world_registry::asset_path_type! {
    /// A sound file, project-relative. The formats the audio thread decodes.
    pub SoundAssetPath, empty = "No sound", extensions = ["wav", "ogg", "mp3", "flac"]
}

/// A sound at its object's position: quieter with distance and placed left or
/// right of the view.
#[engine_class(category = "Audio", clone, debug, serialize, deserialize)]
#[category("Sound", category_color = "#3AA7D9")]
#[category("Falloff", category_color = "#3AA7D9")]
#[serde(default)]
pub struct AudioSourceComponent {
    #[property(category = "Sound")]
    pub enabled: bool,
    /// The sound file (.wav, .ogg, .mp3 or .flac), project-relative.
    #[property(category = "Sound")]
    pub sound_asset: SoundAssetPath,
    #[property(min = 0.0, max = 4.0, step = 0.05, category = "Sound")]
    pub volume: f32,
    /// Playback speed and pitch: 2 is an octave up and half as long.
    #[property(min = 0.05, max = 4.0, step = 0.05, category = "Sound")]
    pub pitch: f32,
    #[property(category = "Sound")]
    pub looping: bool,
    /// Start when the game starts.
    #[property(category = "Sound")]
    pub play_on_start: bool,
    /// Full volume within this distance (metres).
    #[property(min = 0.01, max = 10000.0, step = 0.1, category = "Falloff")]
    pub min_distance: f32,
    /// Silent from this distance on (metres).
    #[property(min = 0.02, max = 100000.0, step = 0.5, category = "Falloff")]
    pub max_distance: f32,
}

impl Default for AudioSourceComponent {
    fn default() -> Self {
        Self {
            enabled: true,
            sound_asset: SoundAssetPath::default(),
            volume: 1.0,
            pitch: 1.0,
            looping: true,
            play_on_start: true,
            min_distance: 2.0,
            max_distance: 30.0,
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
    /// The sound file (.wav, .ogg, .mp3 or .flac), project-relative.
    #[property(category = "Sound")]
    pub sound_asset: SoundAssetPath,
    #[property(min = 0.0, max = 4.0, step = 0.05, category = "Sound")]
    pub volume: f32,
    /// Start when the game starts.
    #[property(category = "Sound")]
    pub play_on_start: bool,
    /// Seconds to fade in.
    #[property(min = 0.0, max = 60.0, step = 0.1, category = "Sound")]
    pub fade_in: f32,
    /// Heard in full within this distance of the object; 0 is everywhere.
    #[property(min = 0.0, max = 100000.0, step = 1.0, category = "Zone")]
    pub radius: f32,
    /// Distance past the radius over which the bed fades to silence.
    #[property(min = 0.01, max = 10000.0, step = 0.5, category = "Zone")]
    pub zone_fade: f32,
}

impl Default for AmbientSoundComponent {
    fn default() -> Self {
        Self {
            enabled: true,
            sound_asset: SoundAssetPath::default(),
            volume: 0.5,
            play_on_start: true,
            fade_in: 2.0,
            radius: 0.0,
            zone_fade: 8.0,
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
    /// The sound file (.wav, .ogg, .mp3 or .flac), project-relative.
    #[property(category = "Sound")]
    pub sound_asset: SoundAssetPath,
    #[property(min = 0.0, max = 4.0, step = 0.05, category = "Sound")]
    pub volume: f32,
    #[property(min = 0.05, max = 4.0, step = 0.05, category = "Sound")]
    pub pitch: f32,
}

impl Default for SoundEffectComponent {
    fn default() -> Self {
        Self {
            enabled: true,
            sound_asset: SoundAssetPath::default(),
            volume: 1.0,
            pitch: 1.0,
        }
    }
}

#[world_component]
impl AudioSourceComponent {}
#[world_component]
impl AmbientSoundComponent {}
#[world_component]
impl SoundEffectComponent {}

// ── Requests ────────────────────────────────────────────────────────────────

/// What a script asked for, taken by the audio system on the next tick.
#[derive(Clone, Debug, PartialEq)]
pub enum AudioRequest {
    /// Start the sound of the component instance.
    Play { instance: Entity, sound: Sound },
    /// Stop what the component instance is playing.
    Stop { instance: Entity },
}

/// A sound as it was when it was asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Sound {
    pub asset: String,
    pub volume: f32,
    pub pitch: f32,
    pub looping: bool,
    pub fade_in: f32,
    pub place: Place,
    /// Which of the project's volumes it plays at.
    pub bus: Bus,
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
pub struct AudioRequests(pub Vec<AudioRequest>);

/// Queue `request` for the audio system. A build without playback has none:
/// nothing would ever take the request.
pub fn request(world: &mut World, request: AudioRequest) {
    if cfg!(not(feature = "playback")) {
        return;
    }
    let queue = world.query::<&AudioRequests>().next().map(|(e, _)| e);
    let queue = queue.unwrap_or_else(|| {
        let entity = world.spawn();
        world.insert(entity, AudioRequests::default());
        entity
    });
    if let Some(mut requests) = world.get_mut::<AudioRequests>(queue) {
        requests.0.push(request);
    }
}

/// Take every queued request.
pub fn take_requests(world: &mut World) -> Vec<AudioRequest> {
    let queue = world
        .query::<&AudioRequests>()
        .find(|(_, requests)| !requests.0.is_empty())
        .map(|(e, _)| e);
    queue
        .and_then(|queue| {
            world
                .get_mut::<AudioRequests>(queue)
                .map(|mut requests| std::mem::take(&mut requests.0))
        })
        .unwrap_or_default()
}

/// The world position of the object a component instance belongs to.
pub fn position_of(world: &World, instance: Entity) -> [f64; 3] {
    let owner = attachments::object_of(world, instance);
    pulsar_scene_model::hierarchy_transform::world_matrix_of(world, owner)
        .map(|matrix| matrix.w_axis.truncate().to_array())
        .unwrap_or_default()
}

impl AudioSourceComponent {
    pub fn sound(&self, world: &World, instance: Entity) -> Sound {
        Sound {
            bus: Bus::Source,
            asset: self.sound_asset.0.clone(),
            volume: self.volume,
            pitch: self.pitch,
            looping: self.looping,
            fade_in: 0.0,
            place: Place::Point {
                position: position_of(world, instance),
                min_distance: self.min_distance,
                max_distance: self.max_distance,
            },
        }
    }
}

impl AmbientSoundComponent {
    pub fn sound(&self, world: &World, instance: Entity) -> Sound {
        Sound {
            bus: Bus::Ambient,
            asset: self.sound_asset.0.clone(),
            volume: self.volume,
            pitch: 1.0,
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
            bus: Bus::Effect,
            asset: self.sound_asset.0.clone(),
            volume: self.volume,
            pitch: self.pitch,
            looping: false,
            fade_in: 0.0,
            place: Place::Screen,
        }
    }
}

// ── Script methods ──────────────────────────────────────────────────────────

macro_rules! sound_methods {
    ($component:ident, $name:expr) => {
        #[pulsar_scenedb::component_methods]
        impl $component {
            /// Play this component's sound from the start.
            #[world_method(category = "Audio")]
            fn play(world: &mut World, entity: Entity) -> Result<(), String> {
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
                request(
                    world,
                    AudioRequest::Play {
                        instance: entity,
                        sound,
                    },
                );
                Ok(())
            }

            /// Stop what this component is playing.
            #[world_method(category = "Audio")]
            fn stop(world: &mut World, entity: Entity) -> Result<(), String> {
                request(world, AudioRequest::Stop { instance: entity });
                Ok(())
            }
        }
    };
}

sound_methods!(AudioSourceComponent, AUDIO_SOURCE_CLASS_NAME);
sound_methods!(AmbientSoundComponent, AMBIENT_SOUND_CLASS_NAME);
sound_methods!(SoundEffectComponent, SOUND_EFFECT_CLASS_NAME);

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
                if sound.asset == "assets/audio/coin.wav" && sound.place == Place::Screen),
            "{taken:?}"
        );
        assert!(take_requests(&mut world).is_empty());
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
