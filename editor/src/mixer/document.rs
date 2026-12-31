//! The mixer's file as a [`Document`]: what is tried out, which running
//! sessions play through meanwhile, and the project's own.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use audio_component::mixer::{self, MixerFile};
use gpui::*;
use serde_json::Value;

use crate::document::{Content, Document, with_ids, without_ids};

/// Where a project's mixer is made.
const NEW: &str = "assets/audio/Game.mixer";
const LISTS: [&str; 2] = ["buses", "mixes"];

/// What is not saved, by names in lower case.
#[derive(Default)]
pub struct Trial {
    /// The buses that are heard alone.
    solo: BTreeSet<String>,
    /// The saved mixes that are on.
    tried: BTreeSet<String>,
}

impl Content for MixerFile {
    type Trial = Trial;
    const SHARED: &'static [&'static str] = &["version", "buses/**", "mixes/**", "ducking/**"];

    fn read(path: &Path) -> Result<Self, String> {
        mixer::read(path)
    }

    fn parse(text: &str) -> Result<Self, String> {
        Self::parse(text)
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

    fn show(&self, trial: &Trial, path: &Path, is_saved: bool) {
        let heard = as_heard(self, trial);
        let is_file = is_saved && heard == *self;
        mixer::preview(path, (!is_file).then(|| Arc::new(heard)));
    }

    fn hide(path: &Path) {
        mixer::preview(path, None);
    }
}

/// What the open project has for a mixer.
pub enum ProjectMixer {
    File(PathBuf),
    /// It has none: the default one, which cannot be changed.
    None(MixerFile),
}

impl ProjectMixer {
    /// Looks on disk: not for the UI thread.
    pub fn find() -> Self {
        let config = engine_state::settings::global_config();
        let named = audio_component::settings::AudioConfig::from_config(config).mixer;
        match mixer::find(&named) {
            Some(path) => Self::File(path),
            None => Self::None(mixer::of_a_project_without_one()),
        }
    }
}

impl Document<MixerFile> {
    /// Give the project a mixer of its own: the default one, to change.
    /// Writes to disk; returns the mixer's file.
    pub fn create() -> Result<PathBuf, String> {
        let project = engine_state::get_project_path().ok_or("no project is open")?;
        let project = Path::new(&project);
        let path = project.join(NEW);
        if !engine_fs::virtual_fs::is_file(&path) {
            if let Some(folder) = path.parent() {
                engine_fs::virtual_fs::create_dir_all(folder).map_err(|e| e.to_string())?;
            }
            let text = mixer::of_a_project_without_one().to_text();
            engine_fs::virtual_fs::save_file(&path, text.as_bytes()).map_err(|e| e.to_string())?;
        }
        audio_component::settings::choose_mixer(engine_state::settings::global_config(), NEW)?;
        engine_state::settings::ProjectSettings::new(project)
            .ok_or("the project's settings cannot be saved")?
            .save_changed()
            .map_err(|error| error.to_string())?;
        Ok(path)
    }

    /// Hear the bus called `name` alone, with the others that are.
    pub fn toggle_solo(&mut self, name: &str, cx: &mut Context<Self>) {
        self.try_out(cx, |trial| toggle(&mut trial.solo, name));
    }

    pub fn is_solo(&self, name: &str) -> bool {
        self.trial().solo.contains(&key(name))
    }

    /// Hear the saved mix called `name` as if the game had started it.
    pub fn toggle_tried(&mut self, name: &str, cx: &mut Context<Self>) {
        self.try_out(cx, |trial| toggle(&mut trial.tried, name));
    }

    pub fn is_tried(&self, name: &str) -> bool {
        self.trial().tried.contains(&key(name))
    }
}

/// The mixer with the tried mixes on, and every bus muted that no solo bus
/// plays through.
fn as_heard(file: &MixerFile, trial: &Trial) -> MixerFile {
    let mut mixer = file.clone();
    for mix in &mut mixer.mixes {
        mix.tried = trial.tried.contains(&key(&mix.name));
    }
    let order = mixer.in_order();
    let is_solo = |place: usize| trial.solo.contains(&key(&file.buses[order[place].0].name));
    let above = |place: usize| (place > 0).then(|| file.place_of_parent(&order, place));
    let within = |place: usize, wanted: &dyn Fn(usize) -> bool| {
        std::iter::successors(Some(place), |at| above(*at)).any(wanted)
    };
    if !(0..order.len()).any(is_solo) {
        return mixer;
    }
    for place in 1..order.len() {
        let holds = (0..order.len()).any(|at| is_solo(at) && within(at, &|up| up == place));
        if !holds && !within(place, &is_solo) {
            mixer.buses[order[place].0].muted = true;
        }
    }
    mixer
}

fn key(name: &str) -> String {
    name.trim().to_lowercase()
}

fn toggle(names: &mut BTreeSet<String>, name: &str) {
    let name = key(name);
    if !names.remove(&name) {
        names.insert(name);
    }
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    use ui::collab::Change;

    use super::*;

    #[test]
    fn what_others_see_is_the_file() {
        let mixer = MixerFile::default();
        assert_eq!(mixer.shared()["buses"][1]["id"], "Music");
        assert_eq!(MixerFile::from_shared(mixer.shared()).unwrap(), mixer);

        // A change is undone and done again in what they see.
        let mut louder = mixer.clone();
        louder.buses[1].volume = 3.0;
        louder.rename_bus(2, "World");
        let change = Change::between(&mixer.shared(), &louder.shared());
        let undone = change.revert(&louder.shared());
        assert_eq!(MixerFile::from_shared(undone.clone()), Ok(mixer));
        assert_eq!(MixerFile::from_shared(change.redo(&undone)), Ok(louder));
    }

    #[test]
    fn a_solo_bus_is_heard_with_what_plays_into_it_and_what_it_plays_into() {
        let mut mixer = MixerFile::default();
        let effects = mixer.bus("Effects").unwrap();
        let interface = mixer.bus("Interface").unwrap();
        mixer.buses[interface].into = "Effects".into();
        assert_eq!(as_heard(&mixer, &Trial::default()), mixer);
        let heard = |mixer: &MixerFile, solo: &str| -> Vec<String> {
            let trial = Trial {
                solo: [solo.to_owned()].into(),
                ..Trial::default()
            };
            let mixer = as_heard(mixer, &trial);
            let heard = mixer.buses.iter().filter(|bus| !bus.muted);
            heard.map(|bus| bus.name.clone()).collect()
        };
        let all = ["Master", "Effects", "Interface"];
        assert_eq!(heard(&mixer, "effects"), all);
        assert_eq!(heard(&mixer, "interface"), all);
        mixer.buses[effects].muted = true;
        assert_eq!(
            heard(&mixer, "interface"),
            ["Master", "Interface"],
            "muted stays muted"
        );
    }
}
