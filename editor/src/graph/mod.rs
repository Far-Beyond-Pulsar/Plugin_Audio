//! The sound graph editor: the tab that a `.sound` file opens in.
//!
//! The document is the [`SoundGraph`]. The [`canvas`] shows a graph made from
//! it and hands back what was done to that; beside it are the parameters
//! ([`parameters`](crate::parameters)) and what is selected ([`properties`]),
//! laid out by [`panel`]. It is heard without a game
//! ([`preview`](crate::preview)).

mod canvas;
mod edit;
mod panel;
mod properties;
mod words;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use audio_component::cue::{Cue, Graph};
use audio_component::graph::{Parameter, SoundGraph};
use serde_json::Value;

pub use panel::GraphPanel;

use crate::cook::MadeOfFiles;
use crate::document::{Content, with_ids, without_ids};
use crate::form::Parametric;
use crate::preview::Audible;

const LISTS: [&str; 1] = ["parameters"];

impl Content for SoundGraph {
    type Trial = ();
    const SHARED: &'static [&'static str] = &["version", "parameters/**", "output/**", "nodes/**"];

    fn read(path: &Path) -> Result<Self, String> {
        Self::read(path)
    }

    fn to_text(&self) -> String {
        self.to_text()
    }

    fn shared(&self) -> Value {
        with_ids(serde_json::to_value(self).unwrap_or_default(), &LISTS)
    }

    fn from_shared(value: Value) -> Result<Self, String> {
        Self::parse(&without_ids(value, &LISTS).to_string())
    }
}

impl MadeOfFiles for SoundGraph {
    fn files(&self) -> BTreeSet<&str> {
        self.files()
    }

    fn move_files(&mut self, to: fn(&str) -> String) {
        self.move_files(to);
    }

    fn parse_text(text: &str) -> Result<Self, String> {
        Self::parse(text)
    }

    fn builder() -> &'static pulsar_nebula::Builder {
        static BUILDER: pulsar_nebula::Builder = crate::cook::builder::<SoundGraph>(
            env!("CARGO_PKG_NAME"),
            crate::cook::SOUND_GRAPH_BUILDER,
        );
        &BUILDER
    }
}

impl Parametric for SoundGraph {
    const NONE: &'static str = "Audio.Graph.ParametersNone";

    fn parameters(&self) -> &Vec<Parameter> {
        &self.parameters
    }

    fn parameters_mut(&mut self) -> &mut Vec<Parameter> {
        &mut self.parameters
    }

    fn rename(&mut self, at: usize, name: &str) {
        self.rename_parameter(at, name);
    }

    fn of_the_engine() -> Vec<Parameter> {
        edit::of_the_engine()
    }
}

impl Audible for SoundGraph {
    type Made = Graph;
    /// The nodes that are heard now.
    type Heard = BTreeSet<String>;

    fn make(&self) -> Graph {
        Graph::new(self)
    }

    fn cue(made: Arc<Graph>) -> Cue {
        Cue::of(made)
    }

    fn heard(cue: &Cue) -> BTreeSet<String> {
        cue.nodes().into_iter().map(str::to_owned).collect()
    }
}

/// A new graph: one of several recordings, a little different each time. What
/// it plays is chosen next.
pub fn new() -> Value {
    serde_json::json!({
        "version": audio_component::graph::VERSION,
        "output": {"from": "vary", "at": [620.0, 40.0]},
        "nodes": {
            "vary": {"at": [420.0, 40.0], "kind": "vary", "from": "random", "volume": 2.0, "pitch": 1.0},
            "random": {"at": [240.0, 40.0], "kind": "random"},
        },
    })
}
