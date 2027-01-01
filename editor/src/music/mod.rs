//! The music editor: the tab that a `.music` file opens in.
//!
//! The document is the [`Music`]. Its sections are in the middle, each with
//! its layers along its bars ([`sections`]); beside them are the parameters
//! ([`parameters`](crate::parameters)) and what is selected ([`properties`]),
//! laid out by [`panel`]. It is heard without a game, and goes to another
//! section as a game would ([`preview`](crate::preview)).

mod edit;
mod panel;
mod properties;
mod sections;
mod waves;
mod words;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use audio_component::cue::Cue;
use audio_component::graph::Parameter;
use audio_component::music::Music;
use audio_component::score::{Score, Sounding, Whereabouts};
use serde_json::Value;

pub use edit::new;
pub use panel::MusicPanel;

use crate::cook::MadeOfFiles;
use crate::document::{Content, with_ids, without_ids};
use crate::form::Parametric;
use crate::preview::Audible;

const LISTS: [&str; 2] = ["parameters", "sections"];

impl Content for Music {
    type Trial = ();
    const SHARED: &'static [&'static str] = &[
        "version",
        "tempo",
        "beats",
        "volume",
        "start",
        "parameters/**",
        "layers/**",
        "change/**",
        "rules/**",
        "sections/**",
    ];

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

impl MadeOfFiles for Music {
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
        static BUILDER: pulsar_nebula::Builder =
            crate::cook::builder::<Music>(env!("CARGO_PKG_NAME"), crate::cook::MUSIC_BUILDER);
        &BUILDER
    }
}

impl Parametric for Music {
    const NONE: &'static str = "Audio.Music.ParametersNone";

    fn parameters(&self) -> &Vec<Parameter> {
        &self.parameters
    }

    fn parameters_mut(&mut self) -> &mut Vec<Parameter> {
        &mut self.parameters
    }

    fn rename(&mut self, at: usize, name: &str) {
        self.rename_parameter(at, name);
    }
}

/// Where the music is and what of it sounds.
#[derive(Default, PartialEq)]
pub struct Heard {
    pub at: Option<Whereabouts>,
    pub layers: Vec<Sounding>,
}

impl Audible for Music {
    type Made = Score;
    type Heard = Heard;

    fn make(&self) -> Score {
        Score::new(self)
    }

    fn cue(made: Arc<Score>) -> Cue {
        Cue::of_music(made)
    }

    fn heard(cue: &Cue) -> Heard {
        cue.performance()
            .map_or_else(Heard::default, |performance| Heard {
                at: performance.whereabouts(),
                layers: performance.sounding().collect(),
            })
    }

    fn change(cue: &mut Cue, made: Arc<Score>) {
        // Otherwise it is heard when it is played again.
        cue.change_music(made);
    }
}
