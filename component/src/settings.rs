//! The project's audio settings (`project.audio`): its mixer, how many sounds
//! play at once, how loudness falls off with distance and how much decoded
//! sound is kept. A playing session takes a change on its next tick.
//!
//! What a sound is (its file, volume, pitch, distances) stays on its
//! component.

use engine_state::settings::{
    ConfigManager, DropdownOption, FieldType, NS_PROJECT, NamespaceSchema, SchemaEntry, Validator,
};

/// The project settings owner.
pub const OWNER: &str = "audio";
pub const MIXER: &str = "mixer";
const MICROPHONE_REASON: &str = "microphone_reason";
const THEY_HEAR_YOU: &str = "Other players hear what you say.";
const SPEAKER_LAYOUT: &str = "speaker_layout";
const CHANNEL_ORDER: &str = "channel_order";

/// The most sounds that can be heard off the surfaces near them. A server
/// has the settings and not the mixer, so the number is written here too.
const MOST_REFLECTED: usize = 16;
#[cfg(feature = "playback")]
const _: () = assert!(MOST_REFLECTED == quasar_audio::MOST_WITH_WALLS);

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

crate::mixer::name_type! {
    /// A way of listening, by its name ([`HeardOn::named`]). The editor
    /// offers those there are.
    HeardOnName
}

/// What the player listens with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeardOn {
    /// What the system says its output is; speakers where it does not say.
    /// One that places sounds itself does.
    #[default]
    Automatic,
    /// Two, or as many as the output has around the room, or above.
    Speakers,
    Headphones,
}

impl HeardOn {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::Automatic, "Automatic"),
        (Self::Speakers, "Speakers"),
        (Self::Headphones, "Headphones"),
    ];

    pub fn name(self) -> &'static str {
        Self::ALL[self as usize].1
    }

    /// The one called `name`, in capitals or not.
    pub fn named(name: &str) -> Option<Self> {
        let mut all = Self::ALL.iter();
        all.find(|(_, known)| known.eq_ignore_ascii_case(name.trim()))
            .map(|(heard_on, _)| *heard_on)
    }
}

/// The speakers the output is to be opened with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpeakerSetup {
    /// What the system's output is set to. On Linux, where that is stereo on
    /// any device, the most the device names speakers for.
    #[default]
    Automatic,
    Stereo,
    Quad,
    Surround51,
    Surround71,
}

impl SpeakerSetup {
    const ALL: [(Self, &'static str, &'static str); 5] = [
        (Self::Automatic, "automatic", "Automatic"),
        (Self::Stereo, "stereo", "Stereo"),
        (Self::Quad, "quad", "Four speakers"),
        (Self::Surround51, "5.1", "5.1"),
        (Self::Surround71, "7.1", "7.1"),
    ];

    /// How many channels it needs; `None` for [`Automatic`](Self::Automatic).
    pub fn channels(self) -> Option<usize> {
        match self {
            Self::Automatic => None,
            Self::Stereo => Some(2),
            Self::Quad => Some(4),
            Self::Surround51 => Some(6),
            Self::Surround71 => Some(8),
        }
    }
}

/// How a session's sounds are mixed.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioConfig {
    /// The project's `.mixer` file; empty: the default one.
    pub mixer: String,
    /// Most sounds mixed at once: the loudest. The others play on unheard.
    pub max_voices: usize,
    pub falloff: Falloff,
    /// What sounds are placed for, until a script says otherwise.
    pub heard_on: HeardOn,
    /// The speakers to open the output with.
    pub speaker_layout: SpeakerSetup,
    /// Which speaker each channel of the output is, by name and in the
    /// device's order; empty: what the system says.
    pub channel_order: String,
    /// Positional sources are heard from where they are; off, they only fade
    /// with distance (mono output, or one-sided hearing).
    pub stereo_panning: bool,
    /// How much moving sources and listeners shift the pitch of positional
    /// sounds: 0, as it starts, not at all, 1 as they would in air.
    pub doppler: f32,
    /// Sounds go around walls and are duller through them.
    pub walls: bool,
    /// How much of the place they are in is heard: 1 is as it would be.
    pub reverb: f32,
    /// How loud the thunder of the weather's lightning is: 1 is as it would be.
    pub thunder: f32,
    /// The most sounds whose nearest walls are heard one by one: the loudest.
    pub reflections: usize,
    /// Take the noise out of what players say, and make them all as loud.
    pub clean_voices: bool,
    /// Decoded sounds kept for reuse, in bytes; sounds no voice plays are
    /// dropped first.
    pub clip_cache_bytes: usize,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            mixer: String::new(),
            max_voices: 64,
            falloff: Falloff::Inverse,
            heard_on: HeardOn::Automatic,
            speaker_layout: SpeakerSetup::Automatic,
            channel_order: String::new(),
            stereo_panning: true,
            doppler: 0.0,
            walls: true,
            reverb: 1.0,
            thunder: 1.0,
            reflections: 8,
            clean_voices: true,
            clip_cache_bytes: 256 << 20,
        }
    }
}

impl AudioConfig {
    /// The `project.audio` values in `config`, the default for any that is
    /// missing or of another type.
    pub fn from_config(config: &ConfigManager) -> Self {
        let defaults = Self::default();
        let get = |key: &str| config.get(NS_PROJECT, OWNER, key).ok();
        let int = |key: &str, default: usize| {
            get(key)
                .and_then(|v| v.as_int().ok())
                .map_or(default, |v| v.max(0) as usize)
        };
        Self {
            mixer: get(MIXER)
                .and_then(|v| v.as_str().ok().map(|path| path.trim().to_owned()))
                .unwrap_or_default(),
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
            heard_on: get("heard_on")
                .and_then(|v| HeardOn::named(v.as_str().ok()?))
                .unwrap_or(defaults.heard_on),
            speaker_layout: get(SPEAKER_LAYOUT)
                .and_then(|v| {
                    let text = v.as_str().ok()?.to_owned();
                    SpeakerSetup::ALL
                        .iter()
                        .find(|(_, value, _)| *value == text)
                        .map(|(setup, _, _)| *setup)
                })
                .unwrap_or(defaults.speaker_layout),
            channel_order: get(CHANNEL_ORDER)
                .and_then(|v| v.as_str().ok().map(|order| order.trim().to_owned()))
                .unwrap_or_default(),
            stereo_panning: get("stereo_panning")
                .and_then(|v| v.as_bool().ok())
                .unwrap_or(defaults.stereo_panning),
            doppler: get("doppler")
                .and_then(|v| v.as_float().ok())
                .map_or(defaults.doppler, |v| v.clamp(0.0, 4.0) as f32),
            walls: get("walls")
                .and_then(|v| v.as_bool().ok())
                .unwrap_or(defaults.walls),
            reverb: get("reverb")
                .and_then(|v| v.as_float().ok())
                .map_or(defaults.reverb, |v| v.clamp(0.0, 2.0) as f32),
            thunder: get("thunder")
                .and_then(|v| v.as_float().ok())
                .map_or(defaults.thunder, |v| v.clamp(0.0, 2.0) as f32),
            reflections: int("reflections", defaults.reflections).min(MOST_REFLECTED),
            clean_voices: get("clean_voices")
                .and_then(|v| v.as_bool().ok())
                .unwrap_or(defaults.clean_voices),
            clip_cache_bytes: int("clip_cache_mb", defaults.clip_cache_bytes >> 20)
                .saturating_mul(1 << 20),
        }
    }
}

/// Why players are asked for their microphone, as they are told.
pub fn microphone_reason() -> String {
    let own = engine_state::settings::global_config().get(NS_PROJECT, OWNER, MICROPHONE_REASON);
    let own = own
        .ok()
        .and_then(|own| own.as_str().ok().map(str::to_owned));
    let own = own.filter(|own| !own.trim().is_empty());
    own.unwrap_or_else(|| THEY_HEAR_YOU.to_owned())
}

/// Play the project through the mixer file at `path`, project-relative.
pub fn choose_mixer(config: &ConfigManager, path: &str) -> Result<(), String> {
    config
        .owner_handle(NS_PROJECT, OWNER)
        .ok_or("the audio settings are not registered")?
        .set(MIXER, path)
        .map_err(|error| error.to_string())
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
            MIXER,
            SchemaEntry::new(
                "The .mixer file with the game's buses, saved mixes and ducking, \
                 project-relative. Empty: the engine's default mixer. The Audio Mixer window \
                 edits it",
                "",
            )
            .label("Mixer")
            .page("Mixer")
            .field_type(FieldType::PathSelector { directory: false }),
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
            "heard_on",
            SchemaEntry::new(
                "On headphones, positional sources are heard all around: behind, above and below \
                 too. Speakers are two, or as many as the system has around the room (4, 5.1 or \
                 7.1). Automatic goes by what the system says is plugged in, which Windows, \
                 Android and iPhones do, and lets Windows place the sounds when the player \
                 turned on Dolby Atmos, DTS:X or Windows Sonic there; elsewhere it means two \
                 speakers. Set Listening On lets a player choose",
                defaults.heard_on.name(),
            )
            .label("Listening On")
            .page("Spatial")
            .field_type(FieldType::Dropdown {
                options: HeardOn::ALL
                    .iter()
                    .map(|(_, name)| DropdownOption::new(*name, *name))
                    .collect(),
            })
            .validator(Validator::string_one_of(
                HeardOn::ALL.iter().map(|(_, name)| *name),
            )),
        )
        .setting(
            SPEAKER_LAYOUT,
            SchemaEntry::new(
                "The speakers the output is opened with. Automatic takes what the system's \
                 output is set to; on Linux, which opens stereo, it takes 7.1, 5.1 or four \
                 where the device names those speakers. Choose one where that is wrong, such \
                 as for a sound server that names none, or a sound card with more outputs than \
                 speakers. One the device does not take is passed over. Headphones and an output \
                 that places sounds itself do without",
                "automatic",
            )
            .label("Speaker Layout")
            .page("Output")
            .field_type(FieldType::Dropdown {
                options: SpeakerSetup::ALL
                    .iter()
                    .map(|(_, value, label)| DropdownOption::new(*label, *value))
                    .collect(),
            })
            .validator(Validator::string_one_of(
                SpeakerSetup::ALL.iter().map(|(_, value, _)| *value),
            )),
        )
        .setting(
            CHANNEL_ORDER,
            SchemaEntry::new(
                "Only where sounds come from the wrong speakers (the Audio Mixer's speaker \
                 test tells): which speaker each channel of the output is, in the output's \
                 order. FL FR (front), FC (centre), LFE (bass), RL RR (back), SL SR (sides), \
                 for example FL FR RL RR FC LFE. Every speaker of the layout once, or it is \
                 passed over. Empty: what the system says. It applies to everyone who plays \
                 the game",
                "",
            )
            .label("Channel Order")
            .page("Output")
            .field_type(FieldType::TextInput {
                placeholder: Some("FL FR RL RR FC LFE".to_owned()),
                multiline: false,
            }),
        )
        .setting(
            "stereo_panning",
            SchemaEntry::new(
                "Positional sources are heard from where they are around the view. Off, both \
                 ears hear the same, fading only with distance",
                defaults.stereo_panning,
            )
            .label("Stereo Panning")
            .page("Spatial")
            .field_type(FieldType::Checkbox),
        )
        .setting(
            "doppler",
            SchemaEntry::new(
                "How much moving shifts the pitch of positional sounds, higher as they near the \
                 view and lower as they leave. 1 is as it would be, 0 is not at all",
                f64::from(defaults.doppler),
            )
            .label("Doppler")
            .page("Spatial")
            .field_type(FieldType::Slider {
                min: 0.0,
                max: 4.0,
                step: 0.1,
            })
            .validator(Validator::float_range(0.0, 4.0)),
        )
        .setting(
            "walls",
            SchemaEntry::new(
                "Positional sources are heard through doorways and around corners, duller and \
                 from where the sound comes in, and only weakly through walls. Off, walls let \
                 everything through. A source can be left out on its own",
                defaults.walls,
            )
            .label("Walls Block Sound")
            .page("Spatial")
            .field_type(FieldType::Checkbox),
        )
        .setting(
            "reverb",
            SchemaEntry::new(
                "How much positional sources echo in the place the view is in. Its size, its \
                 walls and its openings say for how long. 1 is natural, 0 is none",
                f64::from(defaults.reverb),
            )
            .label("Reverb")
            .page("Spatial")
            .field_type(FieldType::Slider {
                min: 0.0,
                max: 2.0,
                step: 0.05,
            })
            .validator(Validator::float_range(0.0, 2.0)),
        )
        .setting(
            "thunder",
            SchemaEntry::new(
                "How loud the thunder of the weather's lightning is. It arrives later, lower and \
                 quieter the farther away the lightning is. 1 is natural, 0 is none",
                f64::from(defaults.thunder),
            )
            .label("Thunder")
            .page("Spatial")
            .field_type(FieldType::Slider {
                min: 0.0,
                max: 2.0,
                step: 0.05,
            })
            .validator(Validator::float_range(0.0, 2.0)),
        )
        .setting(
            "reflections",
            SchemaEntry::new(
                "The loudest positional sources are also heard from the walls, floor and ceiling \
                 next to them, each a moment later and from its own side, so one hears how close \
                 a wall is. This is how many of them. The rest only have the reverb, which sets \
                 how loud these are too",
                defaults.reflections as i64,
            )
            .label("Sounds with Reflections")
            .page("Spatial")
            .field_type(sizes(&[0, 4, 8, 16], |v| match v {
                0 => "None".to_owned(),
                v => format!("{v} sounds"),
            }))
            .validator(Validator::int_range(0, MOST_REFLECTED as i64)),
        )
        .setting(
            "clean_voices",
            SchemaEntry::new(
                "Take the noise of fans, streets and keys out of what players say, and make quiet \
                 microphones and loud ones the same loudness. The echo of the game's own sound is \
                 always taken out, except on headphones",
                defaults.clean_voices,
            )
            .label("Clean Up Voices")
            .page("Voice Chat")
            .field_type(FieldType::Checkbox),
        )
        .setting(
            MICROPHONE_REASON,
            SchemaEntry::new(
                "What players read when their iPhone or Mac asks them whether the game may use \
                 their microphone. Only a game with a Voice Chat component asks",
                THEY_HEAR_YOU,
            )
            .label("Reason to Ask for the Microphone")
            .page("Voice Chat")
            .field_type(FieldType::TextInput {
                placeholder: Some(THEY_HEAR_YOU.to_owned()),
                multiline: false,
            }),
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
    use engine_state::settings::ConfigValue;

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
    fn a_way_of_listening_is_known_by_its_name() {
        for (heard_on, name) in HeardOn::ALL {
            assert_eq!(heard_on.name(), name);
            assert_eq!(
                HeardOn::named(&format!(" {} ", name.to_lowercase())),
                Some(heard_on)
            );
        }
        assert_eq!(HeardOn::named("a tin can"), None);
    }

    #[test]
    fn every_setting_reaches_the_configuration() {
        for (key, value) in [
            (MIXER, ConfigValue::String("audio/game.mixer".into())),
            ("falloff", ConfigValue::String("linear".into())),
            ("heard_on", ConfigValue::String("Headphones".into())),
            (SPEAKER_LAYOUT, ConfigValue::String("5.1".into())),
            (CHANNEL_ORDER, ConfigValue::String("FR FL".into())),
            ("stereo_panning", ConfigValue::Bool(false)),
            ("doppler", ConfigValue::Float(1.0)),
            ("walls", ConfigValue::Bool(false)),
            ("reverb", ConfigValue::Float(0.5)),
            ("thunder", ConfigValue::Float(0.5)),
            ("reflections", ConfigValue::Int(4)),
            ("clean_voices", ConfigValue::Bool(false)),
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
}
