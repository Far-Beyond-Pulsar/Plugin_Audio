//! Sound graphs: a `.sound` file says which recordings make up a sound, each
//! time it is played anew.
//!
//! It can be chosen wherever a sound file can. Recordings, and what picks,
//! layers and varies them, are nodes; what is connected to the output is
//! heard. A game changes a sound that plays through its parameters.
//!
//! Every part of it keeps the fields that a newer engine or a tool wrote, as
//! its `extra`. A node of a kind that is not known here has no such place: the
//! whole file is refused, and stays as it is.
//!
//! This is the file, as the editor edits it, and what is wrong with it
//! ([`check`]). How it is played is `cue`'s.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};

#[cfg(feature = "playback")]
use crate::recorded::Bank;

pub const EXTENSION: &str = "sound";
/// What this engine writes, and the newest it reads.
pub const VERSION: u32 = 1;

/// The parameters that the engine sets by itself, by their names in a graph:
/// metres to the listener; and of an impact or a step, how fast in metres a
/// second, on what surface, what hit it, and metres from side to side of it.
pub const DISTANCE: &str = "distance";
pub const SPEED: &str = "speed";
pub const SURFACE: &str = "surface";
pub const OTHER_SURFACE: &str = "other surface";
pub const SIZE: &str = "size";

/// Whether `asset` names a sound graph, not a recording.
pub fn is_graph(asset: &str) -> bool {
    Path::new(asset.trim())
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
}

/// Whether `asset` names what recordings are made into, not one of them.
pub fn is_made(asset: &str) -> bool {
    is_graph(asset) || crate::music::is_music(asset)
}

/// A file of the engine's own as `text`, if it is of `newest` or before.
pub(crate) fn parse<T: serde::de::DeserializeOwned>(text: &str, newest: u32) -> Result<T, String> {
    // The version first: what a newer one has in it is not an error here.
    #[derive(Deserialize)]
    struct Versioned {
        #[serde(default)]
        version: u32,
    }
    let Versioned { version } = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if version > newest {
        return Err(format!(
            "it is from a newer version of the engine ({version}, this one reads {newest})"
        ));
    }
    serde_json::from_str(text).map_err(|error| error.to_string())
}

/// What a parameter holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Number(f32),
    Text(String),
}

/// Parameters by their names in lower case ([`key`]).
pub type Parameters = BTreeMap<String, Value>;

/// How a parameter is known: names differ in more than their case.
pub fn key(name: &str) -> String {
    name.trim().to_lowercase()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundGraph {
    pub version: u32,
    pub parameters: Vec<Parameter>,
    pub output: Output,
    pub nodes: BTreeMap<String, Node>,
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

/// A value of the game that the sound follows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Parameter {
    pub name: String,
    /// What it is until the game says otherwise. Whether that is a number or
    /// a text says what the parameter holds.
    pub value: Value,
    /// Of a number: what the editor offers, not what the game may set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<[f32; 2]>,
    /// Seconds in which most of a change of a number is taken over.
    #[serde(skip_serializing_if = "is_zero")]
    pub smooth: f32,
    /// Of a text: what it can be, for the editor to offer.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

/// What is heard in the end.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Output {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Input,
    /// Decibels.
    pub volume: f32,
    /// Where the editor shows it.
    pub at: [f32; 2],
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

/// The node that an input is connected to.
pub type Input = Option<String>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// Where the editor shows it.
    #[serde(default)]
    pub at: [f32; 2],
    #[serde(flatten)]
    pub kind: Kind,
}

fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

/// What a node does. Volumes are in decibels, pitches in semitones: what is
/// evenly apart in them sounds evenly apart.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Kind {
    /// A sound file.
    File {
        #[serde(default)]
        file: String,
        #[serde(default)]
        volume: f32,
        #[serde(default)]
        pitch: f32,
        #[serde(default)]
        looping: bool,
        #[serde(flatten)]
        extra: Map<String, Json>,
    },
    /// One of the recordings that come with the engine, another take each
    /// time.
    Recording {
        #[serde(default)]
        recording: String,
        #[serde(default)]
        volume: f32,
        #[serde(default)]
        pitch: f32,
        #[serde(flatten)]
        extra: Map<String, Json>,
    },
    /// One of its branches, by chance. A branch with nothing connected is
    /// silence.
    Random {
        #[serde(default)]
        branches: Vec<Chance>,
        /// The same one may come twice in a row.
        #[serde(default)]
        repeats: bool,
        #[serde(flatten)]
        extra: Map<String, Json>,
    },
    /// The next of its branches each time.
    Turns {
        #[serde(default)]
        branches: Vec<Plain>,
        #[serde(flatten)]
        extra: Map<String, Json>,
    },
    /// Its branches one after the other, without a gap.
    Row {
        #[serde(default)]
        branches: Vec<Plain>,
        #[serde(flatten)]
        extra: Map<String, Json>,
    },
    /// All its branches at once.
    Layers {
        #[serde(default)]
        branches: Vec<Layer>,
        #[serde(flatten)]
        extra: Map<String, Json>,
    },
    /// The branch that a text parameter names as it starts.
    Switch {
        #[serde(default)]
        by: String,
        #[serde(default)]
        branches: Vec<Case>,
        /// For everything else.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        otherwise: Input,
        #[serde(flatten)]
        extra: Map<String, Json>,
    },
    /// All its branches at once, each as loud as a number says at any time.
    Blend {
        #[serde(default)]
        by: String,
        #[serde(default)]
        branches: Vec<Band>,
        #[serde(flatten)]
        extra: Map<String, Json>,
    },
    /// Its input a little different each time.
    Vary {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Input,
        /// Up to so much quieter.
        #[serde(default)]
        volume: f32,
        /// Up to so much higher or lower.
        #[serde(default)]
        pitch: f32,
        #[serde(flatten)]
        extra: Map<String, Json>,
    },
    /// The volume and the pitch of its input follow a number at any time.
    Follow {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Input,
        #[serde(default)]
        by: String,
        /// In between it goes evenly from one to the next.
        #[serde(default)]
        points: Vec<Point>,
        #[serde(flatten)]
        extra: Map<String, Json>,
    },
    /// Its input some seconds later: from the first to the second of them.
    Delay {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Input,
        #[serde(default)]
        seconds: [f32; 2],
        #[serde(flatten)]
        extra: Map<String, Json>,
    },
    /// Its input again and again, picked anew each time.
    Repeat {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Input,
        /// 0 is without an end.
        #[serde(default)]
        times: u32,
        /// Seconds from the end of one to the next: from the first to the
        /// second of them.
        #[serde(default)]
        gap: [f32; 2],
        #[serde(flatten)]
        extra: Map<String, Json>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Plain {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Input,
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Chance {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Input,
    /// Twice as much is picked twice as often.
    pub weight: f32,
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Input,
    pub volume: f32,
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Case {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Input,
    pub is: String,
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

/// Heard in full from the first to the second of `within`, and less up to
/// `fade` on either side.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Band {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Input,
    pub within: [f32; 2],
    pub fade: f32,
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Point {
    /// Of the parameter.
    pub at: f32,
    pub volume: f32,
    pub pitch: f32,
    #[serde(flatten)]
    pub extra: Map<String, Json>,
}

impl Default for SoundGraph {
    fn default() -> Self {
        Self {
            version: VERSION,
            parameters: Vec::new(),
            output: Output::default(),
            nodes: BTreeMap::new(),
            extra: Map::new(),
        }
    }
}

impl Default for Parameter {
    fn default() -> Self {
        Self {
            name: String::new(),
            value: Value::Number(0.0),
            range: None,
            smooth: 0.0,
            choices: Vec::new(),
            extra: Map::new(),
        }
    }
}

impl Default for Chance {
    fn default() -> Self {
        Self {
            from: None,
            weight: 1.0,
            extra: Map::new(),
        }
    }
}

impl Kind {
    /// What is connected to it, in the order it is shown.
    pub fn inputs(&self) -> Vec<&Input> {
        match self {
            Self::File { .. } | Self::Recording { .. } => Vec::new(),
            Self::Random { branches, .. } => branches.iter().map(|b| &b.from).collect(),
            Self::Turns { branches, .. } | Self::Row { branches, .. } => {
                branches.iter().map(|b| &b.from).collect()
            }
            Self::Layers { branches, .. } => branches.iter().map(|b| &b.from).collect(),
            Self::Switch {
                branches,
                otherwise,
                ..
            } => {
                let cases = branches.iter().map(|b| &b.from);
                cases.chain([otherwise]).collect()
            }
            Self::Blend { branches, .. } => branches.iter().map(|b| &b.from).collect(),
            Self::Vary { from, .. }
            | Self::Follow { from, .. }
            | Self::Delay { from, .. }
            | Self::Repeat { from, .. } => vec![from],
        }
    }

    /// [`inputs`](Self::inputs), to connect them.
    pub fn inputs_mut(&mut self) -> Vec<&mut Input> {
        match self {
            Self::File { .. } | Self::Recording { .. } => Vec::new(),
            Self::Random { branches, .. } => branches.iter_mut().map(|b| &mut b.from).collect(),
            Self::Turns { branches, .. } | Self::Row { branches, .. } => {
                branches.iter_mut().map(|b| &mut b.from).collect()
            }
            Self::Layers { branches, .. } => branches.iter_mut().map(|b| &mut b.from).collect(),
            Self::Switch {
                branches,
                otherwise,
                ..
            } => {
                let cases = branches.iter_mut().map(|b| &mut b.from);
                cases.chain([otherwise]).collect()
            }
            Self::Blend { branches, .. } => branches.iter_mut().map(|b| &mut b.from).collect(),
            Self::Vary { from, .. }
            | Self::Follow { from, .. }
            | Self::Delay { from, .. }
            | Self::Repeat { from, .. } => vec![from],
        }
    }

    /// The parameter it goes by, and whether that is a text.
    pub fn follows(&self) -> Option<(&str, bool)> {
        match self {
            Self::Switch { by, .. } => Some((by, true)),
            Self::Blend { by, .. } | Self::Follow { by, .. } => Some((by, false)),
            _ => None,
        }
    }
}

impl SoundGraph {
    pub fn parse(text: &str) -> Result<Self, String> {
        parse(text, VERSION)
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        let text = engine_fs::virtual_fs::read_to_string(path);
        Self::parse(&text.map_err(|error| error.to_string())?)
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// The parameter called `name`, by its place.
    pub fn parameter(&self, name: &str) -> Option<usize> {
        let wanted = key(name);
        let mut named = self.parameters.iter();
        named.position(|parameter| key(&parameter.name) == wanted)
    }

    /// The sound files it plays, each once.
    pub fn files(&self) -> BTreeSet<&str> {
        let files = self.nodes.values().filter_map(|node| match &node.kind {
            Kind::File { file, .. } if !file.trim().is_empty() => Some(file.as_str()),
            _ => None,
        });
        files.collect()
    }

    /// Point every file at where `to` puts it.
    pub fn move_files(&mut self, to: impl Fn(&str) -> String) {
        for node in self.nodes.values_mut() {
            if let Kind::File { file, .. } = &mut node.kind
                && !file.trim().is_empty()
            {
                *file = to(file);
            }
        }
    }

    /// Give the parameter at `at` another name, wherever the graph uses it.
    pub fn rename_parameter(&mut self, at: usize, name: &str) {
        let Some(parameter) = self.parameters.get_mut(at) else {
            return;
        };
        let old = key(&std::mem::replace(&mut parameter.name, name.to_owned()));
        for node in self.nodes.values_mut() {
            if let Kind::Switch { by, .. } | Kind::Blend { by, .. } | Kind::Follow { by, .. } =
                &mut node.kind
                && key(by) == old
            {
                name.clone_into(by);
            }
        }
    }

    /// Whether what `node` plays has `other` in it.
    pub fn reaches(&self, node: &str, other: &str) -> bool {
        let mut seen = BTreeSet::new();
        let mut open = vec![node];
        while let Some(at) = open.pop() {
            if at == other {
                return true;
            }
            if seen.insert(at)
                && let Some(node) = self.nodes.get(at)
            {
                open.extend(node.kind.inputs().into_iter().flatten().map(String::as_str));
            }
        }
        false
    }
}

/// Something to look at in a graph.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    /// Where; `None` is the output.
    pub node: Option<String>,
    pub what: Fault,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Fault {
    /// Nothing is connected to it.
    Unconnected,
    /// It is connected to itself, by way of others.
    Circle,
    /// It names no file, or no recording of the engine's.
    NoFile,
    /// It names a sound graph or a piece of music.
    GraphInGraph,
    /// It goes by a parameter that there is none of.
    NoParameter(String),
    /// It goes by a parameter that holds something else.
    OtherParameter(String),
}

/// What is wrong with `graph`: what is said of it plays silence.
#[cfg(feature = "playback")]
pub fn check(graph: &SoundGraph) -> Vec<Problem> {
    let mut problems = Vec::new();
    let mut found = |node: Option<&str>, what| {
        problems.push(Problem {
            node: node.map(str::to_owned),
            what,
        });
    };
    let is_missing = |input: &Input| !matches!(input, Some(from) if graph.nodes.contains_key(from));
    if is_missing(&graph.output.from) {
        found(None, Fault::Unconnected);
    }
    for (id, node) in &graph.nodes {
        let of = Some(id.as_str());
        let inputs = node.kind.inputs();
        let is_alone = !matches!(node.kind, Kind::File { .. } | Kind::Recording { .. })
            && inputs.iter().all(|input| is_missing(input));
        if is_alone {
            found(of, Fault::Unconnected);
        }
        if inputs
            .into_iter()
            .flatten()
            .any(|from| graph.reaches(from, id))
        {
            found(of, Fault::Circle);
        }
        match &node.kind {
            Kind::File { file, .. } if file.trim().is_empty() => found(of, Fault::NoFile),
            Kind::File { file, .. } if is_made(file) => found(of, Fault::GraphInGraph),
            Kind::Recording { recording, .. } if Bank::named(recording).is_none() => {
                found(of, Fault::NoFile);
            }
            _ => {}
        }
        if let Some((by, is_text)) = node.kind.follows() {
            let held = graph.parameter(by).map(|at| &graph.parameters[at].value);
            match held {
                None => found(of, Fault::NoParameter(by.to_owned())),
                Some(value) if matches!(value, Value::Text(_)) != is_text => {
                    found(of, Fault::OtherParameter(by.to_owned()));
                }
                Some(_) => {}
            }
        }
    }
    problems
}

/// Counts the changes to the files of graphs and music.
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// Another number once the file of a graph or of music has changed.
pub fn changes() -> u64 {
    CHANGES.load(Ordering::Acquire)
}

/// The file at `path` changed: sessions read it again as they play it next.
pub fn file_changed(path: &Path) -> bool {
    let ours = is_made(&path.to_string_lossy());
    if ours {
        CHANGES.fetch_add(1, Ordering::AcqRel);
    }
    ours
}

#[cfg(all(test, feature = "playback"))]
mod tests {
    use serde_json::json;

    use super::*;

    pub(crate) fn graph(json: Json) -> SoundGraph {
        SoundGraph::parse(&json.to_string()).unwrap()
    }

    #[test]
    fn a_graph_is_kept_as_it_was_written() {
        let steps = json!({
            "version": 1,
            "parameters": [
                {"name": "Surface", "value": "wood", "choices": ["wood", "grass"]},
                {"name": "Speed", "value": 2.0, "range": [0.0, 10.0], "smooth": 0.5},
            ],
            "output": {"from": "pick", "volume": -3.0, "at": [600.0, 0.0]},
            "nodes": {
                "pick": {
                    "at": [300.0, 0.0], "kind": "switch", "by": "Surface",
                    "branches": [{"from": "wood", "is": "wood"}, {"is": "grass"}],
                    "otherwise": "wood",
                },
                "wood": {
                    "at": [0.0, 0.0], "kind": "recording", "recording": "step_wood",
                    "volume": 0.0, "pitch": -2.0,
                },
            },
            "made by": "a tool",
        });
        let read = graph(steps.clone());
        assert_eq!(
            serde_json::from_str::<Json>(&read.to_text()).unwrap(),
            steps
        );
        assert_eq!(check(&read), []);
        // Written by hand, most can be left out.
        let short = graph(json!({
            "output": {"from": "a"}, "nodes": {"a": {"kind": "file", "file": "a.wav"}}
        }));
        assert_eq!(short.files().into_iter().collect::<Vec<_>>(), ["a.wav"]);
        assert!(SoundGraph::parse(r#"{"version": 2, "nodes": 5}"#).is_err());
        // What it plays is not known: it is not read as something else.
        let echo = r#"{"nodes": {"a": {"kind": "echo", "seconds": 1}}}"#;
        assert!(SoundGraph::parse(echo).unwrap_err().contains("`echo`"));
    }

    #[test]
    fn a_file_is_saved_to_the_letter_as_it_was() {
        let text = r#"{
  "version": 1,
  "parameters": [
    {
      "name": "Speed",
      "value": 2.1
    }
  ],
  "output": {
    "volume": 0.0,
    "at": [
      0.0,
      0.1
    ]
  },
  "nodes": {
    "a": {
      "at": [
        0.0,
        0.0
      ],
      "kind": "random",
      "branches": [
        {
          "weight": 0.7
        }
      ],
      "repeats": false
    },
    "b": {
      "at": [
        0.0,
        0.0
      ],
      "kind": "turns",
      "branches": [
        {}
      ]
    }
  }
}"#;
        assert_eq!(SoundGraph::parse(text).unwrap().to_text(), text);
    }

    #[test]
    fn what_is_wrong_is_found_where_it_is() {
        let faulty = graph(json!({
            "parameters": [{"name": "speed", "value": 1.0}],
            "output": {"from": "gone"},
            "nodes": {
                "alone": {"kind": "vary"},
                "round": {"kind": "delay", "from": "trip"},
                "trip": {"kind": "row", "branches": [{"from": "round"}]},
                "nothing": {"kind": "file"},
                "graph": {"kind": "file", "file": "other.sound"},
                "unknown": {"kind": "recording", "recording": "step_moon"},
                "text": {"kind": "switch", "by": "Speed", "otherwise": "nothing"},
                "none": {"kind": "follow", "by": "health", "from": "nothing"},
            },
        }));
        let found = check(&faulty);
        let found: Vec<_> = found.iter().map(|p| (p.node.as_deref(), &p.what)).collect();
        let want = [
            (None, Fault::Unconnected),
            (Some("alone"), Fault::Unconnected),
            (Some("graph"), Fault::GraphInGraph),
            (Some("none"), Fault::NoParameter("health".into())),
            (Some("nothing"), Fault::NoFile),
            (Some("round"), Fault::Circle),
            (Some("text"), Fault::OtherParameter("Speed".into())),
            (Some("trip"), Fault::Circle),
            (Some("unknown"), Fault::NoFile),
        ];
        assert_eq!(found, want.each_ref().map(|(node, what)| (*node, what)));
    }

    #[test]
    fn a_parameter_is_renamed_wherever_it_is_used() {
        let mut graph = graph(json!({
            "parameters": [{"name": "speed", "value": 1.0}],
            "nodes": {"a": {"kind": "follow", "by": "Speed"}, "b": {"kind": "blend", "by": "x"}},
        }));
        graph.rename_parameter(0, "Pace");
        let by = |id: &str| graph.nodes[id].kind.follows().unwrap().0;
        assert_eq!((by("a"), by("b")), ("Pace", "x"));
    }
}
