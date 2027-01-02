//! The project's mixer (a `.mixer` file): the buses its sounds play into,
//! the saved mixes a game switches on, and which bus is lowered while
//! another is loud.
//!
//! The project's `Mixer` audio setting names the file. A project that names
//! none has the buses of [`MixerFile::default`]. Sounds, scripts and the file
//! itself know a bus by its name, in any case.
//!
//! What a running session makes of it is `mixing`'s.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const EXTENSION: &str = "mixer";
pub const VERSION: u32 = 1;

/// The names of [`MixerFile::default`]'s buses.
pub const MASTER: &str = "Master";
pub const MUSIC: &str = "Music";
pub const EFFECTS: &str = "Effects";
pub const AMBIENCE: &str = "Ambience";
pub const VOICE: &str = "Voice";
pub const INTERFACE: &str = "Interface";

/// A fader's range, in decibels: at the bottom nothing is heard.
pub const VOLUME: std::ops::RangeInclusive<f32> = -80.0..=12.0;

macro_rules! name_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl std::ops::Deref for $name {
            type Target = str;

            fn deref(&self) -> &str {
                &self.0
            }
        }

        impl From<String> for $name {
            fn from(name: String) -> Self {
                Self(name)
            }
        }

        impl From<&str> for $name {
            fn from(name: &str) -> Self {
                Self(name.to_owned())
            }
        }

        pulsar_script_vm::script_text_type!($name);

        const _: () = {
            #[pulsar_reflection::pulsar_type(
                serialize_json_with = pulsar_world_registry::asset_path::to_json::<$name>,
                deserialize_json_with = pulsar_world_registry::asset_path::from_json::<$name>
            )]
            type Registered = $name;
        };
    };
}

pub(crate) use name_type;

name_type! {
    /// A bus of the project's mixer. The editor offers those there are.
    BusName
}
name_type! {
    /// A saved mix of the project's mixer.
    MixName
}

/// See the module.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MixerFile {
    pub version: u32,
    /// The first is what is heard: every other plays into it in the end.
    pub buses: Vec<BusFile>,
    pub mixes: Vec<MixFile>,
    pub ducking: Vec<DuckFile>,
    /// What a newer version wrote, kept.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One bus. Its sound goes through the filters, the equaliser, the
/// compressor and the fader, in this order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BusFile {
    pub name: String,
    /// The bus it plays into; the first one when there is none of the name.
    pub into: String,
    /// Decibels.
    pub volume: f32,
    pub muted: bool,
    /// Hertz under and over which little is heard.
    pub high_pass: f32,
    pub low_pass: f32,
    /// Decibels more or less of the bass, the middle and the treble.
    pub low: f32,
    pub middle: f32,
    pub middle_hz: f32,
    pub high: f32,
    pub compressor: Option<CompressorFile>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Brings what is louder than `above` closer to it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompressorFile {
    /// Decibels.
    pub above: f32,
    /// Decibels over it that come to one.
    pub ratio: f32,
    /// Seconds.
    pub attack: f32,
    pub release: f32,
    /// Decibels added after it.
    pub makeup: f32,
}

/// A saved mix. Any number are on at once and add up.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MixFile {
    pub name: String,
    /// Seconds.
    pub fade_in: f32,
    pub fade_out: f32,
    pub changes: Vec<ChangeFile>,
    /// Someone tries it in the editor: it is on whatever the game says.
    #[serde(skip)]
    pub tried: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// What a saved mix does to a bus and all that plays into it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChangeFile {
    pub bus: String,
    /// Decibels added to the fader.
    pub volume: f32,
    pub high_pass: f32,
    pub low_pass: f32,
    /// Its sounds stand still while the mix is on.
    pub pauses: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Lowers a bus while another is loud.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DuckFile {
    pub listens: String,
    pub lowers: String,
    /// Decibels it is lowered by.
    pub by: f32,
    /// Decibels from which on the first is loud.
    pub above: f32,
    /// Seconds.
    pub attack: f32,
    pub hold: f32,
    pub release: f32,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Where the filters let everything through.
pub const OPEN: (f32, f32) = (20.0, 20_000.0);

impl Default for BusFile {
    fn default() -> Self {
        Self {
            name: String::new(),
            into: MASTER.to_owned(),
            volume: 0.0,
            muted: false,
            high_pass: OPEN.0,
            low_pass: OPEN.1,
            low: 0.0,
            middle: 0.0,
            middle_hz: 1_000.0,
            high: 0.0,
            compressor: None,
            extra: Map::new(),
        }
    }
}

impl Default for CompressorFile {
    fn default() -> Self {
        Self {
            above: -18.0,
            ratio: 3.0,
            attack: 0.01,
            release: 0.2,
            makeup: 0.0,
        }
    }
}

impl Default for MixFile {
    fn default() -> Self {
        Self {
            name: String::new(),
            fade_in: 0.3,
            fade_out: 0.3,
            changes: Vec::new(),
            tried: false,
            extra: Map::new(),
        }
    }
}

impl Default for ChangeFile {
    fn default() -> Self {
        Self {
            bus: String::new(),
            volume: 0.0,
            high_pass: OPEN.0,
            low_pass: OPEN.1,
            pauses: false,
            extra: Map::new(),
        }
    }
}

impl Default for DuckFile {
    fn default() -> Self {
        Self {
            listens: VOICE.to_owned(),
            lowers: MUSIC.to_owned(),
            by: 9.0,
            above: -40.0,
            attack: 0.1,
            hold: 0.4,
            release: 0.6,
            extra: Map::new(),
        }
    }
}

impl Default for MixerFile {
    /// What most games come to: a bus for each kind of sound, music that
    /// makes room for speech, and the mix of a pause menu.
    fn default() -> Self {
        let bus = |name: &str, into: &str| BusFile {
            name: name.to_owned(),
            into: into.to_owned(),
            ..BusFile::default()
        };
        let paused = |bus: &str| ChangeFile {
            bus: bus.to_owned(),
            pauses: true,
            ..ChangeFile::default()
        };
        let quiet_music = ChangeFile {
            bus: MUSIC.to_owned(),
            volume: -6.0,
            low_pass: 1_200.0,
            ..ChangeFile::default()
        };
        Self {
            version: VERSION,
            buses: vec![
                bus(MASTER, ""),
                bus(MUSIC, MASTER),
                bus(EFFECTS, MASTER),
                bus(AMBIENCE, MASTER),
                bus(VOICE, MASTER),
                bus(INTERFACE, MASTER),
            ],
            mixes: vec![MixFile {
                name: "Paused".to_owned(),
                changes: vec![
                    paused(EFFECTS),
                    paused(AMBIENCE),
                    paused(VOICE),
                    quiet_music,
                ],
                ..MixFile::default()
            }],
            ducking: vec![DuckFile::default()],
            extra: Map::new(),
        }
    }
}

/// Whether two names are the same bus's or mix's.
pub fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// The most buses of a mixer.
const MOST_BUSES: usize = 256;

impl MixerFile {
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: Self = serde_json::from_str(text).map_err(|error| error.to_string())?;
        if file.version > VERSION {
            return Err(format!(
                "it is from a newer version of the engine ({}, this one reads {VERSION})",
                file.version
            ));
        }
        // Ordering them looks at every pair, and a desk has a few dozen.
        if file.buses.len() > MOST_BUSES {
            return Err(format!("it has more than {MOST_BUSES} buses"));
        }
        Ok(file)
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// The bus called `name`, by its place.
    pub fn bus(&self, name: &str) -> Option<usize> {
        self.buses.iter().position(|bus| same(&bus.name, name))
    }

    /// The bus the one at `at` plays into; the first plays into none.
    pub fn parent(&self, at: usize) -> Option<usize> {
        let into = self.bus(&self.buses.get(at)?.into);
        (at != 0).then(|| into.filter(|into| *into != at).unwrap_or(0))
    }

    /// The buses with each after the one it plays into, in the file's order
    /// otherwise. Those that play into each other in a circle play into the
    /// first instead.
    pub fn in_order(&self) -> Vec<(usize, usize)> {
        fn visit(file: &MixerFile, parent: usize, depth: usize, order: &mut Vec<(usize, usize)>) {
            for at in 1..file.buses.len() {
                if file.parent(at) == Some(parent) {
                    order.push((at, depth));
                    visit(file, at, depth + 1, order);
                }
            }
        }
        let mut order = Vec::new();
        if !self.buses.is_empty() {
            order.push((0, 0));
            visit(self, 0, 1, &mut order);
        }
        // A circle is reached from nowhere.
        for at in 1..self.buses.len() {
            if !order.iter().any(|(there, _)| *there == at) {
                order.push((at, 1));
            }
        }
        order
    }

    /// The bus the one at `at` plays into in a mixer made
    /// [`in_order`](Self::in_order).
    pub fn place_of_parent(&self, order: &[(usize, usize)], place: usize) -> usize {
        let (at, depth) = order[place];
        let parent = if depth <= 1 {
            0
        } else {
            self.parent(at).unwrap_or(0)
        };
        order
            .iter()
            .position(|(there, _)| *there == parent)
            .unwrap_or(0)
    }

    /// Give the bus at `at` another name, wherever the file uses it.
    pub fn rename_bus(&mut self, at: usize, name: &str) {
        let Some(bus) = self.buses.get_mut(at) else {
            return;
        };
        let old = std::mem::replace(&mut bus.name, name.to_owned());
        let into = self.buses.iter_mut().map(|bus| &mut bus.into);
        let changes = self.mixes.iter_mut().flat_map(|mix| &mut mix.changes);
        let ducking = self.ducking.iter_mut();
        into.chain(changes.map(|change| &mut change.bus))
            .chain(ducking.flat_map(|duck| [&mut duck.listens, &mut duck.lowers]))
            .filter(|used| same(used, &old))
            .for_each(|used| name.clone_into(used));
    }

    /// Take the bus at `at` out. What played into it plays into its parent.
    pub fn remove_bus(&mut self, at: usize) {
        let Some(parent) = self.parent(at) else {
            return;
        };
        let parent = self.buses[parent].name.clone();
        let gone = self.buses.remove(at).name;
        for bus in &mut self.buses {
            if same(&bus.into, &gone) {
                bus.into.clone_from(&parent);
            }
        }
        for mix in &mut self.mixes {
            mix.changes.retain(|change| !same(&change.bus, &gone));
        }
        self.ducking
            .retain(|duck| !same(&duck.listens, &gone) && !same(&duck.lowers, &gone));
    }

    /// A name for a new bus or mix that no other has.
    pub fn free_name(wanted: &str, taken: impl Fn(&str) -> bool) -> String {
        (1..)
            .map(|n| match n {
                1 => wanted.to_owned(),
                n => format!("{wanted} {n}"),
            })
            .find(|name| !taken(name))
            .unwrap_or_default()
    }
}

// ── The project's file ──────────────────────────────────────────────────────

/// Counts the changes to mixer files.
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// The mixers as they are being edited, by file: what sessions play through
/// instead of the file, until it is saved or left.
static EDITED: Mutex<BTreeMap<PathBuf, Arc<MixerFile>>> = Mutex::new(BTreeMap::new());

/// Another number once a mixer file, or one that is edited, has changed.
pub fn changes() -> u64 {
    CHANGES.load(Ordering::Acquire)
}

/// The file at `path` changed: sessions read their mixer again.
pub fn file_changed(path: &Path) -> bool {
    let ours = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION));
    if ours {
        CHANGES.fetch_add(1, Ordering::AcqRel);
    }
    ours
}

/// Let sessions that play through the file at `path` play through `mixer`
/// for now; `None` ends that.
pub fn preview(path: &Path, mixer: Option<Arc<MixerFile>>) {
    let mut edited = EDITED.lock().unwrap_or_else(PoisonError::into_inner);
    let changed = match mixer {
        Some(mixer) => {
            edited.insert(path.to_path_buf(), mixer);
            true
        }
        None => edited.remove(path).is_some(),
    };
    if !changed {
        return;
    }
    CHANGES.fetch_add(1, Ordering::AcqRel);
}

/// The file an authored `reference` names: relative to the project or to its
/// `assets` folder, as the packager resolves it. `None` when there is none,
/// and for a path that is [`refused`].
pub fn find(reference: &str) -> Option<PathBuf> {
    let reference = Path::new(reference.trim());
    if reference.as_os_str().is_empty() || refused(&reference.to_string_lossy()).is_some() {
        return None;
    }
    let root = engine_state::get_project_path().map(PathBuf::from);
    let places = match root {
        Some(root) if !reference.is_absolute() => {
            vec![root.join(reference), root.join("assets").join(reference)]
        }
        _ => vec![reference.to_path_buf()],
    };
    places
        .into_iter()
        .find(|path| engine_fs::virtual_fs::is_file(path))
}

/// Why the file `reference` names is not looked for: it is on a share or a
/// device that the project is not on, and opening it would contact another
/// computer.
pub fn refused(reference: &str) -> Option<String> {
    let project = engine_state::get_project_path().map(PathBuf::from);
    let named = Path::new(reference.trim());
    engine_fs::project_path::on_other_share(project.as_deref(), named).then(|| {
        format!("'{reference}' is not on the project's drive or share: import it into the project")
    })
}

/// A mixer read before a session starts, off the thread that starts it: the
/// reference it was read for, [`changes`] then, and the mixer.
static AHEAD: Mutex<Option<(String, u64, Arc<MixerFile>)>> = Mutex::new(None);

/// Read the project's mixer now for the next [`load`] of it.
pub fn load_project_ahead() {
    let config = engine_state::settings::global_config();
    let reference = &crate::settings::AudioConfig::from_config(config).mixer;
    let read_at = changes();
    let mixer = load(reference);
    *AHEAD.lock().unwrap_or_else(PoisonError::into_inner) =
        Some((reference.to_owned(), read_at, mixer));
}

/// The mixer the project setting `reference` names, as it is edited if it
/// is. The default one, with a warning, when it cannot be read.
pub fn load(reference: &str) -> Arc<MixerFile> {
    let ahead = AHEAD
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take_if(|(of, read_at, _)| of.as_str() == reference && *read_at == changes());
    if let Some((_, _, mixer)) = ahead {
        return mixer;
    }
    if reference.trim().is_empty() {
        return Arc::new(of_a_project_without_one());
    }
    let Some(path) = find(reference) else {
        match refused(reference) {
            Some(why) => tracing::warn!("audio: {why}; the default mixer is used"),
            None => {
                tracing::warn!("audio: there is no mixer '{reference}'; the default one is used")
            }
        }
        return Arc::default();
    };
    let edited = EDITED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(mixer) = edited.get(&path) {
        return Arc::clone(mixer);
    }
    drop(edited);
    Arc::new(read(&path).unwrap_or_else(|error| {
        tracing::warn!("audio: '{reference}': {error}; the default mixer is used");
        MixerFile::default()
    }))
}

pub fn read(path: &Path) -> Result<MixerFile, String> {
    let text = engine_fs::virtual_fs::read_to_string(path).map_err(|error| error.to_string())?;
    MixerFile::parse(&text)
}

/// The default mixer, at the volumes the project saved before mixers were
/// files.
pub fn of_a_project_without_one() -> MixerFile {
    const SETTINGS: &str = ".pulsar/project/audio.toml";
    let saved = engine_state::get_project_path()
        .map(|root| Path::new(&root).join(SETTINGS))
        .filter(|path| engine_fs::virtual_fs::is_file(path))
        .and_then(|path| engine_fs::virtual_fs::read_to_string(&path).ok())
        .and_then(|text| text.parse::<toml::Table>().ok());
    with_saved_volumes(&saved.unwrap_or_default())
}

/// They were audio settings, 0 to 1.
fn with_saved_volumes(saved: &toml::Table) -> MixerFile {
    let mut mixer = MixerFile::default();
    for (key, bus) in [
        ("master_volume", MASTER),
        ("source_volume", EFFECTS),
        ("ambient_volume", AMBIENCE),
        ("effect_volume", INTERFACE),
    ] {
        let volume = saved.get(key).and_then(toml::Value::as_float);
        if let (Some(volume), Some(at)) = (volume, mixer.bus(bus)) {
            mixer.buses[at].volume = if volume > 1.0e-4 {
                (20.0 * volume.log10()) as f32
            } else {
                *VOLUME.start()
            };
        }
    }
    mixer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(file: &MixerFile) -> Vec<(String, usize)> {
        file.in_order()
            .into_iter()
            .map(|(at, depth)| (file.buses[at].name.clone(), depth))
            .collect()
    }

    fn bus(name: &str, into: &str) -> BusFile {
        BusFile {
            name: name.into(),
            into: into.into(),
            ..BusFile::default()
        }
    }

    #[test]
    fn damaged_copies_of_a_mix_file_never_crash_the_reader() {
        let valid = of_a_project_without_one().to_text().into_bytes();
        let mut damaged = pulsar_fuzz::json(&valid);
        damaged.extend(pulsar_fuzz::bytes(&valid, 200));
        pulsar_fuzz::survives(&damaged, |file| {
            if let Ok(mix) = MixerFile::parse(&String::from_utf8_lossy(file)) {
                let _ = mix.to_text();
            }
        });
    }

    #[test]
    fn a_mixer_with_buses_without_end_is_refused() {
        let buses: Vec<_> = (0..20_000)
            .map(|n| format!(r#"{{"name":"b{n}","into":"b{}"}}"#, n.max(1) - 1))
            .collect();
        let text = format!(r#"{{"version":{VERSION},"buses":[{}]}}"#, buses.join(","));
        let why = MixerFile::parse(&text).err().expect("refused");
        assert!(why.contains("more than"), "{why}");
    }

    #[test]
    fn it_survives_a_save_with_what_it_does_not_know() {
        let text =
            r#"{ "version": 1, "buses": [{ "name": "Out", "color": "red" }], "scenes": [1] }"#;
        let file = MixerFile::parse(text).unwrap();
        assert_eq!(file.buses[0].low_pass, 20_000.0);
        let again = MixerFile::parse(&file.to_text()).unwrap();
        assert_eq!(again, file);
        assert_eq!(again.buses[0].extra["color"], "red");
        assert_eq!(again.extra["scenes"][0], 1);
        assert!(MixerFile::parse(r#"{ "version": 99 }"#).is_err());
        let whole = MixerFile::default();
        assert_eq!(MixerFile::parse(&whole.to_text()).unwrap(), whole);
    }

    #[test]
    fn a_bus_comes_after_the_one_it_plays_into() {
        let mut file = MixerFile {
            buses: vec![
                bus("Out", ""),
                bus("Steps", " effects "),
                bus("Effects", "out"),
                bus("Lost", "nowhere"),
                bus("A", "B"),
                bus("B", "A"),
            ],
            ..MixerFile::default()
        };
        let found: Vec<_> = names(&file);
        let want = [
            ("Out", 0),
            ("Effects", 1),
            ("Steps", 2),
            ("Lost", 1),
            ("A", 1),
            ("B", 1),
        ];
        assert_eq!(found, want.map(|(name, depth)| (name.to_owned(), depth)));
        let order = file.in_order();
        let parents: Vec<_> = (0..6).map(|n| file.place_of_parent(&order, n)).collect();
        assert_eq!(parents, [0, 0, 1, 0, 0, 0]);

        file.rename_bus(2, "World");
        assert_eq!(file.buses[1].into, "World");
        file.remove_bus(2);
        assert_eq!(file.buses[1].into, "Out");
        file.remove_bus(0);
        assert_eq!(file.buses.len(), 5, "the first stays");
    }

    #[test]
    fn a_renamed_or_removed_bus_is_so_everywhere() {
        let mut file = MixerFile::default();
        file.rename_bus(file.bus("music").unwrap(), "Score");
        assert_eq!(file.ducking[0].lowers, "Score");
        assert!(file.mixes[0].changes.iter().any(|c| c.bus == "Score"));
        file.remove_bus(file.bus("Score").unwrap());
        assert!(file.ducking.is_empty());
        assert_eq!(file.mixes[0].changes.len(), 3);
    }

    #[test]
    fn a_new_name_is_one_no_other_has() {
        let file = MixerFile::default();
        let free = |name: &str| MixerFile::free_name(name, |n| file.bus(n).is_some());
        assert_eq!(
            (free("Bus"), free("music")),
            ("Bus".into(), "music 2".into())
        );
    }

    #[test]
    fn volumes_that_were_settings_are_faders_now() {
        let saved = "ambient_volume = 0.5\neffect_volume = 0.0".parse().unwrap();
        let mixer = with_saved_volumes(&saved);
        let volume = |name: &str| mixer.buses[mixer.bus(name).unwrap()].volume;
        assert!((volume(AMBIENCE) + 6.02).abs() < 0.01);
        assert_eq!((volume(INTERFACE), volume(MASTER)), (-80.0, 0.0));
        assert_eq!(
            with_saved_volumes(&toml::Table::new()),
            MixerFile::default()
        );
    }
}
