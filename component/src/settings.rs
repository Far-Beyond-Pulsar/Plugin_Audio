//! The project's audio settings (`project.audio`): the volumes every sound is
//! mixed at, how many play at once, how loudness falls off with distance and
//! how much decoded sound is kept. A playing session takes a change on its
//! next tick.
//!
//! What a sound is (its file, volume, pitch, distances) stays on its
//! component.

use engine_state::settings::{
    ConfigManager, ConfigValue, DropdownOption, FieldType, NS_PROJECT, NamespaceSchema,
    SchemaEntry, Validator,
};

/// The project settings owner.
pub const OWNER: &str = "audio";

/// Which kind of source a sound comes from, each with its own volume.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Bus {
    /// A positional `AudioSourceComponent`.
    #[default]
    Source,
    /// An `AmbientSoundComponent`'s bed or zone.
    Ambient,
    /// A placeless `SoundEffectComponent`.
    Effect,
}

/// How a positional source's loudness falls between its two distances.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Falloff {
    /// As one over the distance: half as near is 6 dB louder.
    #[default]
    Inverse,
    /// As one over the distance squared: quieter sooner.
    InverseSquare,
    /// Evenly from full to silent.
    Linear,
}

impl Falloff {
    const ALL: [(Self, &'static str, &'static str); 3] = [
        (Self::Inverse, "inverse", "Inverse distance (realistic)"),
        (
            Self::InverseSquare,
            "inverse_square",
            "Inverse square (tighter)",
        ),
        (Self::Linear, "linear", "Linear (even)"),
    ];
}

/// How a session's sounds are mixed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioConfig {
    /// Every sound's volume, times its own and its bus's.
    pub master_volume: f32,
    pub source_volume: f32,
    pub ambient_volume: f32,
    pub effect_volume: f32,
    /// Most sounds mixed at once: the loudest. The others play on unheard.
    pub max_voices: usize,
    pub falloff: Falloff,
    /// Positional sources are placed left and right; off, they only fade
    /// with distance (mono output, or one-sided hearing).
    pub stereo_panning: bool,
    /// Decoded sounds kept for reuse, in bytes; sounds no voice plays are
    /// dropped first.
    pub clip_cache_bytes: usize,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            master_volume: 1.0,
            source_volume: 1.0,
            ambient_volume: 1.0,
            effect_volume: 1.0,
            max_voices: 64,
            falloff: Falloff::Inverse,
            stereo_panning: true,
            clip_cache_bytes: 256 << 20,
        }
    }
}

impl AudioConfig {
    /// The volume of sounds on `bus`: the master's times the bus's.
    pub fn volume(&self, bus: Bus) -> f32 {
        self.master_volume
            * match bus {
                Bus::Source => self.source_volume,
                Bus::Ambient => self.ambient_volume,
                Bus::Effect => self.effect_volume,
            }
    }

    /// The `project.audio` values in `config`, the default for any that is
    /// missing or of another type.
    pub fn from_config(config: &ConfigManager) -> Self {
        let defaults = Self::default();
        let get = |key: &str| config.get(NS_PROJECT, OWNER, key).ok();
        let level = |key: &str, default: f32| {
            get(key)
                .and_then(|v| v.as_float().ok())
                .map_or(default, |v| v.clamp(0.0, 1.0) as f32)
        };
        let int = |key: &str, default: usize| {
            get(key)
                .and_then(|v| v.as_int().ok())
                .map_or(default, |v| v.max(0) as usize)
        };
        Self {
            master_volume: level("master_volume", defaults.master_volume),
            source_volume: level("source_volume", defaults.source_volume),
            ambient_volume: level("ambient_volume", defaults.ambient_volume),
            effect_volume: level("effect_volume", defaults.effect_volume),
            max_voices: int("max_voices", defaults.max_voices).max(1),
            falloff: get("falloff")
                .and_then(|v| {
                    let text = v.as_str().ok()?.to_owned();
                    Falloff::ALL
                        .iter()
                        .find(|(_, value, _)| *value == text)
                        .map(|(falloff, _, _)| *falloff)
                })
                .unwrap_or(defaults.falloff),
            stereo_panning: get("stereo_panning")
                .and_then(|v| v.as_bool().ok())
                .unwrap_or(defaults.stereo_panning),
            clip_cache_bytes: int("clip_cache_mb", defaults.clip_cache_bytes >> 20)
                .saturating_mul(1 << 20),
        }
    }
}

fn volume(label: &str, description: &str) -> SchemaEntry {
    SchemaEntry::new(description, ConfigValue::Float(1.0))
        .label(label)
        .page("Volume")
        .field_type(FieldType::Slider {
            min: 0.0,
            max: 1.0,
            step: 0.05,
        })
        .validator(Validator::float_range(0.0, 1.0))
}

fn sizes(values: &[i64], text: impl Fn(i64) -> String) -> FieldType {
    FieldType::Dropdown {
        options: values
            .iter()
            .map(|&v| DropdownOption::new(text(v), v.to_string()))
            .collect(),
    }
}

/// Register the `project.audio` settings.
pub fn register(cfg: &'static ConfigManager) {
    let defaults = AudioConfig::default();
    let schema = NamespaceSchema::new("Audio", "How the game's sounds are mixed")
        .setting(
            "master_volume",
            volume("Master Volume", "Every sound's volume, times its own"),
        )
        .setting(
            "source_volume",
            volume("Audio Sources", "The volume of positional audio sources"),
        )
        .setting(
            "ambient_volume",
            volume("Ambience", "The volume of ambient beds and zones"),
        )
        .setting(
            "effect_volume",
            volume("Sound Effects", "The volume of sound effect components"),
        )
        .setting(
            "falloff",
            SchemaEntry::new(
                "How a positional source's loudness falls between its minimum and maximum \
                 distance",
                "inverse",
            )
            .label("Distance Falloff")
            .page("Spatial")
            .field_type(FieldType::Dropdown {
                options: Falloff::ALL
                    .iter()
                    .map(|(_, value, label)| DropdownOption::new(*label, *value))
                    .collect(),
            })
            .validator(Validator::string_one_of(
                Falloff::ALL.iter().map(|(_, value, _)| *value),
            )),
        )
        .setting(
            "stereo_panning",
            SchemaEntry::new(
                "Positional sources are heard to the left or right of the view. Off, both \
                 ears hear the same, fading only with distance",
                defaults.stereo_panning,
            )
            .label("Stereo Panning")
            .page("Spatial")
            .field_type(FieldType::Checkbox),
        )
        .setting(
            "max_voices",
            SchemaEntry::new(
                "Most sounds heard at once: the loudest, counting their priority. The others \
                 play on silently and are heard again when there is room",
                defaults.max_voices as i64,
            )
            .label("Sounds Heard at Once")
            .page("Limits")
            .field_type(sizes(&[16, 32, 64, 128, 256], |v| format!("{v} sounds")))
            .validator(Validator::int_range(1, 1024)),
        )
        .setting(
            "clip_cache_mb",
            SchemaEntry::new(
                "Memory for decoded short sounds kept for reuse; the longest unused are \
                 dropped first. Long sounds are decoded while they play",
                (defaults.clip_cache_bytes >> 20) as i64,
            )
            .label("Decoded Sound Cache")
            .page("Limits")
            .field_type(sizes(&[64, 128, 256, 512, 1024], |v| format!("{v} MiB")))
            .validator(Validator::int_range(16, 8192)),
        );
    let _ = cfg.register(NS_PROJECT, OWNER, schema);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> &'static ConfigManager {
        let config: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        register(config);
        config
    }

    #[test]
    fn the_schema_defaults_are_the_default_configuration() {
        assert_eq!(AudioConfig::from_config(config()), AudioConfig::default());
    }

    #[test]
    fn every_setting_reaches_the_configuration() {
        for (key, value) in [
            ("master_volume", ConfigValue::Float(0.5)),
            ("source_volume", ConfigValue::Float(0.5)),
            ("ambient_volume", ConfigValue::Float(0.5)),
            ("effect_volume", ConfigValue::Float(0.5)),
            ("falloff", ConfigValue::String("linear".into())),
            ("stereo_panning", ConfigValue::Bool(false)),
            ("max_voices", ConfigValue::Int(16)),
            ("clip_cache_mb", ConfigValue::Int(64)),
        ] {
            let config = config();
            config
                .owner_handle(NS_PROJECT, OWNER)
                .unwrap()
                .set(key, value)
                .unwrap();
            assert_ne!(
                AudioConfig::from_config(config),
                AudioConfig::default(),
                "`{key}` reaches nothing"
            );
        }
    }

    #[test]
    fn a_bus_plays_at_the_master_times_its_own_volume() {
        let mixed = AudioConfig {
            master_volume: 0.5,
            ambient_volume: 0.5,
            ..AudioConfig::default()
        };
        assert_eq!(mixed.volume(Bus::Ambient), 0.25);
        assert_eq!(mixed.volume(Bus::Source), 0.5);
    }
}
