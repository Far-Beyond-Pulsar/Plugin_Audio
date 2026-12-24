//! The sound graph editor: the tab that a `.sound` file opens in.
//!
//! The document is the [`SoundGraph`]. The [`canvas`] shows a graph made from
//! it and hands back what was done to that; beside it are the parameters
//! ([`parameters`]) and what is selected ([`properties`]), laid out by
//! [`panel`]. It is heard without a game ([`preview`]).

mod canvas;
mod cook;
mod edit;
mod panel;
mod parameters;
mod preview;
mod properties;
mod words;

use std::path::Path;

use audio_component::graph::SoundGraph;
use serde_json::Value;

pub use cook::cook;
pub use panel::GraphPanel;

use crate::document::{Content, with_ids, without_ids};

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
