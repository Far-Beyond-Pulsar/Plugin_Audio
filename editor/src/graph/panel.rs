//! The editor's tab: the toolbar, the canvas, and a column on either side.

use std::path::Path;
use std::sync::Arc;

use audio_component::graph::{Kind, Node, Problem, SoundGraph, check};
use gpui::*;
use graphy_gpui::Action;
use graphy_gpui::canvas::{CanvasEvent, GraphCanvas, system_fonts};
use graphy_render::{Theme, ThemeColors, Vec2};
use plugin_editor_api::AssetPayload;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::dock::PanelView;
use ui::{ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _};

use super::canvas::{self, Marks, SoundProfile};
use super::edit::{self, OUTPUT};
use super::properties::PropertiesPanel;
use super::words;
use crate::column::{column, watch};
use crate::fields;
use crate::parameters::ParametersPanel;
use crate::tab::{self, Editor, Tab, tab};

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
    tab: Tab<SoundGraph>,
    pub selected: Selected,
    problems: Vec<Problem>,
    canvas: Entity<GraphCanvas>,
    /// The view that shows all of it, until someone moves it: the columns
    /// find their widths after the canvas is first drawn.
    framed: Option<(Vec2, (Vec2, f32))>,
    /// Nobody had put the nodes anywhere: they are once they were drawn.
    unplaced: bool,
    /// The file was not read yet when it was last looked at.
    awaited: bool,
    _changes: [Subscription; 3],
}

/// The middle.
struct CanvasPanel {
    of: WeakEntity<GraphPanel>,
    focus: FocusHandle,
}

column!([] CanvasPanel, "sound-canvas", "Audio.Graph.Canvas");

impl CanvasPanel {
    fn new(of: WeakEntity<GraphPanel>, cx: &mut Context<Self>) -> Self {
        watch(&of, cx);
        Self {
            of,
            focus: cx.focus_handle(),
        }
    }
}

impl Editor for GraphPanel {
    type File = SoundGraph;

    fn tab(&self) -> &Tab<SoundGraph> {
        &self.tab
    }

    fn parameter(&self) -> Option<usize> {
        match self.selected {
            Selected::Parameter(at) => Some(at),
            _ => None,
        }
    }

    fn select_parameter(&mut self, at: usize, cx: &mut Context<Self>) {
        self.select(Selected::Parameter(at), cx);
    }

    fn play(&mut self, cx: &mut Context<Self>) {
        self.play_from(None, cx);
    }

    fn is_listening(&self, window: &Window, cx: &App) -> bool {
        let canvas = self.canvas.read(cx).focus_handle(cx);
        canvas.is_focused(window) || self.tab.focus.is_focused(window)
    }
}

tab!(GraphPanel, "sound-graph");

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

impl GraphPanel {
    pub fn new(path: &Path, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tab = Tab::<SoundGraph>::new(path, window, cx);
        let document = tab.document.read(cx);
        let graph = document.content();
        let awaited = document.is_reading();
        let (shown, unplaced) = (
            canvas::show(graph, &Marks::default()),
            !awaited && edit::is_unplaced(graph),
        );
        let profile = Arc::new(SoundProfile {
            catalog: canvas::catalog(),
        });
        let canvas = cx.new(|cx| {
            GraphCanvas::new(shown, profile, system_fonts(), theme(cx), cx)
                .expect("the bundled canvas font parses")
        });
        let changes = [
            cx.observe(&tab.document, |this, _, cx| this.refresh(cx)),
            cx.observe(&tab.preview, |this, _, cx| this.draw(cx)),
            cx.subscribe(&canvas, |this, _, event: &CanvasEvent, cx| {
                this.on_canvas(event, cx);
            }),
        ];
        let mut panel = Self {
            tab,
            selected: Selected::Output,
            problems: Vec::new(),
            canvas,
            framed: None,
            unplaced,
            awaited,
            _changes: changes,
        };
        panel.refresh(cx);
        panel.lay_out(window, cx);
        panel
    }

    fn lay_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let of = cx.entity().downgrade();
        let document = self.tab.document.clone();
        let canvas = cx.new(|cx| CanvasPanel::new(of.clone(), cx));
        let parameters = cx.new(|cx| ParametersPanel::new(of.clone(), cx));
        let properties = cx.new(|cx| PropertiesPanel::new(of, document, cx));
        let panels: [Arc<dyn PanelView>; 3] =
            [Arc::new(canvas), Arc::new(parameters), Arc::new(properties)];
        self.tab.lay_out("sound-graph", panels, window, cx);
    }

    pub fn graph<'a>(&self, cx: &'a App) -> &'a SoundGraph {
        self.tab.document.read(cx).content()
    }

    pub fn can_edit(&self, cx: &App) -> bool {
        self.tab.document.read(cx).can_edit()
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
        self.tab
            .document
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
        let reading = self.tab.document.read(cx).is_reading();
        // It arrived: see whether it is arranged, and show all of it.
        if self.awaited && !reading {
            self.awaited = false;
            self.unplaced = edit::is_unplaced(self.graph(cx));
            self.framed = None;
        }
        let graph = self.graph(cx);
        let is_gone = match &self.selected {
            Selected::Output => false,
            Selected::Node(id) => !graph.nodes.contains_key(id),
            Selected::Parameter(at) => *at >= graph.parameters.len(),
        };
        let problems = if reading { Vec::new() } else { check(graph) };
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
            heard: self.tab.preview.read(cx).heard().clone(),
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
                self.play_from(Some(id.clone()), cx);
            }
            CanvasEvent::Rejected(why) => tracing::warn!("audio: an edit was refused: {why}"),
            CanvasEvent::Request(_) | CanvasEvent::ViewChanged => {}
        }
    }

    /// Play the graph, or what `node` plays.
    pub fn play_from(&mut self, node: Option<String>, cx: &mut Context<Self>) {
        let document = self.tab.document.downgrade();
        let now = move |cx: &App| {
            let document = document.upgrade()?;
            let mut graph = document.read(cx).content().clone();
            if let Some(node) = &node {
                graph.output.from = Some(node.clone());
                graph.output.volume = 0.0;
            }
            Some(graph)
        };
        self.tab
            .preview
            .update(cx, |preview, cx| preview.play(now, cx));
    }

    fn dropped(&mut self, dragged: &AssetPayload, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(sound) = fields::dragged_sound(dragged) else {
            return;
        };
        let at = self.canvas.read(cx).window_to_graph(at);
        let mut kind = edit::made("file");
        if let Kind::File { file, .. } = &mut kind {
            *file = sound;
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
            self.tab.document.update(cx, |document, cx| {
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

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can_edit = self.can_edit(cx);
        let again = self.tab.preview.read(cx).again;
        let first = self.problems.first();
        let problem = first.map(|first| words::problem(self.graph(cx), first));
        let node = first.and_then(|first| first.node.clone());
        let show = move |this: &mut Self, cx: &mut Context<Self>| {
            let Some(node) = &node else {
                return;
            };
            this.select(Selected::Node(node.clone()), cx);
            this.canvas
                .update(cx, |canvas, cx| canvas.center_on(node, cx));
        };
        tab::toolbar(self, cx)
            .child(
                Button::new("sound-again")
                    .ghost()
                    .small()
                    .icon(IconName::Repeat)
                    .selected(again)
                    .tooltip(t!("Audio.Graph.Again").to_string())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tab.preview.update(cx, |preview, cx| {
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
            .child(tab::status(self, problem, show, cx))
    }
}

impl Render for GraphPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toolbar = self.toolbar(cx).into_any_element();
        tab::frame(self, "SoundGraph", toolbar, cx)
    }
}

#[cfg(test)]
mod tests {
    // GPUI's glob brings a `test` of its own.
    use core::prelude::v1::test;
    use std::time::{Duration, Instant};

    use audio_component::graph::Value;
    use ui::dock::Panel as _;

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
        // The file is read by a worker thread.
        cx.executor().allow_parking();
        let (_, cx) = cx.add_window_view(|window, cx| {
            let panel = cx.new(|cx| GraphPanel::new(path, window, cx));
            made = Some(panel.clone());
            ui::Root::new(panel.into(), window, cx)
        });
        let panel = made.unwrap();
        let document = panel.read_with(cx, |panel, _| panel.tab.document.clone());
        crate::document::tests::until_read(&document, cx);
        draw(cx);
        (panel, cx)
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
            let document = panel.read_with(cx, |panel, _| panel.tab.document.clone());
            document.update(cx, |document, cx| document.undo(cx));
            draw(cx);
            assert_eq!(graph(&panel, cx), before);
        }
        // What is saved is the graph and nothing else.
        let document = panel.read_with(cx, |panel, _| panel.tab.document.clone());
        document.update(cx, |document, cx| {
            document.redo(cx);
            document.save(cx);
        });
        crate::document::tests::until_written(&document, cx);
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
                panel.tab.preview.update(cx, |preview, cx| {
                    preview.try_out("Surface", Value::Text(surface.into()), cx);
                });
            });
            click(cx, "sound-play");
            let give_up = Instant::now() + Duration::from_secs(30);
            let mut heard = std::collections::BTreeSet::new();
            while panel.read_with(cx, |panel, cx| panel.tab.preview.read(cx).is_playing()) {
                assert!(Instant::now() < give_up, "{surface} does not end");
                std::thread::sleep(Duration::from_millis(4));
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
                heard.extend(panel.read_with(cx, |panel, cx| {
                    panel
                        .tab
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
