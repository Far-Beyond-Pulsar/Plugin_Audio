//! Music that follows the game: a `.music` file has a piece's sections, such
//! as calm, fight and victory, the layers of each, and when it goes from one
//! to another.
//!
//! It can be chosen wherever a sound file can. What the game says through its
//! parameters ([`crate::graph::Parameter`]) decides which section is called
//! for and which layers are heard; every change waits for its beat.
//!
//! Every part of it keeps the fields that a newer engine or a tool wrote, as
//! its `extra`.
//!
//! This is the file, as the editor edits it, and what is wrong with it
//! ([`check`]). How it is played is `score`'s.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};

use crate::graph::{self, Parameter, Value, key};

pub const EXTENSION: &str = "music";
/// What this engine writes, and the newest it reads.
pub const VERSION: u32 = 1;

/// The parameter that names a section to go to, in any piece.
pub const SECTION: &str = "section";

/// Whether `asset` names a piece of music, not a recording of one.
pub fn is_music(asset: &str) -> bool {
    Path::new(asset.trim())
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Music {
    pub version: u32,
    /// Beats a minute, where a section has no tempo of its own.
    pub tempo: f32,
    /// Beats in a bar, where a section has none of its own.
    pub beats: u32,
    /// Decibels.
    pub volume: f32,
    /// The section it begins with. Without one it is the one that is called
    /// for, or the first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    pub parameters: Vec<Parameter>,
    /// How layers come and go as the game changes.
    pub layers: Blend,
    /// How it goes from one section to another, where no rule says otherwise.
    pub change: Change,
    /// The first that fits counts.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<Rule>,
    pub sections: Vec<Section>,
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

/// When something happens in music.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Time {
    /// At once.
    Now,
    Beat,
    #[default]
    Bar,
    /// At the end of the section.
    End,
}

impl Time {
    pub const ALL: [Self; 4] = [Self::Now, Self::Beat, Self::Bar, Self::End];

    pub fn name(self) -> &'static str {
        match self {
            Self::Now => "Now",
            Self::Beat => "Beat",
            Self::Bar => "Bar",
            Self::End => "Section End",
        }
    }

    /// The one called `name`, in capitals or not.
    pub fn named(name: &str) -> Option<Self> {
        let wanted = key(name);
        Self::ALL.into_iter().find(|on| key(on.name()) == wanted)
    }
}

crate::mixer::name_type! {
    /// When a sound begins in the music, by its name ([`Time::named`]). The
    /// editor offers those there are.
    TimeName
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Blend {
    pub on: Time,
    /// Seconds a layer fades in or out over.
    pub fade: f32,
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

/// How it goes to another section.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Change {
    pub on: Time,
    /// On every so many beats or bars of the section it leaves.
    pub every: u32,
    /// Seconds the section it leaves fades out over. At its end it rings out
    /// instead.
    pub fade_out: f32,
    /// Seconds the next one fades in over.
    pub fade_in: f32,
    /// A section that plays once in between.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub through: Option<String>,
    /// The next one begins at the bar and beat where the other was left, not
    /// at its start.
    #[serde(skip_serializing_if = "is_false")]
    pub same_place: bool,
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

/// A [`Change`] between these two sections; from or to any without a name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// With what else the rule has, in its `extra`.
    #[serde(flatten)]
    pub change: Change,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Section {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tempo: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beats: Option<u32>,
    /// How long it is. At 0 it is as long as its longest recording.
    pub bars: u32,
    /// Seconds of its recordings before the first bar: they begin so much
    /// earlier, while what comes before still plays.
    #[serde(skip_serializing_if = "is_zero")]
    pub pickup: f32,
    /// Seconds its recordings may ring on after the last bar.
    pub tail: f32,
    /// When the game calls for it. One without is only led to by others, or
    /// named by a script.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<Case>,
    /// How often it plays. 0 is until another one is called for.
    pub times: u32,
    /// What follows then.
    pub then: Then,
    pub layers: Vec<Layer>,
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

/// What follows a section that has played as often as it does.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Then {
    /// The one that the game calls for, another one if there is.
    #[default]
    Called,
    /// The music is over.
    Stop,
    Section(String),
}

/// What a parameter is when something is so.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Case {
    pub by: String,
    /// Of a text.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub is: String,
    /// Of a number: from the first to the second.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub within: Option<[f32; 2]>,
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

/// Recordings that begin with the section.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layer {
    pub name: String,
    /// One of them plays each time, not the same twice in a row.
    pub files: Vec<String>,
    /// Decibels.
    pub volume: f32,
    /// When it is heard. One without always is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<Case>,
    /// How far beyond its numbers it is still heard, less and less.
    #[serde(skip_serializing_if = "is_zero")]
    pub beyond: f32,
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for Music {
    fn default() -> Self {
        Self {
            version: VERSION,
            tempo: 120.0,
            beats: 4,
            volume: 0.0,
            start: None,
            parameters: Vec::new(),
            layers: Blend::default(),
            change: Change::default(),
            rules: Vec::new(),
            sections: Vec::new(),
            extra: Map::new(),
        }
    }
}

impl Default for Blend {
    fn default() -> Self {
        Self {
            on: Time::Beat,
            fade: 1.0,
            extra: Map::new(),
        }
    }
}

impl Default for Change {
    fn default() -> Self {
        Self {
            on: Time::Bar,
            every: 1,
            fade_out: 0.5,
            fade_in: 0.0,
            through: None,
            same_place: false,
            extra: Map::new(),
        }
    }
}

impl Default for Section {
    fn default() -> Self {
        Self {
            name: String::new(),
            tempo: None,
            beats: None,
            bars: 0,
            pickup: 0.0,
            tail: 3.0,
            when: None,
            times: 0,
            then: Then::Called,
            layers: Vec::new(),
            extra: Map::new(),
        }
    }
}

impl Case {
    /// Whether it is so when the parameter is `value`.
    pub fn holds(&self, value: &Value) -> bool {
        match value {
            Value::Text(text) => key(text) == key(&self.is),
            Value::Number(number) => {
                let [least, most] = self.within.unwrap_or_default();
                (least..=most).contains(number)
            }
        }
    }
}

impl Music {
    pub fn parse(text: &str) -> Result<Self, String> {
        graph::parse(text, VERSION)
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        let text = engine_fs::virtual_fs::read_to_string(path);
        Self::parse(&text.map_err(|error| error.to_string())?)
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// The section called `name`, by its place.
    pub fn section(&self, name: &str) -> Option<usize> {
        let wanted = key(name);
        self.sections
            .iter()
            .position(|section| key(&section.name) == wanted)
    }

    /// The parameter called `name`, by its place.
    pub fn parameter(&self, name: &str) -> Option<usize> {
        let wanted = key(name);
        self.parameters
            .iter()
            .position(|parameter| key(&parameter.name) == wanted)
    }

    /// Beats a minute and in a bar of the section at `at`.
    pub fn meter(&self, at: usize) -> (f32, u32) {
        let section = self.sections.get(at);
        let tempo = section.and_then(|s| s.tempo).unwrap_or(self.tempo);
        let beats = section.and_then(|s| s.beats).unwrap_or(self.beats);
        let tempo = if tempo.is_finite() { tempo } else { 120.0 };
        (tempo.clamp(20.0, 400.0), beats.clamp(1, 32))
    }

    /// Seconds that the section at `at` takes; `seconds` is how long a file is,
    /// where that is known.
    pub fn length(&self, at: usize, seconds: impl Fn(&str) -> Option<f64>) -> f64 {
        let Some(section) = self.sections.get(at) else {
            return 0.0;
        };
        let (tempo, beats) = self.meter(at);
        let first = section
            .layers
            .iter()
            .filter_map(|layer| layer.files.first());
        let recorded = first.filter_map(|file| seconds(file));
        let (beat, pickup) = (60.0 / f64::from(tempo), f64::from(section.pickup));
        length(beat, beats, section.bars, pickup, recorded)
    }

    fn layers(&self) -> impl Iterator<Item = &Layer> {
        self.sections.iter().flat_map(|section| &section.layers)
    }

    /// The sound files it plays, each once.
    pub fn files(&self) -> BTreeSet<&str> {
        let files = self.layers().flat_map(|layer| &layer.files);
        files
            .filter(|file| !file.trim().is_empty())
            .map(String::as_str)
            .collect()
    }

    /// Point every file at where `to` puts it.
    pub fn move_files(&mut self, to: impl Fn(&str) -> String) {
        let layers = self.sections.iter_mut().flat_map(|s| &mut s.layers);
        for file in layers.flat_map(|layer| &mut layer.files) {
            if !file.trim().is_empty() {
                *file = to(file);
            }
        }
    }

    /// Give the parameter at `at` another name, wherever the piece uses it.
    pub fn rename_parameter(&mut self, at: usize, name: &str) {
        let Some(parameter) = self.parameters.get_mut(at) else {
            return;
        };
        let old = key(&std::mem::replace(&mut parameter.name, name.to_owned()));
        for section in &mut self.sections {
            let layers = section.layers.iter_mut().map(|layer| &mut layer.when);
            for case in layers.chain([&mut section.when]).flatten() {
                if key(&case.by) == old {
                    name.clone_into(&mut case.by);
                }
            }
        }
    }

    /// Give the section at `at` another name, wherever the piece uses it.
    pub fn rename_section(&mut self, at: usize, name: &str) {
        let Some(section) = self.sections.get_mut(at) else {
            return;
        };
        let old = key(&std::mem::replace(&mut section.name, name.to_owned()));
        let mut used: Vec<&mut String> = Vec::new();
        used.extend(&mut self.start);
        used.extend(&mut self.change.through);
        for rule in &mut self.rules {
            used.extend(&mut rule.from);
            used.extend(&mut rule.to);
            used.extend(&mut rule.change.through);
        }
        for section in &mut self.sections {
            if let Then::Section(then) = &mut section.then {
                used.push(then);
            }
        }
        for used in used {
            if key(used) == old {
                name.clone_into(used);
            }
        }
    }
}

/// Bars of a section whose recordings do not say how long they are.
const UNKNOWN: f64 = 4.0;

/// Seconds that a section takes, from its first bar to what follows its last:
/// so many `bars` of so many `beats`, each of `beat` seconds, or without them
/// as long as its layers are `recorded` after the `pickup`.
pub(crate) fn length(
    beat: f64,
    beats: u32,
    bars: u32,
    pickup: f64,
    recorded: impl Iterator<Item = f64>,
) -> f64 {
    let bar = beat * f64::from(beats);
    if bars > 0 {
        return bar * f64::from(bars);
    }
    let long = recorded.fold(0.0, f64::max) - pickup;
    if long >= beat { long } else { bar * UNKNOWN }
}

/// Something to look at in a piece.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub at: Place,
    pub what: Fault,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Piece,
    Section(usize),
    /// A section, and its layer.
    Layer(usize, usize),
    Rule(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Fault {
    /// It has no section.
    Empty,
    /// Another section before it has its name.
    SameName(String),
    /// It names no file.
    NoFile,
    /// It names a sound graph or a piece, which are no recordings.
    NoRecording,
    /// It names a section that there is none of.
    NoSection(String),
    /// It goes by a parameter that there is none of.
    NoParameter(String),
}

/// What is wrong with `music`: what is said of it is left out as it plays.
pub fn check(music: &Music) -> Vec<Problem> {
    let mut problems = Vec::new();
    let mut found = |at, what| problems.push(Problem { at, what });
    if music.sections.is_empty() {
        found(Place::Piece, Fault::Empty);
    }
    let unknown = |name: Option<&String>| {
        let name = name.filter(|name| music.section(name).is_none())?;
        Some(Fault::NoSection(name.clone()))
    };
    for name in [&music.start, &music.change.through] {
        if let Some(fault) = unknown(name.as_ref()) {
            found(Place::Piece, fault);
        }
    }
    let nobody = |case: &Option<Case>| {
        let case = case.as_ref()?;
        let is_missing = music.parameter(&case.by).is_none();
        is_missing.then(|| Fault::NoParameter(case.by.clone()))
    };
    for (at, section) in music.sections.iter().enumerate() {
        let here = Place::Section(at);
        if music.section(&section.name) != Some(at) {
            found(here, Fault::SameName(section.name.clone()));
        }
        if let Then::Section(then) = &section.then
            && let Some(fault) = unknown(Some(then))
        {
            found(here, fault);
        }
        if let Some(fault) = nobody(&section.when) {
            found(here, fault);
        }
        for (layer, Layer { files, when, .. }) in section.layers.iter().enumerate() {
            let here = Place::Layer(at, layer);
            if files.iter().all(|file| file.trim().is_empty()) {
                found(here, Fault::NoFile);
            }
            if files.iter().any(|file| graph::is_made(file)) {
                found(here, Fault::NoRecording);
            }
            if let Some(fault) = nobody(when) {
                found(here, fault);
            }
        }
    }
    for (at, rule) in music.rules.iter().enumerate() {
        for name in [&rule.from, &rule.to, &rule.change.through] {
            if let Some(fault) = unknown(name.as_ref()) {
                found(Place::Rule(at), fault);
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn music(json: Json) -> Music {
        Music::parse(&json.to_string()).unwrap()
    }

    #[test]
    fn a_piece_is_kept_as_it_was_written() {
        let piece = json!({
            "version": 1, "tempo": 96.0, "beats": 3, "volume": -3.0, "start": "Intro",
            "parameters": [{"name": "Danger", "value": 0.0, "range": [0.0, 1.0]}],
            "layers": {"on": "bar", "fade": 2.0},
            "change": {"on": "beat", "every": 2, "fade_out": 0.25, "fade_in": 0.0},
            "rules": [{
                "from": "Calm", "on": "end", "every": 1, "fade_out": 0.0, "fade_in": 1.0,
                "through": "Intro", "same_place": true,
            }],
            "sections": [
                {
                    "name": "Intro", "bars": 0, "pickup": 0.5, "tail": 1.0, "times": 1,
                    "then": "called", "layers": [],
                },
                {
                    "name": "Calm", "tempo": 80.0, "beats": 4, "bars": 8, "tail": 3.0,
                    "when": {"by": "Danger", "within": [0.0, 0.5]}, "times": 0,
                    "then": {"section": "Intro"},
                    "layers": [{
                        "name": "Drums", "files": ["a.ogg", "b.ogg"], "volume": -6.0,
                        "when": {"by": "Danger", "within": [0.25, 1.0]}, "beyond": 0.125,
                    }],
                },
            ],
            "made by": "a tool",
        });
        let read = music(piece.clone());
        let again: Json = serde_json::from_str(&read.to_text()).unwrap();
        assert_eq!(again, piece);
        assert_eq!(check(&read), []);
        assert_eq!((read.meter(0), read.meter(1)), ((96.0, 3), (80.0, 4)));
        assert!(Music::parse(r#"{"version": 2, "sections": 5}"#).is_err());
    }

    #[test]
    fn a_file_is_saved_to_the_letter_as_it_was() {
        let text = r#"{
  "version": 1,
  "tempo": 96.1,
  "beats": 4,
  "volume": 0.0,
  "parameters": [],
  "layers": {
    "on": "beat",
    "fade": 1.0
  },
  "change": {
    "on": "bar",
    "every": 1,
    "fade_out": 0.5,
    "fade_in": 0.0
  },
  "rules": [
    {
      "to": "A",
      "on": "end",
      "every": 1,
      "fade_out": 0.1,
      "fade_in": 0.0
    }
  ],
  "sections": [
    {
      "name": "A",
      "bars": 0,
      "tail": 3.0,
      "when": {
        "by": "mood"
      },
      "times": 0,
      "then": {
        "section": "A"
      },
      "layers": [
        {
          "name": "",
          "files": [],
          "volume": 0.0
        }
      ]
    }
  ]
}"#;
        assert_eq!(Music::parse(text).unwrap().to_text(), text);
    }

    #[test]
    fn what_is_wrong_is_found_where_it_is() {
        let found = check(&music(json!({
            "start": "Nowhere",
            "rules": [{"to": "Gone"}],
            "sections": [
                {"name": "A", "layers": [{"files": []}, {"files": ["x.sound"]}]},
                {
                    "name": "a", "when": {"by": "mood"}, "then": {"section": "Away"},
                    "layers": [{"files": ["x.ogg"], "when": {"by": "mood"}}],
                },
            ],
        })));
        let found: Vec<_> = found.into_iter().map(|p| (p.at, p.what)).collect();
        let mood = || Fault::NoParameter("mood".into());
        let want = [
            (Place::Piece, Fault::NoSection("Nowhere".into())),
            (Place::Layer(0, 0), Fault::NoFile),
            (Place::Layer(0, 1), Fault::NoRecording),
            (Place::Section(1), Fault::SameName("a".into())),
            (Place::Section(1), Fault::NoSection("Away".into())),
            (Place::Section(1), mood()),
            (Place::Layer(1, 0), mood()),
            (Place::Rule(0), Fault::NoSection("Gone".into())),
        ];
        assert_eq!(found, want);
        assert_eq!(check(&Music::default())[0].what, Fault::Empty);
    }

    #[test]
    fn a_new_name_is_taken_wherever_the_old_one_was() {
        let mut piece = music(json!({
            "start": "calm",
            "parameters": [{"name": "danger", "value": 0.0}],
            "rules": [{"from": "Calm", "to": "Fight", "through": "calm"}],
            "sections": [
                {"name": "Calm", "when": {"by": "Danger", "within": [0.0, 1.0]}},
                {"name": "Fight", "then": {"section": "CALM"},
                    "layers": [{"files": ["x.ogg"], "when": {"by": "danger"}}]},
            ],
        }));
        piece.rename_section(0, "Quiet");
        piece.rename_parameter(0, "Threat");
        assert_eq!(check(&piece), []);
        assert_eq!(piece.start.as_deref(), Some("Quiet"));
        assert_eq!(piece.sections[1].then, Then::Section("Quiet".into()));
    }
}
