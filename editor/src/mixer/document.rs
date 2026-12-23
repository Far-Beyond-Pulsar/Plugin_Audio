//! A mixer file being edited: its undo history, whether it is saved, and what
//! running sessions play through meanwhile.
//!
//! The mixer window and the file's own tab show one document, so what is done
//! in either is seen, undone and saved in both.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use audio_component::mixer::{self, MixerFile};
use gpui::*;
use plugin_editor_api::undo::lock;
use plugin_editor_api::{SharedHistory, UndoEntry};
use rust_i18n::t;
use serde_json::Value;
use ui::collab::{Change, ModelShare, SharedModel, share_model};

/// Where a project's mixer is made.
const NEW: &str = "assets/audio/Game.mixer";
/// Changes to one thing that are closer together are undone together: a drag.
const TOGETHER: Duration = Duration::from_millis(900);

/// One step to undo: the fields it changed.
pub struct Edit {
    change: Change,
    /// What was changed (`bus.2.volume`).
    what: SharedString,
    at: Instant,
}

impl UndoEntry for Edit {
    fn merge(&mut self, next: &Self) -> bool {
        let one = self.what == next.what && next.at.duration_since(self.at) < TOGETHER;
        if one {
            self.at = next.at;
            self.change.merge(&next.change);
        }
        one
    }
}

pub struct Document {
    /// `None`: the project has no mixer of its own, and nothing is changed.
    path: Option<PathBuf>,
    mixer: MixerFile,
    history: SharedHistory<Edit>,
    /// Why the file could not be read. It is left alone.
    unreadable: Option<String>,
    failed: Option<String>,
    /// The buses that are heard alone. Not saved.
    solo: BTreeSet<String>,
    /// The saved mixes that are tried out. Not saved.
    tried: BTreeSet<String>,
    share: Option<Rc<ModelShare>>,
    /// Someone else's edits that are not saved.
    others: bool,
}

/// The open documents, by file.
#[derive(Default)]
struct Open(HashMap<PathBuf, WeakEntity<Document>>);
impl Global for Open {}

impl Document {
    /// The document of the file at `path`.
    pub fn open(path: &Path, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let open = cx.default_global::<Open>();
        if let Some(document) = open.0.get(path).and_then(WeakEntity::upgrade) {
            return document;
        }
        let document = cx.new(|cx| {
            cx.on_release(|this: &mut Self, _| {
                if let Some(path) = &this.path {
                    mixer::preview(path, None);
                }
            })
            .detach();
            let mut document = Self::of(MixerFile::default());
            match mixer::read(path) {
                Ok(mixer) => document.mixer = mixer,
                Err(error) => document.unreadable = Some(error),
            }
            document.path = Some(path.to_path_buf());
            document.share = Some(Rc::new(share_model(
                &["version", "buses/**", "mixes/**", "ducking/**"],
                window,
                cx,
            )));
            document
        });
        let open = cx.default_global::<Open>();
        open.0.retain(|_, document| document.upgrade().is_some());
        open.0.insert(path.to_path_buf(), document.downgrade());
        document
    }

    /// The document of the open project's mixer: the default one, which
    /// cannot be changed, when it has none.
    pub fn of_project(window: &mut Window, cx: &mut App) -> Entity<Self> {
        let config = engine_state::settings::global_config();
        let named = audio_component::settings::AudioConfig::from_config(config).mixer;
        match mixer::find(&named) {
            Some(path) => Self::open(&path, window, cx),
            None => cx.new(|_| Self::of(mixer::of_a_project_without_one())),
        }
    }

    /// Give the project a mixer of its own: the default one, to change.
    pub fn create(window: &mut Window, cx: &mut App) -> Result<Entity<Self>, String> {
        let project = engine_state::get_project_path().ok_or("no project is open")?;
        let project = Path::new(&project);
        let path = project.join(NEW);
        if !engine_fs::virtual_fs::is_file(&path) {
            if let Some(folder) = path.parent() {
                engine_fs::virtual_fs::create_dir_all(folder).map_err(|e| e.to_string())?;
            }
            let text = mixer::of_a_project_without_one().to_text();
            engine_fs::virtual_fs::write_file(&path, text.as_bytes()).map_err(|e| e.to_string())?;
        }
        audio_component::settings::choose_mixer(engine_state::settings::global_config(), NEW)?;
        engine_state::settings::ProjectSettings::new(project)
            .ok_or("the project's settings cannot be saved")?
            .save_changed()
            .map_err(|error| error.to_string())?;
        Ok(Self::open(&path, window, cx))
    }

    fn of(mixer: MixerFile) -> Self {
        Self {
            path: None,
            mixer,
            history: SharedHistory::default(),
            unreadable: None,
            failed: None,
            solo: BTreeSet::new(),
            tried: BTreeSet::new(),
            share: None,
            others: false,
        }
    }

    pub fn mixer(&self) -> &MixerFile {
        &self.mixer
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn name(&self) -> String {
        let name = self.path.as_ref().and_then(|path| path.file_stem());
        name.map_or_else(
            || t!("Audio.Mixer.Default").to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
    }

    /// Why it cannot be changed or was not saved.
    pub fn trouble(&self) -> Option<String> {
        let unreadable = self.unreadable.as_ref();
        unreadable
            .map(|why| t!("Audio.Mixer.Unreadable", why = why).to_string())
            .or_else(|| {
                let why = self.failed.as_ref()?;
                Some(t!("Audio.Mixer.NotSaved", why = why).to_string())
            })
    }

    pub fn can_edit(&self) -> bool {
        self.path.is_some() && self.unreadable.is_none()
    }

    pub fn is_changed(&self) -> bool {
        self.others || lock(&self.history).is_dirty()
    }

    pub fn can_undo(&self) -> bool {
        lock(&self.history).can_undo()
    }

    pub fn can_redo(&self) -> bool {
        lock(&self.history).can_redo()
    }

    /// Change the mixer. `what` names the thing that is changed.
    pub fn edit(
        &mut self,
        what: impl Into<SharedString>,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut MixerFile),
    ) {
        if !self.can_edit() {
            return;
        }
        let before = self.mixer.clone();
        change(&mut self.mixer);
        if self.mixer == before {
            return;
        }
        lock(&self.history).push(Edit {
            change: Change::between(&shared(&before), &shared(&self.mixer)),
            what: what.into(),
            at: Instant::now(),
        });
        self.changed(cx);
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.step(cx, true);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.step(cx, false);
    }

    /// What others changed since stays.
    fn step(&mut self, cx: &mut Context<Self>, back: bool) {
        let mixer = &mut self.mixer;
        let replay = |edit: &mut Edit| {
            let now = shared(mixer);
            let next = if back {
                edit.change.revert(&now)
            } else {
                edit.change.redo(&now)
            };
            match from_shared(next) {
                Ok(next) => *mixer = next,
                Err(error) => tracing::warn!("audio: could not undo or redo: {error}"),
            }
            true
        };
        let mut history = lock(&self.history);
        let done = if back {
            history.undo(replay).is_some()
        } else {
            history.redo(replay).is_some()
        };
        drop(history);
        if done {
            self.changed(cx);
        }
    }

    /// Hear the bus called `name` alone, with the others that are.
    pub fn toggle_solo(&mut self, name: &str, cx: &mut Context<Self>) {
        toggle(&mut self.solo, name);
        self.changed(cx);
    }

    pub fn is_solo(&self, name: &str) -> bool {
        self.solo.contains(&key(name))
    }

    /// Hear the saved mix called `name` as if the game had started it.
    pub fn toggle_tried(&mut self, name: &str, cx: &mut Context<Self>) {
        toggle(&mut self.tried, name);
        self.changed(cx);
    }

    pub fn is_tried(&self, name: &str) -> bool {
        self.tried.contains(&key(name))
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.as_ref().filter(|_| self.can_edit()) else {
            return;
        };
        match engine_fs::virtual_fs::write_file(path, self.mixer.to_text().as_bytes()) {
            Ok(()) => {
                lock(&self.history).mark_saved();
                (self.others, self.failed) = (false, None);
            }
            Err(error) => self.failed = Some(error.to_string()),
        }
        self.changed(cx);
    }

    /// Read the file again, without what was not saved.
    pub fn revert(&mut self, cx: &mut Context<Self>) {
        let Some(path) = &self.path else {
            return;
        };
        match mixer::read(path) {
            Ok(mixer) => (self.mixer, self.unreadable) = (mixer, None),
            Err(error) => self.unreadable = Some(error),
        }
        lock(&self.history).clear();
        (self.others, self.failed) = (false, None);
        self.changed(cx);
    }

    /// Sessions play through what is on the screen.
    fn changed(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = &self.path {
            let heard = self.as_heard();
            let is_file = !self.is_changed() && heard == self.mixer;
            mixer::preview(path, (!is_file).then(|| Arc::new(heard)));
        }
        cx.notify();
    }

    /// The mixer with the tried mixes on, and every bus muted that no solo bus
    /// plays through.
    fn as_heard(&self) -> MixerFile {
        let mut mixer = self.mixer.clone();
        for mix in &mut mixer.mixes {
            mix.tried = self.is_tried(&mix.name);
        }
        let order = mixer.in_order();
        let is_solo = |place: usize| self.is_solo(&self.mixer.buses[order[place].0].name);
        let above = |place: usize| (place > 0).then(|| self.mixer.place_of_parent(&order, place));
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
}

impl SharedModel for Document {
    fn shared_file(&self, _: &App) -> Option<PathBuf> {
        self.path.clone().filter(|_| self.can_edit())
    }

    fn shared_snapshot(&self, _: &App) -> Option<Value> {
        self.can_edit().then(|| shared(&self.mixer))
    }

    fn shared_apply(&mut self, model: Value, _: &mut Window, cx: &mut Context<Self>) {
        match from_shared(model) {
            Ok(mixer) if self.can_edit() && mixer != self.mixer => {
                self.mixer = mixer;
                self.others = true;
                self.changed(cx);
            }
            Ok(_) => {}
            Err(error) => tracing::warn!("audio: could not take a shared change: {error}"),
        }
    }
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

/// The file with an id on every bus and mix, so that two people's changes to
/// two of them are both kept.
fn shared(mixer: &MixerFile) -> Value {
    let mut value = serde_json::to_value(mixer).unwrap_or_default();
    for list in ["buses", "mixes"] {
        for item in value[list].as_array_mut().into_iter().flatten() {
            item["id"] = item["name"].clone();
        }
    }
    value
}

fn from_shared(mut value: Value) -> Result<MixerFile, String> {
    for list in ["buses", "mixes"] {
        for item in value[list].as_array_mut().into_iter().flatten() {
            if let Some(item) = item.as_object_mut() {
                item.remove("id");
            }
        }
    }
    MixerFile::parse(&value.to_string())
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    use super::*;

    #[test]
    fn what_others_see_is_the_file() {
        let mixer = MixerFile::default();
        assert_eq!(shared(&mixer)["buses"][1]["id"], "Music");
        assert_eq!(from_shared(shared(&mixer)).unwrap(), mixer);

        // A change is undone and done again in what they see.
        let mut louder = mixer.clone();
        louder.buses[1].volume = 3.0;
        louder.rename_bus(2, "World");
        let change = Change::between(&shared(&mixer), &shared(&louder));
        let undone = change.revert(&shared(&louder));
        assert_eq!(from_shared(undone.clone()), Ok(mixer));
        assert_eq!(from_shared(change.redo(&undone)), Ok(louder));
    }

    #[test]
    fn a_solo_bus_is_heard_with_what_plays_into_it_and_what_it_plays_into() {
        let mut mixer = MixerFile::default();
        let effects = mixer.bus("Effects").unwrap();
        let interface = mixer.bus("Interface").unwrap();
        mixer.buses[interface].into = "Effects".into();
        let mut document = Document::of(mixer);
        assert_eq!(document.as_heard(), document.mixer);
        let heard = |document: &Document| -> Vec<String> {
            let mixer = document.as_heard();
            let heard = mixer.buses.iter().filter(|bus| !bus.muted);
            heard.map(|bus| bus.name.clone()).collect()
        };
        document.solo.insert("effects".into());
        assert_eq!(heard(&document), ["Master", "Effects", "Interface"]);
        document.solo = ["interface".to_owned()].into();
        assert_eq!(heard(&document), ["Master", "Effects", "Interface"]);
        document.mixer.buses[effects].muted = true;
        assert_eq!(
            heard(&document),
            ["Master", "Interface"],
            "muted stays muted"
        );
    }
}
