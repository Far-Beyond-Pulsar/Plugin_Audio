//! A file being edited: its undo history, whether it is saved, and who is
//! shown what is not.
//!
//! Every place that shows a file shows one document: what is done in one of
//! them is seen, undone and saved in all.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::*;
use plugin_editor_api::undo::lock;
use plugin_editor_api::{EditsAsset, OpenAssetState, SharedHistory, UndoEntry, track_asset};
use rust_i18n::t;
use serde_json::Value;
use ui::button::{Button, ButtonVariants as _};
use ui::collab::{Change, ModelShare, SharedModel, share_model};
use ui::confirm::Confirmation;
use ui::{Disableable as _, IconName, Sizable as _};
use ui_common::in_task::InTask as _;

/// Changes to one thing that are closer together are undone together: a drag.
const TOGETHER: Duration = Duration::from_millis(900);

/// What a document holds.
pub trait Content: Clone + PartialEq + Default + Send + 'static {
    /// What is tried out in the editor and is not saved.
    type Trial: Default;
    /// The parts of [`shared`](Self::shared) that others get.
    const SHARED: &'static [&'static str];

    fn read(path: &Path) -> Result<Self, String>;

    fn parse(text: &str) -> Result<Self, String>;

    fn to_text(&self) -> String;

    /// The content for others to change it at the same time: with an id on
    /// every item of a list, so that changes to two of them are both kept.
    fn shared(&self) -> Value;

    fn from_shared(value: Value) -> Result<Self, String>;

    /// Running sessions use what the document at `path` shows. `is_saved`:
    /// its file has it.
    fn show(&self, _trial: &Self::Trial, _path: &Path, _is_saved: bool) {}

    /// The document was closed: they use the file.
    fn hide(_path: &Path) {}
}

/// One step to undo: the fields it changed.
struct Edit {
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

pub struct Document<C: Content> {
    /// `None`: there is no file, and nothing is changed.
    path: Option<PathBuf>,
    content: C,
    trial: C::Trial,
    history: SharedHistory<Edit>,
    /// Why the file could not be read. It is left alone.
    unreadable: Option<String>,
    failed: Option<String>,
    share: Option<Rc<ModelShare>>,
    /// What the file lacks and the history does not know: someone else's
    /// edits, or edits made while an older state was being written.
    others: bool,
    /// Saves handed over that are not on disk yet. Until they are, the
    /// document is unsaved.
    writing: usize,
    /// The file is being read. Nothing is changed or saved until it is, so
    /// that what arrives overwrites no edit. A newer read replaces this one,
    /// and closing the document drops it.
    reading: Option<Task<()>>,
}

/// The open documents, by file.
struct Open<C: Content>(HashMap<PathBuf, WeakEntity<Document<C>>>);

impl<C: Content> Default for Open<C> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<C: Content> Global for Open<C> {}

impl<C: Content> Document<C> {
    /// The document of the file at `path`.
    pub fn open(path: &Path, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let open = cx.default_global::<Open<C>>();
        if let Some(document) = open.0.get(path).and_then(WeakEntity::upgrade) {
            return document;
        }
        let document = cx.new(|cx| {
            cx.on_release(|this: &mut Self, _| {
                if let Some(path) = &this.path {
                    C::hide(path);
                }
            })
            .detach();
            let mut document = Self::of(C::default());
            document.path = Some(path.to_path_buf());
            document.share = Some(Rc::new(share_model(C::SHARED, window, cx)));
            track_asset(cx);
            document.read_file(cx);
            document
        });
        let open = cx.default_global::<Open<C>>();
        open.0.retain(|_, document| document.upgrade().is_some());
        open.0.insert(path.to_path_buf(), document.downgrade());
        document
    }

    /// `content`, of no file.
    pub fn of(content: C) -> Self {
        Self {
            path: None,
            content,
            trial: C::Trial::default(),
            history: SharedHistory::default(),
            unreadable: None,
            failed: None,
            share: None,
            others: false,
            writing: 0,
            reading: None,
        }
    }

    /// Whether the content is not here yet: what [`content`](Self::content)
    /// gives is a placeholder, or what is being given up.
    pub fn is_reading(&self) -> bool {
        self.reading.is_some()
    }

    pub fn content(&self) -> &C {
        &self.content
    }

    pub fn trial(&self) -> &C::Trial {
        &self.trial
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The file's, without its ending.
    pub fn name(&self) -> Option<String> {
        let name = self.path.as_ref()?.file_stem()?;
        Some(name.to_string_lossy().into_owned())
    }

    /// Why it cannot be changed or was not saved.
    pub fn trouble(&self) -> Option<String> {
        let unreadable = self.unreadable.as_ref();
        unreadable
            .map(|why| t!("Audio.Document.Unreadable", why = why).to_string())
            .or_else(|| {
                let why = self.failed.as_ref()?;
                Some(t!("Audio.Document.NotSaved", why = why).to_string())
            })
    }

    pub fn can_edit(&self) -> bool {
        self.path.is_some() && self.unreadable.is_none() && self.reading.is_none()
    }

    pub fn is_changed(&self) -> bool {
        self.writing > 0 || self.others || lock(&self.history).is_dirty()
    }

    pub fn can_undo(&self) -> bool {
        lock(&self.history).can_undo()
    }

    pub fn can_redo(&self) -> bool {
        lock(&self.history).can_redo()
    }

    /// Change the content. `what` names the thing that is changed.
    pub fn edit(
        &mut self,
        what: impl Into<SharedString>,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut C),
    ) {
        if !self.can_edit() {
            return;
        }
        let before = self.content.clone();
        change(&mut self.content);
        if self.content == before {
            return;
        }
        lock(&self.history).push(Edit {
            change: Change::between(&before.shared(), &self.content.shared()),
            what: what.into(),
            at: Instant::now(),
        });
        self.changed(cx);
    }

    /// Fill in what the file left open. It is saved with the next edit, and
    /// is none itself.
    pub fn settle(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut C)) {
        change(&mut self.content);
        cx.notify();
    }

    /// For a control of a number: it edits `what` by `set`.
    pub fn on_number(
        document: &Entity<Self>,
        what: impl Into<SharedString>,
        set: impl Fn(&mut C, f32) + 'static,
    ) -> impl Fn(f32, &mut App) + 'static {
        let (document, what) = (document.clone(), what.into());
        move |value, cx| {
            document.update(cx, |document, cx| {
                document.edit(what.clone(), cx, |content| set(content, value));
            });
        }
    }

    /// For a control of a text or a choice: it edits `what` by `set`.
    pub fn on_text(
        document: &Entity<Self>,
        what: impl Into<SharedString>,
        set: impl Fn(&mut C, &str) + 'static,
    ) -> impl Fn(&str, &mut App) + 'static {
        let (document, what) = (document.clone(), what.into());
        move |value, cx| {
            document.update(cx, |document, cx| {
                document.edit(what.clone(), cx, |content| set(content, value));
            });
        }
    }

    /// The toolbar's: save, go back to the file (`revert` asks first), undo
    /// and redo.
    pub fn buttons(
        document: &Entity<Self>,
        revert: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
        cx: &App,
    ) -> [Button; 4] {
        let now = document.read(cx);
        let changed = now.is_changed();
        let button = |id: &'static str, icon, tip: &str, enabled: bool| {
            let button = Button::new(id).icon(icon).small().disabled(!enabled);
            button.tooltip(t!(tip).to_string())
        };
        let on_click = |act: fn(&mut Self, &mut Context<Self>)| {
            let document = document.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| document.update(cx, act)
        };
        let save = button("save", IconName::FloppyDisk, "Audio.Document.Save", changed);
        let save = if changed {
            save.primary()
        } else {
            save.ghost()
        };
        [
            save.on_click(on_click(Self::save)),
            button(
                "revert",
                IconName::Refresh,
                "Audio.Document.Revert",
                changed,
            )
            .ghost()
            .on_click(revert),
            button(
                "undo",
                IconName::Undo,
                "Audio.Document.Undo",
                now.can_undo(),
            )
            .ghost()
            .on_click(on_click(Self::undo)),
            button(
                "redo",
                IconName::Redo,
                "Audio.Document.Redo",
                now.can_redo(),
            )
            .ghost()
            .on_click(on_click(Self::redo)),
        ]
    }

    /// Try something out: no edit.
    pub fn try_out(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut C::Trial)) {
        change(&mut self.trial);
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
        let content = &mut self.content;
        let replay = |edit: &mut Edit| {
            let now = content.shared();
            let next = if back {
                edit.change.revert(&now)
            } else {
                edit.change.redo(&now)
            };
            match C::from_shared(next) {
                Ok(next) => *content = next,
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

    /// Write the file, off the UI thread and after the saves asked for
    /// before. The document stays unsaved until the file has it, and when the
    /// write fails.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone().filter(|_| self.can_edit()) else {
            return;
        };
        ui_common::close_hooks::wait_for_writes_on_quit(cx);
        let content = self.content.clone();
        let text = content.to_text();
        let name = self.name().unwrap_or_default();
        self.writing += 1;
        let paths = vec![path.clone()];
        let written =
            editor_task_queue::writes::write_to(paths, format!("Save {name}"), move || {
                engine_fs::virtual_fs::write_file_atomically(&path, text.as_bytes())
                    .map_err(|error| error.to_string())
                    // Also logged: while the editor quits no document hears of it.
                    .inspect_err(|error| tracing::error!("audio: {}: {error}", path.display()))
            });
        // Held until the file has it or refused it: closing the last view does
        // not lose which.
        let document = cx.entity();
        cx.spawn(async move |_, cx| {
            let written = written
                .await
                .unwrap_or_else(|_| Err("the save did not finish".to_owned()));
            document.update(cx, |document, cx| document.saved(content, written, cx));
        })
        .detach();
        self.changed(cx);
    }

    /// The write of `content` ended.
    fn saved(&mut self, content: C, written: Result<(), String>, cx: &mut Context<Self>) {
        self.writing -= 1;
        match written {
            Ok(()) if self.content == content => {
                lock(&self.history).mark_saved();
                (self.others, self.failed) = (false, None);
            }
            // Changed since: the file has an older state than the one shown.
            Ok(()) => (self.others, self.failed) = (true, None),
            Err(error) => self.failed = Some(error),
        }
        self.changed(cx);
    }

    /// Read the file again, without what was not saved.
    pub fn revert(&mut self, cx: &mut Context<Self>) {
        self.read_file(cx);
    }

    /// Take what the file holds, read in a task, in place of the content.
    fn read_file(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let name = self.name().unwrap_or_default();
        self.reading = Some(cx.in_task(
            TaskDescription::new(format!("Read {name}"), "audio", TaskDuration::Short),
            move |_| {
                // What a save is still writing is what the file holds.
                editor_task_queue::writes::wait_for(&path);
                C::read(&path)
            },
            |this, read, cx| {
                this.reading = None;
                match read {
                    Ok(content) => (this.content, this.unreadable) = (content, None),
                    Err(error) => this.unreadable = Some(error),
                }
                lock(&this.history).clear();
                (this.others, this.failed) = (false, None);
                this.changed(cx);
            },
        ));
        cx.notify();
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = &self.path {
            self.content.show(&self.trial, path, !self.is_changed());
        }
        cx.notify();
    }
}

impl<C: Content> SharedModel for Document<C> {
    fn shared_file(&self, _: &App) -> Option<PathBuf> {
        self.path.clone().filter(|_| self.can_edit())
    }

    fn shared_snapshot(&self, _: &App) -> Option<Value> {
        self.can_edit().then(|| self.content.shared())
    }

    fn shared_apply(&mut self, model: Value, _: &mut Window, cx: &mut Context<Self>) {
        match C::from_shared(model) {
            Ok(content) if self.can_edit() && content != self.content => {
                self.content = content;
                self.others = true;
                self.changed(cx);
            }
            Ok(_) => {}
            Err(error) => tracing::warn!("audio: could not take a shared change: {error}"),
        }
    }
}

impl<C: Content> EditsAsset for Document<C> {
    fn asset_path(&self) -> Option<&Path> {
        self.path()
    }

    fn asset_state(&self, _: &App) -> OpenAssetState {
        if self.is_reading() {
            return OpenAssetState::Reading;
        }
        if let Some(why) = &self.unreadable {
            return OpenAssetState::Unreadable(why.clone());
        }
        OpenAssetState::Ready {
            text: self.content.to_text(),
            saved: !self.is_changed(),
            // While one is being written, it is an older one that failed.
            save_failed: self.failed.clone().filter(|_| self.writing == 0),
        }
    }

    fn replace_asset(&mut self, text: &str, cx: &mut Context<Self>) -> Result<(), String> {
        if !self.can_edit() {
            return Err("the file is not open for changes".to_owned());
        }
        let content = C::parse(text)?;
        self.edit("file", cx, |held| *held = content);
        self.save(cx);
        Ok(())
    }
}

/// What is asked before [`Document::revert`].
pub fn ask_to_revert() -> Confirmation {
    Confirmation::new(t!("Audio.Document.RevertTitle").to_string())
        .message(t!("Audio.Document.RevertText").to_string())
        .danger()
}

/// Where [`with_ids`] keeps an `id` that the file has itself.
const OWN_ID: &str = "@id";

/// `value` with an id on every item of its `lists`: the item's name.
pub fn with_ids(mut value: Value, lists: &[&str]) -> Value {
    for list in lists {
        for item in value[*list].as_array_mut().into_iter().flatten() {
            if let Some(own) = item.get("id").cloned() {
                item[OWN_ID] = own;
            }
            item["id"] = item["name"].clone();
        }
    }
    value
}

/// [`with_ids`] taken back.
pub fn without_ids(mut value: Value, lists: &[&str]) -> Value {
    for list in lists {
        for item in value[*list].as_array_mut().into_iter().flatten() {
            if let Some(item) = item.as_object_mut() {
                match item.remove(OWN_ID) {
                    Some(own) => item.insert("id".into(), own),
                    None => item.remove("id"),
                };
            }
        }
    }
    value
}

#[cfg(test)]
pub(crate) mod tests {
    // GPUI's glob brings a `test` of its own.
    use core::prelude::v1::test;

    use audio_component::mixer::MixerFile;
    use serde_json::json;

    use super::*;

    /// Run until the file is read: a worker thread does it.
    pub fn until_read<C: Content>(document: &Entity<Document<C>>, cx: &mut VisualTestContext) {
        let give_up = Instant::now() + Duration::from_secs(30);
        loop {
            cx.run_until_parked();
            if !document.read_with(cx, |document, _| document.is_reading()) {
                return;
            }
            assert!(Instant::now() < give_up, "the file is not read");
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    /// Run until every save has reached its document.
    pub fn until_written<C: Content>(document: &Entity<Document<C>>, cx: &mut VisualTestContext) {
        let give_up = Instant::now() + Duration::from_secs(30);
        loop {
            cx.run_until_parked();
            if document.read_with(cx, |document, _| document.writing == 0) {
                return;
            }
            assert!(Instant::now() < give_up, "the file is not written");
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    fn opened<'a>(
        path: &Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Document<MixerFile>>, &'a mut VisualTestContext) {
        with_text(path, &MixerFile::default().to_text(), cx)
    }

    /// Open the file at `path`, which has this `text`.
    pub fn with_text<'a, C: Content>(
        path: &Path,
        text: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Document<C>>, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        engine_fs::virtual_fs::write_file(path, text.as_bytes()).unwrap();
        let cx = cx.add_empty_window();
        let document = cx.update(|window, cx| Document::<C>::open(path, window, cx));
        until_read(&document, cx);
        (document, cx)
    }

    /// Put fields that nobody knows in every object of `value`, but in those
    /// called one of `but`: their fields are names of the file's own.
    pub fn add_unknown(value: &mut Value, but: &[&str]) {
        match value {
            Value::Object(fields) => {
                for (name, field) in fields.iter_mut() {
                    let is_named = but.contains(&name.as_str());
                    match field {
                        Value::Object(items) if is_named => {
                            items.values_mut().for_each(|item| add_unknown(item, but));
                        }
                        _ => add_unknown(field, but),
                    }
                }
                fields.insert("later".into(), json!({"of": [1.5, null, {"it": "x"}]}));
                fields.insert("id".into(), json!(7));
            }
            Value::Array(items) => items.iter_mut().for_each(|item| add_unknown(item, but)),
            _ => {}
        }
    }

    /// Whether `file`, with unknown fields in every part, still has all of
    /// them when it is opened, changed, saved and undone. `change` takes
    /// nothing away.
    pub fn assert_unknown_is_kept<C: Content>(
        file: &C,
        but: &[&str],
        change: fn(&mut C),
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Later");
        let value = |text: &str| serde_json::from_str::<Value>(text).unwrap();
        let mut file = value(&file.to_text());
        add_unknown(&mut file, but);
        let (document, cx) = with_text::<C>(&path, &file.to_string(), cx);
        let on_disk = || value(&engine_fs::virtual_fs::read_to_string(&path).unwrap());
        let count = |file: &Value| file.to_string().matches("\"later\"").count();

        let changed = document.update(cx, |document, cx| {
            assert_eq!(value(&document.content().to_text()), file);
            document.edit("change", cx, change);
            document.save(cx);
            value(&document.content().to_text())
        });
        until_written(&document, cx);
        assert_eq!(on_disk(), changed);
        assert_ne!(changed, file);
        assert_eq!(count(&changed), count(&file));
        document.update(cx, |document, cx| {
            document.undo(cx);
            document.save(cx);
        });
        until_written(&document, cx);
        assert_eq!(on_disk(), file);
        document.update(cx, |document, cx| {
            document.redo(cx);
            assert_eq!(value(&document.content().to_text()), changed);
        });
    }

    /// The volume of the second bus in the file.
    fn in_file(path: &Path) -> f32 {
        audio_component::mixer::read(path).unwrap().buses[1].volume
    }

    fn set_volume(
        document: &mut Document<MixerFile>,
        to: f32,
        cx: &mut Context<Document<MixerFile>>,
    ) {
        document.edit("bus.1.volume", cx, |mixer| mixer.buses[1].volume = to);
    }

    #[gpui::test]
    fn a_file_is_read_in_a_task_when_opened_and_when_reverted(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Game.mixer");
        let mut file = MixerFile::default();
        file.buses[1].volume = -6.0;
        engine_fs::virtual_fs::write_file(&path, file.to_text().as_bytes()).unwrap();
        let cx = cx.add_empty_window();
        let document = cx.update(|window, cx| Document::<MixerFile>::open(&path, window, cx));

        // Nothing was read on this thread, and the placeholder is left alone.
        document.update(cx, |document, cx| {
            assert!(document.is_reading() && !document.can_edit());
            set_volume(document, -20.0, cx);
            assert!(!document.is_changed());
        });
        until_read(&document, cx);
        document.update(cx, |document, cx| {
            assert_eq!(document.content(), &file);
            set_volume(document, -20.0, cx);
            document.revert(cx);
            assert!(document.is_reading() && !document.can_edit());
        });
        until_read(&document, cx);
        document.read_with(cx, |document, _| {
            assert_eq!(document.content(), &file);
            assert!(!document.is_changed() && !document.can_undo());
        });
    }

    #[gpui::test]
    fn a_save_is_written_off_the_ui_thread_and_unsaved_until_it_is(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Game.mixer");
        let (document, cx) = opened(&path, cx);
        // Holds the writer, so the save cannot be done yet.
        let (open, gate) = std::sync::mpsc::channel::<()>();
        drop(editor_task_queue::writes::write(
            "Hold the writer",
            move || gate.recv(),
        ));

        document.update(cx, |document, cx| {
            set_volume(document, -20.0, cx);
            document.save(cx);
            assert!(document.is_changed(), "not saved before the file has it");
        });
        assert_eq!(in_file(&path), 0.0, "nothing was written on this thread");
        // An edit meanwhile, then another save: the older lands first.
        document.update(cx, |document, cx| {
            set_volume(document, -12.0, cx);
            document.save(cx);
        });
        open.send(()).unwrap();
        until_written(&document, cx);
        assert_eq!(in_file(&path), -12.0);
        document.read_with(cx, |document, _| assert!(!document.is_changed()));
    }

    #[gpui::test]
    fn what_is_edited_while_a_save_is_written_stays_unsaved(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Game.mixer");
        let (document, cx) = opened(&path, cx);
        document.update(cx, |document, cx| {
            set_volume(document, -20.0, cx);
            document.save(cx);
            // Back to what the history calls saved, while the edit is written.
            document.undo(cx);
        });
        until_written(&document, cx);
        assert_eq!(in_file(&path), -20.0);
        document.read_with(cx, |document, _| {
            assert!(document.is_changed(), "the file differs from what is shown");
        });
    }

    #[gpui::test]
    fn a_save_that_fails_leaves_the_document_unsaved(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Game.mixer");
        let (document, cx) = opened(&path, cx);
        // A folder in the file's place: nothing can be written there.
        engine_fs::virtual_fs::delete_path(&path).unwrap();
        engine_fs::virtual_fs::create_dir_all(&path).unwrap();
        document.update(cx, |document, cx| {
            set_volume(document, -20.0, cx);
            document.save(cx);
        });
        until_written(&document, cx);
        document.read_with(cx, |document, _| {
            assert!(document.is_changed() && document.trouble().is_some());
        });
    }

    /// The file at `path` as an assistant's tools see it.
    fn state(path: &Path, cx: &mut VisualTestContext) -> (String, bool, Option<String>) {
        let editor = plugin_editor_api::AssetEditor::of::<Document<MixerFile>>();
        match cx.update(|_, cx| (editor.look)(path, cx)) {
            Some(OpenAssetState::Ready {
                text,
                saved,
                save_failed,
            }) => (text, saved, save_failed),
            other => panic!("{other:?}"),
        }
    }

    fn replace(path: &Path, text: &str, cx: &mut VisualTestContext) -> Result<(), String> {
        let editor = plugin_editor_api::AssetEditor::of::<Document<MixerFile>>();
        cx.update(|_, cx| (editor.replace)(path, text, cx))
    }

    #[gpui::test]
    fn a_file_written_by_an_assistant_is_saved_and_is_one_step_to_undo(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Game.mixer");
        let (document, cx) = opened(&path, cx);
        let before = MixerFile::default();
        assert_eq!(state(&path, cx), (before.to_text(), true, None));

        let mut wanted = before.clone();
        wanted.buses[1].volume = -6.0;
        wanted.rename_bus(2, "World");
        wanted.remove_bus(3);
        wanted.mixes.clear();
        replace(&path, &wanted.to_text(), cx).unwrap();
        assert!(!state(&path, cx).1, "not saved before the file has it");
        until_written(&document, cx);
        assert_eq!(state(&path, cx), (wanted.to_text(), true, None));
        assert_eq!(audio_component::mixer::read(&path).unwrap(), wanted);

        // The next one is a step of its own, however soon it comes.
        let mut next = wanted.clone();
        next.buses[1].volume = -9.0;
        replace(&path, &next.to_text(), cx).unwrap();
        until_written(&document, cx);
        document.update(cx, |document, cx| {
            document.undo(cx);
            assert_eq!(document.content(), &wanted);
            document.undo(cx);
            assert_eq!(document.content(), &before);
            assert!(!document.can_undo());
        });
        assert!(!state(&path, cx).1);

        assert!(replace(&path, "[", cx).is_err());
        assert_eq!(state(&path, cx).0, before.to_text());
    }

    #[gpui::test]
    fn an_assistant_hears_of_a_save_that_failed(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Game.mixer");
        let (document, cx) = opened(&path, cx);
        engine_fs::virtual_fs::delete_path(&path).unwrap();
        engine_fs::virtual_fs::create_dir_all(&path).unwrap();
        let mut wanted = MixerFile::default();
        wanted.buses[1].volume = -6.0;
        replace(&path, &wanted.to_text(), cx).unwrap();
        until_written(&document, cx);
        let (text, saved, why) = state(&path, cx);
        assert_eq!((text, saved), (wanted.to_text(), false));
        assert!(why.is_some());
    }

    #[gpui::test]
    fn reverting_reads_what_a_save_is_still_writing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Game.mixer");
        let (document, cx) = opened(&path, cx);
        document.update(cx, |document, cx| {
            set_volume(document, -20.0, cx);
            document.save(cx);
            document.revert(cx);
        });
        until_read(&document, cx);
        until_written(&document, cx);
        document.read_with(cx, |document, _| {
            assert_eq!(document.content().buses[1].volume, -20.0);
            assert!(!document.is_changed());
        });
    }
}
