//! What the tabs of a sound graph and of music have in common: a document
//! that is heard while it is edited, with a column on either side.

use std::path::Path;
use std::sync::Arc;

use audio_component::graph::Value;
use gpui::*;
use plugin_editor_api::{Redo, Undo};
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::confirm::ConfirmHost;
use ui::dock::{DockChannel, DockItem, PanelView};
use ui::workspace::Workspace;
use ui::{ActiveTheme as _, IconName, Sizable as _, StyledExt as _, h_flex, v_flex};

use crate::document::{self, Document};
use crate::form::Parametric;
use crate::preview::{Audible, Preview};

pub struct Tab<C: Audible> {
    pub document: Entity<Document<C>>,
    pub preview: Entity<Preview<C>>,
    pub focus: FocusHandle,
    confirm: ConfirmHost,
    workspace: Option<Entity<Workspace>>,
}

/// The panel that has one.
pub trait Editor: Sized + 'static {
    type File: Parametric + Audible;

    fn tab(&self) -> &Tab<Self::File>;

    /// The parameter that is selected.
    fn parameter(&self) -> Option<usize>;

    fn select_parameter(&mut self, at: usize, cx: &mut Context<Self>);

    /// Hear what the parameter called `name` does at `value`.
    fn try_out(&self, name: &str, value: Value, cx: &mut Context<Self>) {
        let preview = self.tab().preview.clone();
        preview.update(cx, |preview, cx| preview.try_out(name, value, cx));
    }

    fn play(&mut self, cx: &mut Context<Self>);

    /// Whether a space that is typed plays it: nobody writes.
    fn is_listening(&self, window: &Window, _: &App) -> bool {
        self.tab().focus.is_focused(window)
    }
}

impl<C: Audible> Tab<C> {
    pub fn new(path: &Path, window: &mut Window, cx: &mut App) -> Self {
        Self {
            document: Document::open(path, window, cx),
            preview: cx.new(|_| Preview::new()),
            focus: cx.focus_handle(),
            confirm: ConfirmHost::new(cx),
            workspace: None,
        }
    }

    /// Put `panels` in the middle, on the left and on the right.
    pub fn lay_out(
        &mut self,
        id: &'static str,
        panels: [Arc<dyn PanelView>; 3],
        window: &mut Window,
        cx: &mut App,
    ) {
        let workspace = cx.new(|cx| Workspace::new_with_channel(id, DockChannel(1), window, cx));
        workspace.update(cx, |workspace, cx| {
            let dock = workspace.dock_area().downgrade();
            let [center, left, right] =
                panels.map(|panel| DockItem::tabs(vec![panel], Some(0), &dock, window, cx));
            workspace.initialize(center, Some(left), Some(right), None, window, cx);
        });
        self.workspace = Some(workspace);
    }

    pub fn name(&self, cx: &App) -> String {
        self.document.read(cx).name().unwrap_or_default()
    }

    /// What asks something first, then the tab.
    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        let asks = self.confirm.focus_handle(cx);
        asks.unwrap_or_else(|| self.focus.clone())
    }
}

fn play_or_stop<E: Editor>(editor: &mut E, cx: &mut Context<E>) {
    let preview = editor.tab().preview.clone();
    if preview.read(cx).is_playing() {
        preview.update(cx, |preview, cx| preview.stop(cx));
    } else if !editor.tab().document.read(cx).is_reading() {
        editor.play(cx);
    }
}

/// The left of the toolbar: the file and playing it.
pub fn toolbar<E: Editor>(editor: &E, cx: &mut Context<E>) -> Div {
    let tab = editor.tab();
    let revert = cx.listener(|this: &mut E, _: &ClickEvent, window, cx| {
        let ask = document::ask_to_revert();
        let confirm = &this.tab().confirm;
        confirm.ask(ask, window, cx, |this, _, cx| {
            let document = this.tab().document.clone();
            document.update(cx, |document, cx| document.revert(cx));
        });
    });
    let (icon, tip) = if tab.preview.read(cx).is_playing() {
        (IconName::Square, t!("Audio.Stop"))
    } else {
        (IconName::Play, t!("Audio.Graph.Play"))
    };
    h_flex()
        .flex_none()
        .h(px(44.0))
        .px_2()
        .gap_1()
        .bg(cx.theme().sidebar)
        .border_b_1()
        .border_color(cx.theme().border)
        .children(Document::buttons(&tab.document, revert, cx))
        .child(div().px_2().text_sm().font_semibold().child(tab.name(cx)))
        .child(
            Button::new("sound-play")
                .debug_selector(|| "sound-play".to_owned())
                .primary()
                .small()
                .icon(icon)
                .tooltip(tip.to_string())
                .on_click(cx.listener(|this, _, _, cx| play_or_stop(this, cx))),
        )
}

/// The right of the toolbar: what is wrong, most pressing first. `problem` is
/// the first of the content's own, and where a click on it leads.
pub fn status<E: Editor>(
    editor: &E,
    problem: Option<String>,
    show: impl Fn(&mut E, &mut Context<E>) + 'static,
    cx: &mut Context<E>,
) -> Stateful<Div> {
    let document = editor.tab().document.read(cx);
    let trouble = document.trouble();
    let reading = document
        .is_reading()
        .then(|| t!("Audio.Document.Reading").to_string());
    let (text, color) = match (trouble, problem) {
        _ if reading.is_some() => (reading.unwrap_or_default(), cx.theme().muted_foreground),
        (Some(trouble), _) => (trouble, cx.theme().danger),
        (None, Some(problem)) => (problem, cx.theme().warning),
        (None, None) => (String::new(), cx.theme().muted_foreground),
    };
    div()
        .id("sound-status")
        .flex_1()
        .min_w_0()
        .px_2()
        .truncate()
        .text_xs()
        .text_color(color)
        .on_click(cx.listener(move |this, _, _, cx| show(this, cx)))
        .child(text)
}

/// All of the tab, under `toolbar`.
pub fn frame<E: Editor>(
    editor: &E,
    context: &'static str,
    toolbar: AnyElement,
    cx: &mut Context<E>,
) -> Div {
    let tab = editor.tab();
    let content = v_flex()
        .size_full()
        .key_context(context)
        .track_focus(&tab.focus)
        .bg(cx.theme().background)
        .text_color(cx.theme().foreground)
        .on_action(cx.listener(|this: &mut E, _: &Undo, _, cx| {
            let document = this.tab().document.clone();
            document.update(cx, |document, cx| document.undo(cx));
        }))
        .on_action(cx.listener(|this: &mut E, _: &Redo, _, cx| {
            let document = this.tab().document.clone();
            document.update(cx, |document, cx| document.redo(cx));
        }))
        .on_key_down(
            cx.listener(|this: &mut E, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if key.modifiers.secondary() && key.key == "s" {
                    cx.stop_propagation();
                    let document = this.tab().document.clone();
                    document.update(cx, |document, cx| document.save(cx));
                }
                if key.key == "space" && !key.modifiers.modified() && this.is_listening(window, cx)
                {
                    cx.stop_propagation();
                    play_or_stop(this, cx);
                }
            }),
        )
        .child(toolbar)
        .child(div().flex_1().min_h_0().children(tab.workspace.clone()));
    tab.confirm.wrap(content)
}

/// Makes `$name`, which is an [`Editor`], a panel of the editor's.
macro_rules! tab {
    ($name:ty, $id:literal) => {
        impl gpui::EventEmitter<ui::dock::PanelEvent> for $name {}

        impl gpui::Focusable for $name {
            fn focus_handle(&self, cx: &gpui::App) -> gpui::FocusHandle {
                $crate::tab::Editor::tab(self).focus_handle(cx)
            }
        }

        impl ui::dock::Panel for $name {
            fn panel_name(&self) -> &'static str {
                $id
            }

            fn title(&self, _: &gpui::Window, cx: &gpui::App) -> gpui::AnyElement {
                let name = $crate::tab::Editor::tab(self).name(cx);
                gpui::IntoElement::into_any_element(name)
            }

            fn tab_name(&self, cx: &gpui::App) -> Option<gpui::SharedString> {
                Some($crate::tab::Editor::tab(self).name(cx).into())
            }

            fn tab_icon(&self, _: &gpui::App) -> Option<ui::IconName> {
                Some(ui::IconName::MusicNote)
            }

            fn tab_unsaved(&self, cx: &gpui::App) -> bool {
                $crate::tab::Editor::tab(self)
                    .document
                    .read(cx)
                    .is_changed()
            }

            fn can_save_tab(&self, cx: &gpui::App) -> bool {
                let document = $crate::tab::Editor::tab(self).document.read(cx);
                document.can_edit()
            }

            fn save_tab(&mut self, _: &mut gpui::Window, cx: &mut gpui::App) -> ui::dock::SaveTab {
                let document = $crate::tab::Editor::tab(self).document.clone();
                document.update(cx, |document, cx| document.save_then(cx))
            }

            fn panel_file_path(&self, cx: &gpui::App) -> Option<std::path::PathBuf> {
                let document = $crate::tab::Editor::tab(self).document.read(cx);
                document.path().map(std::path::PathBuf::from)
            }
        }
    };
}
pub(crate) use tab;
