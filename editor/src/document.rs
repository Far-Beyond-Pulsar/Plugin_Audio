//! A file being edited: its undo history, whether it is saved, and who is
//! shown what is not.
//!
//! Every place that shows a file shows one document: what is done in one of
//! them is seen, undone and saved in all.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::*;
use plugin_editor_api::undo::lock;
use plugin_editor_api::{SharedHistory, UndoEntry};
use rust_i18n::t;
use serde_json::Value;
use ui::button::{Button, ButtonVariants as _};
use ui::collab::{Change, ModelShare, SharedModel, share_model};
use ui::confirm::Confirmation;
use ui::{Disableable as _, IconName, Sizable as _};

/// Changes to one thing that are closer together are undone together: a drag.
const TOGETHER: Duration = Duration::from_millis(900);

/// What a document holds.
pub trait Content: Clone + PartialEq + Default + 'static {
    /// What is tried out in the editor and is not saved.
    type Trial: Default;
    /// The parts of [`shared`](Self::shared) that others get.
    const SHARED: &'static [&'static str];

    fn read(path: &Path) -> Result<Self, String>;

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
    /// Someone else's edits that are not saved.
    others: bool,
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
            match C::read(path) {
                Ok(content) => document.content = content,
                Err(error) => document.unreadable = Some(error),
            }
            document.path = Some(path.to_path_buf());
            document.share = Some(Rc::new(share_model(C::SHARED, window, cx)));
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
        }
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

    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.as_ref().filter(|_| self.can_edit()) else {
            return;
        };
        let text = self.content.to_text();
        match engine_fs::virtual_fs::write_file_atomically(path, text.as_bytes()) {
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
        match C::read(path) {
            Ok(content) => (self.content, self.unreadable) = (content, None),
            Err(error) => self.unreadable = Some(error),
        }
        lock(&self.history).clear();
        (self.others, self.failed) = (false, None);
        self.changed(cx);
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

/// What is asked before [`Document::revert`].
pub fn ask_to_revert() -> Confirmation {
    Confirmation::new(t!("Audio.Document.RevertTitle").to_string())
        .message(t!("Audio.Document.RevertText").to_string())
        .danger()
}

/// `value` with an id on every item of its `lists`: the item's name.
pub fn with_ids(mut value: Value, lists: &[&str]) -> Value {
    for list in lists {
        for item in value[*list].as_array_mut().into_iter().flatten() {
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
                item.remove("id");
            }
        }
    }
    value
}
