//! The editor's tab: the toolbar, the canvas, and a column on either side.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use audio_component::graph::{Kind, Node, Problem, SoundGraph, check};
use gpui::*;
use graphy_gpui::Action;
use graphy_gpui::canvas::{CanvasEvent, GraphCanvas, system_fonts};
use graphy_render::{Theme, ThemeColors, Vec2};
use plugin_editor_api::{AssetPayload, Redo, Undo};
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::confirm::ConfirmHost;
use ui::dock::{DockChannel, DockItem, Panel, PanelEvent, PanelView};
use ui::workspace::Workspace;
use ui::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _, StyledExt as _,
    h_flex, v_flex,
};

use super::canvas::{self, Marks, SoundProfile};
use super::edit::{self, OUTPUT};
use super::parameters::ParametersPanel;
use super::preview::Preview;
use super::properties::PropertiesPanel;
use super::words;
use crate::document::{self, Document};

/// What the properties are of.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Selected {
    #[default]
    Output,
    Node(String),
    /// By its place in the file.
    Parameter(usize),
}

pub struct GraphPanel {
    document: Entity<Document<SoundGraph>>,
    pub preview: Entity<Preview>,
    pub selected: Selected,
    problems: Vec<Problem>,
    canvas: Entity<GraphCanvas>,
    /// The view that shows all of it, until someone moves it: the columns
    /// find their widths after the canvas is first drawn.
    framed: Option<(Vec2, (Vec2, f32))>,
    /// Nobody had put the nodes anywhere: they are once they were drawn.
    unplaced: bool,
    workspace: Option<Entity<Workspace>>,
    focus: FocusHandle,
    confirm: ConfirmHost,
    _changes: [Subscription; 3],
}

/// A column beside the canvas, which shows the panel it is `of`.
macro_rules! side_panel {
    ($name:ident, $id:literal, $title:literal $(, $fields:ident)?) => {
        pub struct $name {
            of: gpui::WeakEntity<$crate::graph::panel::GraphPanel>,
            $($fields: $crate::fields::Fields,)?
            focus: gpui::FocusHandle,
        }

        impl $name {
            pub fn new(
                of: gpui::WeakEntity<$crate::graph::panel::GraphPanel>,
                cx: &mut gpui::Context<Self>,
            ) -> Self {
                $crate::graph::panel::watch(&of, cx);
                Self {
                    of,
                    $($fields: Default::default(),)?
                    focus: cx.focus_handle(),
                }
            }
        }

        impl gpui::EventEmitter<ui::dock::PanelEvent> for $name {}

        impl gpui::Focusable for $name {
            fn focus_handle(&self, _: &gpui::App) -> gpui::FocusHandle {
                self.focus.clone()
            }
        }

        impl ui::dock::Panel for $name {
            fn panel_name(&self) -> &'static str {
                $id
            }

            /// There is no menu to open it again from.
            fn closable(&self, _: &gpui::App) -> bool {
                false
            }

            fn title(&self, _: &gpui::Window, _: &gpui::App) -> gpui::AnyElement {
                gpui::IntoElement::into_any_element(rust_i18n::t!($title).to_string())
            }
        }
    };
}
pub(super) use side_panel;

/// Draw a column again whenever the panel changes.
pub fn watch<P: 'static>(panel: &WeakEntity<GraphPanel>, cx: &mut Context<P>) {
    if let Some(panel) = panel.upgrade() {
        cx.observe(&panel, |_, _, cx| cx.notify()).detach();
    }
}

side_panel!(CanvasPanel, "sound-canvas", "Audio.Graph.Canvas");

impl Render for CanvasPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.of.upgrade().map_or_else(
            || div().into_any_element(),
            |panel| panel.update(cx, |panel, cx| panel.canvas(cx)),
        )
    }
}

fn theme(cx: &App) -> Theme {
    let theme = cx.theme();
    let opaque = |color: Hsla| {
        let color = color.to_rgb();
        [color.r, color.g, color.b, 1.0]
    };
    Theme::from_colors(&ThemeColors {
        background: opaque(theme.background),
        canvas: opaque(theme.background),
        foreground: opaque(theme.foreground),
        muted_foreground: opaque(theme.muted_foreground),
        border: opaque(theme.border),
        accent: opaque(theme.primary),
    })
}

/// `path` as the project calls it.
fn in_project(path: &str) -> String {
    let root = engine_state::get_project_path();
    let own = root.and_then(|root| {
        let own = Path::new(path).strip_prefix(root).ok()?;
        Some(own.to_string_lossy().into_owned())
    });
    own.unwrap_or_else(|| path.to_owned()).replace('\\', "/")
}

impl GraphPanel {
    pub fn new(path: &Path, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let document = Document::open(path, window, cx);
        let preview = cx.new(|_| Preview::new());
        let graph = document.read(cx).content();
        let (shown, unplaced) = (
            canvas::show(graph, &Marks::default()),
            edit::is_unplaced(graph),
        );
        let profile = Arc::new(SoundProfile {
            catalog: canvas::catalog(),
        });
        let canvas = cx.new(|cx| {
            GraphCanvas::new(shown, profile, system_fonts(), theme(cx), cx)
                .expect("the bundled canvas font parses")
        });
        let changes = [
            cx.observe(&document, |this, _, cx| this.refresh(cx)),
            cx.observe(&preview, |this, _, cx| this.draw(cx)),
            cx.subscribe(&canvas, |this, _, event: &CanvasEvent, cx| {
                this.on_canvas(event, cx);
            }),
        ];
        let mut panel = Self {
            document,
            preview,
            selected: Selected::Output,
            problems: Vec::new(),
            canvas,
            framed: None,
            unplaced,
            workspace: None,
            focus: cx.focus_handle(),
            confirm: ConfirmHost::new(cx),
            _changes: changes,
        };
        panel.refresh(cx);
        panel.make_workspace(window, cx);
        panel
    }

    fn make_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let of = cx.entity().downgrade();
        let workspace =
            cx.new(|cx| Workspace::new_with_channel("sound-graph", DockChannel(1), window, cx));
        workspace.update(cx, |workspace, cx| {
            let dock = workspace.dock_area().downgrade();
            let canvas: Arc<dyn PanelView> =
                Arc::new(cx.new(|cx| CanvasPanel::new(of.clone(), cx)));
            let parameters: Arc<dyn PanelView> =
                Arc::new(cx.new(|cx| ParametersPanel::new(of.clone(), cx)));
            let properties: Arc<dyn PanelView> =
                Arc::new(cx.new(|cx| PropertiesPanel::new(of, cx)));
            let [center, left, right] = [canvas, parameters, properties]
                .map(|panel| DockItem::tabs(vec![panel], Some(0), &dock, window, cx));
            workspace.initialize(center, Some(left), Some(right), None, window, cx);
        });
        self.workspace = Some(workspace);
    }

    pub fn document(&self) -> &Entity<Document<SoundGraph>> {
        &self.document
    }

    pub fn graph<'a>(&self, cx: &'a App) -> &'a SoundGraph {
        self.document.read(cx).content()
    }

    pub fn can_edit(&self, cx: &App) -> bool {
        self.document.read(cx).can_edit()
    }

    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    pub fn edit(
        &self,
        what: impl Into<SharedString>,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut SoundGraph),
    ) {
        self.document
            .update(cx, |document, cx| document.edit(what, cx, change));
    }

    pub fn select(&mut self, selected: Selected, cx: &mut Context<Self>) {
        let node = match &selected {
            Selected::Node(id) => Some(id.clone()),
            Selected::Output | Selected::Parameter(_) => None,
        };
        self.selected = selected;
        self.canvas
            .update(cx, |canvas, cx| canvas.select_nodes(node, cx));
        cx.notify();
    }

    /// Follow the document: what is wrong with it, and the canvas.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let graph = self.graph(cx);
        let is_gone = match &self.selected {
            Selected::Output => false,
            Selected::Node(id) => !graph.nodes.contains_key(id),
            Selected::Parameter(at) => *at >= graph.parameters.len(),
        };
        let problems = check(graph);
        self.problems = problems;
        if is_gone {
            self.selected = Selected::Output;
        }
        self.draw(cx);
    }

    fn draw(&mut self, cx: &mut Context<Self>) {
        let bad = self.problems.iter();
        let bad = bad.map(|p| p.node.clone().unwrap_or_else(|| OUTPUT.to_owned()));
        let marks = Marks {
            bad: bad.collect(),
            heard: self.preview.read(cx).heard().clone(),
        };
        let shown = canvas::show(self.graph(cx), &marks);
        self.canvas
            .update(cx, |canvas, cx| canvas.merge_graph(shown, cx));
        cx.notify();
    }

    /// `graph` with its nodes where they belong, by how large they are drawn.
    fn arranged(&self, cx: &App) -> SoundGraph {
        let mut graph = self.graph(cx).clone();
        let canvas = self.canvas.read(cx);
        edit::arrange(&mut graph, &|id| {
            let drawn = canvas.scene().node(id).map(|node| node.rect());
            drawn.map_or([140.0, 60.0], |rect| [rect.width(), rect.height()])
        });
        graph
    }

    fn arrange(&mut self, cx: &mut Context<Self>) {
        let arranged = self.arranged(cx);
        self.edit("arrange", cx, |graph| *graph = arranged);
        self.framed = None;
    }

    /// Add a node, connected to the pin that a wire was drawn from.
    pub fn add(&mut self, kind: Kind, at: Vec2, from: Option<String>, cx: &mut Context<Self>) {
        let id = edit::free_id(self.graph(cx), edit::id(&kind));
        let new = id.clone();
        self.edit("add", cx, |graph| {
            let mut kind = kind;
            edit::follow_first(&mut kind, graph);
            // It takes the place that the wire was drawn to.
            match kind.inputs_mut().into_iter().next() {
                _ if from.is_none() => {}
                Some(input) => *input = from,
                None => edit::add_branch(&mut kind, from),
            }
            let node = Node {
                at: [at.x, at.y],
                kind,
            };
            graph.nodes.insert(new, node);
        });
        self.select(Selected::Node(id), cx);
    }

    fn on_canvas(&mut self, event: &CanvasEvent, cx: &mut Context<Self>) {
        match event {
            CanvasEvent::Edited { .. } => {
                let mut graph = self.graph(cx).clone();
                canvas::read(self.canvas.read(cx).graph(), &mut graph);
                self.edit("canvas", cx, |held| *held = graph);
            }
            CanvasEvent::SelectionChanged => {
                let mut nodes = self.canvas.read(cx).controller().selection.nodes.iter();
                self.selected = match (nodes.next(), nodes.next()) {
                    (Some(id), None) if id != OUTPUT => Selected::Node(id.clone()),
                    // Selecting a parameter clears the canvas.
                    (None, _) if matches!(self.selected, Selected::Parameter(_)) => return,
                    _ => Selected::Output,
                };
                cx.notify();
            }
            CanvasEvent::NodePicked {
                definition,
                graph_pos,
                source,
            } => {
                let from = source.as_ref().map(|source| source.node.clone());
                self.add(edit::made(definition), *graph_pos, from, cx);
            }
            CanvasEvent::Request(Action::NodeActivated(id)) if id != OUTPUT => {
                self.play(Some(id.clone()), cx);
            }
            CanvasEvent::Rejected(why) => tracing::warn!("audio: an edit was refused: {why}"),
            CanvasEvent::Request(_) | CanvasEvent::ViewChanged => {}
        }
    }

    /// Play the graph, or what `node` plays.
    pub fn play(&mut self, node: Option<String>, cx: &mut Context<Self>) {
        let document = self.document.downgrade();
        let now = move |cx: &App| {
            let document = document.upgrade()?;
            let mut graph = document.read(cx).content().clone();
            if let Some(node) = &node {
                graph.output.from = Some(node.clone());
                graph.output.volume = 0.0;
            }
            Some(graph)
        };
        self.preview.update(cx, |preview, cx| preview.play(now, cx));
    }

    fn play_or_stop(&mut self, cx: &mut Context<Self>) {
        if self.preview.read(cx).is_playing() {
            self.preview.update(cx, |preview, cx| preview.stop(cx));
        } else {
            self.play(None, cx);
        }
    }

    fn dropped(&mut self, dragged: &AssetPayload, at: Point<Pixels>, cx: &mut Context<Self>) {
        let is_sound = audio_component::SoundAssetPath::recordings()
            .any(|extension| dragged.extension == extension);
        if !is_sound {
            return;
        }
        let at = self.canvas.read(cx).window_to_graph(at);
        let mut kind = edit::made("file");
        if let Kind::File { file, .. } = &mut kind {
            *file = in_project(&dragged.engine_path);
        }
        self.add(kind, at, None, cx);
    }

    fn canvas(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme(cx);
        let canvas = self.canvas.clone();
        let (viewport, view) = {
            let canvas = canvas.read(cx);
            (canvas.viewport(), canvas.view())
        };
        let is_drawn = viewport.x > 1.0;
        let is_new = is_drawn && std::mem::take(&mut self.unplaced);
        if is_new {
            let arranged = self.arranged(cx);
            self.document.update(cx, |document, cx| {
                document.settle(cx, |graph| *graph = arranged);
            });
        }
        let is_due = |(size, framed)| size != viewport && framed == view;
        let frame = is_drawn && !is_new && self.framed.is_none_or(is_due);
        canvas.update(cx, |canvas, cx| {
            if canvas.theme() != &theme {
                canvas.set_theme(theme, cx);
            }
            if frame {
                canvas.frame_all(cx);
                self.framed = Some((canvas.viewport(), canvas.view()));
            }
        });
        div()
            .id("sound-canvas")
            .size_full()
            .on_drop(cx.listener(|this, dragged: &AssetPayload, window, cx| {
                this.dropped(dragged, window.mouse_position(), cx);
            }))
            .child(canvas)
            .into_any_element()
    }

    fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm
            .ask(document::ask_to_revert(), window, cx, |this, _, cx| {
                this.document.update(cx, |document, cx| document.revert(cx));
            });
    }

    fn name(&self, cx: &App) -> String {
        self.document.read(cx).name().unwrap_or_default()
    }

    /// What is wrong, most pressing first, and where.
    fn status(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let document = self.document.read(cx);
        let trouble = document.trouble();
        let first = self.problems.first();
        let (text, color) = match (trouble, first) {
            (Some(trouble), _) => (trouble, cx.theme().danger),
            (None, Some(first)) => (
                words::problem(document.content(), first),
                cx.theme().warning,
            ),
            (None, None) => (String::new(), cx.theme().muted_foreground),
        };
        let node = first.and_then(|first| first.node.clone());
        div()
            .id("sound-status")
            .flex_1()
            .min_w_0()
            .px_2()
            .truncate()
            .text_xs()
            .text_color(color)
            .on_click(cx.listener(move |this, _, _, cx| {
                let Some(node) = &node else {
                    return;
                };
                this.select(Selected::Node(node.clone()), cx);
                this.canvas
                    .update(cx, |canvas, cx| canvas.center_on(node, cx));
            }))
            .child(text)
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let revert = cx.listener(|this, _: &ClickEvent, window, cx| this.revert(window, cx));
        let buttons = Document::buttons(&self.document, revert, cx);
        let can_edit = self.can_edit(cx);
        let (is_playing, again) = {
            let preview = self.preview.read(cx);
            (preview.is_playing(), preview.again)
        };
        let (icon, tip) = if is_playing {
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
            .children(buttons)
            .child(div().px_2().text_sm().font_semibold().child(self.name(cx)))
            .child(
                Button::new("sound-play")
                    .debug_selector(|| "sound-play".to_owned())
                    .primary()
                    .small()
                    .icon(icon)
                    .tooltip(tip.to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.play_or_stop(cx))),
            )
            .child(
                Button::new("sound-again")
                    .ghost()
                    .small()
                    .icon(IconName::Repeat)
                    .selected(again)
                    .tooltip(t!("Audio.Graph.Again").to_string())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.preview.update(cx, |preview, cx| {
                            preview.again = !preview.again;
                            cx.notify();
                        });
                    })),
            )
            .child(
                Button::new("sound-add")
                    .debug_selector(|| "sound-add".to_owned())
                    .small()
                    .icon(IconName::Plus)
                    .label(t!("Audio.Graph.Add").to_string())
                    .disabled(!can_edit)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.canvas.update(cx, |canvas, cx| {
                            let ((pan, zoom), size) = (canvas.view(), canvas.viewport());
                            // To the left of the middle, where there are
                            // often none.
                            let to = [size.x * 0.25, size.y * 0.5];
                            let to = Vec2::new(to[0] / zoom - pan.x, to[1] / zoom - pan.y);
                            canvas.open_picker(Vec2::new(16.0, 16.0), to, None, cx);
                        });
                    })),
            )
            .child(
                Button::new("sound-arrange")
                    .debug_selector(|| "sound-arrange".to_owned())
                    .ghost()
                    .small()
                    .icon(IconName::Network)
                    .disabled(!can_edit)
                    .tooltip(t!("Audio.Graph.Arrange").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.arrange(cx))),
            )
            .child(
                Button::new("sound-frame")
                    .ghost()
                    .small()
                    .icon(IconName::Maximize)
                    .tooltip(t!("Audio.Graph.Frame").to_string())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.canvas.update(cx, |canvas, cx| canvas.frame_all(cx));
                    })),
            )
            .child(self.status(cx))
    }
}

impl EventEmitter<PanelEvent> for GraphPanel {}

impl Focusable for GraphPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        let asks = self.confirm.focus_handle(cx);
        asks.unwrap_or_else(|| self.focus.clone())
    }
}

impl Panel for GraphPanel {
    fn panel_name(&self) -> &'static str {
        "sound-graph"
    }

    fn title(&self, _: &Window, cx: &App) -> AnyElement {
        self.name(cx).into_any_element()
    }

    fn tab_name(&self, cx: &App) -> Option<SharedString> {
        Some(self.name(cx).into())
    }

    fn tab_icon(&self, _: &App) -> Option<IconName> {
        Some(IconName::MusicNote)
    }

    fn tab_unsaved(&self, cx: &App) -> bool {
        self.document.read(cx).is_changed()
    }

    fn panel_file_path(&self, cx: &App) -> Option<PathBuf> {
        self.document.read(cx).path().map(PathBuf::from)
    }
}

impl Render for GraphPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toolbar = self.toolbar(cx).into_any_element();
        let content = v_flex()
            .size_full()
            .key_context("SoundGraph")
            .track_focus(&self.focus)
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &Undo, _, cx| {
                this.document.update(cx, |document, cx| document.undo(cx));
            }))
            .on_action(cx.listener(|this, _: &Redo, _, cx| {
                this.document.update(cx, |document, cx| document.redo(cx));
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if key.modifiers.secondary() && key.key == "s" {
                    cx.stop_propagation();
                    this.document.update(cx, |document, cx| document.save(cx));
                }
                // A space that is typed into a field is one.
                let canvas = this.canvas.read(cx).focus_handle(cx);
                if key.key == "space"
                    && !key.modifiers.modified()
                    && (canvas.is_focused(window) || this.focus.is_focused(window))
                {
                    cx.stop_propagation();
                    this.play_or_stop(cx);
                }
            }))
            .child(toolbar)
            .child(div().flex_1().min_h_0().children(self.workspace.clone()));
        self.confirm.wrap(content)
    }
}

#[cfg(test)]
mod tests {
    // GPUI's glob brings a `test` of its own.
    use core::prelude::v1::test;
    use std::time::{Duration, Instant};

    use audio_component::graph::Value;

    use super::super::canvas::tests::steps;
    use super::*;

    fn open<'a>(
        path: &Path,
        graph: &SoundGraph,
        cx: &'a mut TestAppContext,
    ) -> (Entity<GraphPanel>, &'a mut VisualTestContext) {
        engine_fs::virtual_fs::write_file(path, graph.to_text().as_bytes()).unwrap();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let panel = cx.new(|cx| GraphPanel::new(path, window, cx));
            made = Some(panel.clone());
            ui::Root::new(panel.into(), window, cx)
        });
        draw(cx);
        (made.unwrap(), cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
        }
    }

    fn click(cx: &mut VisualTestContext, what: &'static str) {
        let bounds = cx.debug_bounds(what).expect(what);
        cx.simulate_click(bounds.center(), Modifiers::default());
        draw(cx);
    }

    fn graph(panel: &Entity<GraphPanel>, cx: &VisualTestContext) -> SoundGraph {
        panel.read_with(cx, |panel, cx| panel.graph(cx).clone())
    }

    #[gpui::test]
    fn a_file_that_nobody_arranged_is_shown_in_order_and_is_not_changed_by_that(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Steps.sound");
        let (panel, cx) = open(&path, &steps(), cx);
        assert!(!edit::is_unplaced(&graph(&panel, cx)));
        cx.update(|_, cx| assert!(!panel.read(cx).tab_unsaved(cx)));
        assert_eq!(SoundGraph::read(&path).unwrap(), steps());
    }

    #[gpui::test]
    fn a_node_is_added_to_the_wire_it_was_drawn_from_and_taken_back(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Steps.sound");
        let (panel, cx) = open(&path, &steps(), cx);
        let before = graph(&panel, cx);
        for (kind, inputs) in [("delay", 1), ("layers", 1), ("switch", 1)] {
            panel.update(cx, |panel, cx| {
                let from = Some("alone".to_owned());
                panel.add(edit::made(kind), Vec2::new(10.0, 20.0), from, cx);
            });
            draw(cx);
            let Selected::Node(id) = panel.read_with(cx, |panel, _| panel.selected.clone()) else {
                panic!("the new node is selected");
            };
            let now = graph(&panel, cx);
            let connected = now.nodes[&id].kind.inputs();
            assert_eq!(connected.into_iter().flatten().count(), inputs, "{kind}");
            let document = panel.read_with(cx, |panel, _| panel.document.clone());
            document.update(cx, |document, cx| document.undo(cx));
            draw(cx);
            assert_eq!(graph(&panel, cx), before);
        }
        // What is saved is the graph and nothing else.
        let document = panel.read_with(cx, |panel, _| panel.document.clone());
        document.update(cx, |document, cx| {
            document.redo(cx);
            document.save(cx);
        });
        assert_eq!(SoundGraph::read(&path).unwrap(), graph(&panel, cx));
        cx.update(|_, cx| assert!(!panel.read(cx).tab_unsaved(cx)));
    }

    #[gpui::test]
    fn the_settings_of_every_kind_are_drawn_and_drawing_them_changes_nothing(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut all = SoundGraph {
            parameters: edit::of_the_engine(),
            ..SoundGraph::default()
        };
        let kinds = edit::GROUPS.iter().flat_map(|(_, kinds)| kinds.iter());
        for (n, definition) in kinds.chain([&"recording:step_wood"]).enumerate() {
            let mut kind = edit::made(definition);
            edit::follow_first(&mut kind, &all);
            edit::add_branch(&mut kind, None);
            let at = [0.0, n as f32 * 200.0];
            all.nodes.insert(format!("n{n}"), Node { at, kind });
        }
        let (panel, cx) = open(&dir.path().join("All.sound"), &all, cx);
        let nodes = all.nodes.keys().cloned().map(Selected::Node);
        let parameters = (0..all.parameters.len()).map(Selected::Parameter);
        for selected in nodes.chain(parameters).chain([Selected::Output]) {
            panel.update(cx, |panel, cx| panel.select(selected.clone(), cx));
            draw(cx);
            assert_eq!(
                panel.read_with(cx, |panel, _| panel.selected.clone()),
                selected
            );
        }
        assert_eq!(graph(&panel, cx), all);
        cx.update(|_, cx| assert!(!panel.read(cx).tab_unsaved(cx)));
    }

    #[gpui::test]
    fn a_parameter_is_added_and_removed_with_its_buttons(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (panel, cx) = open(&dir.path().join("New.sound"), &steps(), cx);
        click(cx, "add-number");
        click(cx, "add-number");
        let now = graph(&panel, cx);
        assert_eq!(now.parameters.len(), 3);
        assert_ne!(now.parameters[1].name, now.parameters[2].name);
        click(cx, "parameter-0");
        let selected = panel.read_with(cx, |panel, _| panel.selected.clone());
        assert_eq!(selected, Selected::Parameter(0));
        click(cx, "remove-parameter");
        let now = graph(&panel, cx);
        assert_eq!(now.parameters.len(), 2);
        // What went by it says so.
        let wrong = panel.read_with(cx, |panel, _| panel.problems.clone());
        assert!(wrong.iter().any(|p| p.node.as_deref() == Some("pick")));
    }

    #[gpui::test]
    fn it_is_heard_without_a_game_as_the_tried_parameters_say(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let graph = SoundGraph::parse(
            &serde_json::json!({
                "parameters": [{"name": "Surface", "value": "wood"}],
                "output": {"from": "pick", "at": [400.0, 0.0], "volume": -120.0},
                "nodes": {
                    "pick": {"kind": "switch", "by": "surface", "otherwise": "other",
                        "branches": [{"from": "grass", "is": "grass"}]},
                    "grass": {"kind": "recording", "recording": "step_grass"},
                    "other": {"kind": "recording", "recording": "step_wood"},
                },
            })
            .to_string(),
        )
        .unwrap();
        // The recordings are read by a thread of the engine.
        cx.executor().allow_parking();
        let (panel, cx) = open(&dir.path().join("Step.sound"), &graph, cx);
        for (surface, wanted) in [("wood", "other"), ("grass", "grass")] {
            panel.update(cx, |panel, cx| {
                panel.preview.update(cx, |preview, cx| {
                    preview.try_out("Surface", Value::Text(surface.into()), cx);
                });
            });
            click(cx, "sound-play");
            let give_up = Instant::now() + Duration::from_secs(30);
            let mut heard = std::collections::BTreeSet::new();
            while panel.read_with(cx, |panel, cx| panel.preview.read(cx).is_playing()) {
                assert!(Instant::now() < give_up, "{surface} does not end");
                std::thread::sleep(Duration::from_millis(4));
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                heard.extend(panel.read_with(cx, |panel, cx| {
                    panel
                        .preview
                        .read(cx)
                        .heard()
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                }));
            }
            assert_eq!(heard.into_iter().collect::<Vec<_>>(), [wanted]);
            draw(cx);
        }
    }
}
