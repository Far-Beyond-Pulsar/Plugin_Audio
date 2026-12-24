//! The right column: the settings of what is selected.

use audio_component::graph::{Kind, Parameter, Point, SoundGraph, Value, key};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::menu::PopupMenuItem;
use ui::switch::Switch;
use ui::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex, v_flex};

use super::edit;
use super::panel::{Selected, side_panel};
use super::parameters::tried_range;
use super::words;
use crate::document::Document;
use crate::fields::{self, Range, choice, group, range};

const WEIGHT: Range = range(0.0, 10.0, 0.5, 1, "");
const SHIFT: Range = range(0.0, 12.0, 0.1, 1, "st");
const QUIETER: Range = range(0.0, 24.0, 0.5, 1, "dB");
const WAIT: Range = range(0.0, 60.0, 0.05, 2, "s");
const TIMES: Range = range(0.0, 50.0, 1.0, 0, "");
const SMOOTH: Range = range(0.0, 5.0, 0.05, 2, "s");

side_panel!(
    PropertiesPanel,
    "sound-properties",
    "Audio.Graph.Properties",
    fields
);

/// What a number of a node is and how it is set.
struct Setting<'a> {
    /// Within the node.
    what: String,
    label: &'a str,
    range: Range,
    value: f32,
    set: Box<dyn Fn(&mut Kind, f32)>,
}

/// The two numbers of a node, or of its branch at `at`.
fn span_of(kind: &mut Kind, at: usize) -> Option<&mut [f32; 2]> {
    match kind {
        Kind::Blend { branches, .. } => branches.get_mut(at).map(|branch| &mut branch.within),
        Kind::Delay { seconds, .. } => Some(seconds),
        Kind::Repeat { gap, .. } => Some(gap),
        _ => None,
    }
}

impl PropertiesPanel {
    fn document(&self, cx: &App) -> Option<Entity<Document<SoundGraph>>> {
        let panel = self.of.upgrade()?;
        Some(panel.read(cx).document().clone())
    }

    fn row(label: impl Into<SharedString>, control: impl IntoElement, cx: &App) -> Div {
        h_flex()
            .w_full()
            .gap_2()
            .min_h(px(26.0))
            .child(
                div()
                    .w(px(84.0))
                    .flex_none()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(label.into()),
            )
            .child(div().flex_1().min_w_0().child(control))
    }

    #[allow(clippy::too_many_arguments)]
    fn number(
        &mut self,
        what: String,
        label: &str,
        range: Range,
        value: f32,
        set: impl Fn(&mut SoundGraph, f32) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(document) = self.document(cx) else {
            return div().into_any_element();
        };
        let enabled = document.read(cx).can_edit();
        let set = Document::on_number(&document, what.clone(), set);
        let number = self
            .fields
            .number(what, range, value, enabled, set, window, cx);
        Self::row(t!(label).to_string(), number, cx).into_any_element()
    }

    fn setting(
        &mut self,
        id: &str,
        setting: Setting<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Setting {
            what,
            label,
            range,
            value,
            set,
        } = setting;
        let node = id.to_owned();
        self.number(
            format!("node.{id}.{what}"),
            label,
            range,
            value,
            move |graph, value| {
                if let Some(node) = graph.nodes.get_mut(&node) {
                    set(&mut node.kind, value);
                }
            },
            window,
            cx,
        )
    }

    fn text(
        &mut self,
        what: String,
        value: &str,
        set: impl Fn(&mut SoundGraph, &str) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(document) = self.document(cx) else {
            return div().into_any_element();
        };
        let enabled = document.read(cx).can_edit();
        let set = Document::on_text(&document, what.clone(), set);
        self.fields.name(what, value, enabled, set, window, cx)
    }

    /// A switch or a button that changes the node called `id`.
    fn change(
        &self,
        id: &str,
        what: &str,
        cx: &App,
        change: impl Fn(&mut Kind) + 'static,
    ) -> impl Fn(&mut App) + 'static {
        let (document, id, what) = (
            self.document(cx),
            id.to_owned(),
            format!("node.{id}.{what}"),
        );
        move |cx| {
            if let Some(document) = &document {
                document.update(cx, |document, cx| {
                    document.edit(what.clone(), cx, |graph| {
                        if let Some(node) = graph.nodes.get_mut(&id) {
                            change(&mut node.kind);
                        }
                    });
                });
            }
        }
    }

    fn toggle(
        &self,
        id: &str,
        what: &'static str,
        label: &str,
        on: bool,
        cx: &App,
        set: fn(&mut Kind, bool),
    ) -> AnyElement {
        let change = self.change(id, what, cx, move |kind| set(kind, !on));
        Switch::new(SharedString::from(format!("{id}.{what}")))
            .checked(on)
            .small()
            .label(t!(label).to_string())
            .on_click(move |_, _, cx| change(cx))
            .into_any_element()
    }

    fn button(
        &self,
        id: &str,
        what: &str,
        icon: IconName,
        tip: &str,
        cx: &App,
        change: impl Fn(&mut Kind) + 'static,
    ) -> Button {
        let enabled = self
            .document(cx)
            .is_some_and(|document| document.read(cx).can_edit());
        let act = self.change(id, what, cx, change);
        Button::new(SharedString::from(format!("{id}.{what}")))
            .icon(icon)
            .ghost()
            .xsmall()
            .disabled(!enabled)
            .tooltip(t!(tip).to_string())
            .on_click(move |_, _, cx| act(cx))
    }

    /// Volume and pitch of a sound.
    fn tune(
        &mut self,
        id: &str,
        [volume, pitch]: [f32; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [AnyElement; 2] {
        let volume = Setting {
            what: "volume".into(),
            label: "Audio.Graph.Volume",
            range: fields::VOLUME,
            value: volume,
            set: Box::new(|kind, value| {
                if let Kind::File { volume, .. } | Kind::Recording { volume, .. } = kind {
                    *volume = value;
                }
            }),
        };
        let pitch = Setting {
            what: "pitch".into(),
            label: "Audio.Graph.Pitch",
            range: fields::PITCH,
            value: pitch,
            set: Box::new(|kind, value| {
                if let Kind::File { pitch, .. } | Kind::Recording { pitch, .. } = kind {
                    *pitch = value;
                }
            }),
        };
        [volume, pitch].map(|setting| self.setting(id, setting, window, cx))
    }

    /// Two numbers, from and to.
    #[allow(clippy::too_many_arguments)]
    fn span(
        &mut self,
        id: &str,
        what: &str,
        range: Range,
        value: [f32; 2],
        branch: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [AnyElement; 2] {
        [(0, "Audio.Graph.From"), (1, "Audio.Graph.To")].map(|(end, label)| {
            let setting = Setting {
                what: format!("{what}.{end}"),
                label,
                range,
                value: value[end],
                set: Box::new(move |kind, value| {
                    if let Some(span) = span_of(kind, branch) {
                        span[end] = value;
                        // The other end goes along when it is met.
                        let other = 1 - end;
                        if span[0] > span[1] {
                            span[other] = value;
                        }
                    }
                }),
            };
            self.setting(id, setting, window, cx)
        })
    }

    /// The parameter that a node goes by.
    fn by(&self, id: &str, now: &str, is_text: bool, graph: &SoundGraph, cx: &App) -> AnyElement {
        let fits = |p: &&Parameter| matches!(p.value, Value::Text(_)) == is_text;
        let own = graph.parameters.iter().filter(fits).cloned();
        // Those of the engine are added as they are chosen.
        let engine = edit::of_the_engine();
        let missing = engine.iter().filter(fits);
        let missing = missing.filter(|p| graph.parameter(&p.name).is_none());
        let offered: Vec<Parameter> = own.chain(missing.cloned()).collect();
        let (document, id) = (self.document(cx), id.to_owned());
        let shown = if now.trim().is_empty() {
            t!("Audio.Graph.Choose").to_string()
        } else {
            now.to_owned()
        };
        let current = key(now);
        let picker = Button::new("by")
            .debug_selector(|| "sound-by".to_owned())
            .label(shown)
            .dropdown_caret(true)
            .outline()
            .small()
            .dropdown_menu_with_anchor(Corner::TopLeft, move |menu, _, _| {
                offered.iter().fold(menu, |menu, parameter| {
                    let (document, id, parameter) =
                        (document.clone(), id.clone(), parameter.clone());
                    let item = PopupMenuItem::new(parameter.name.clone())
                        .checked(key(&parameter.name) == current);
                    menu.item(item.on_click(move |_, _, cx| {
                        let Some(document) = &document else {
                            return;
                        };
                        document.update(cx, |document, cx| {
                            document.edit(format!("node.{id}.by"), cx, |graph| {
                                if graph.parameter(&parameter.name).is_none() {
                                    graph.parameters.push(parameter.clone());
                                }
                                if let Some(node) = graph.nodes.get_mut(&id) {
                                    edit::follow(&mut node.kind, &parameter);
                                }
                            });
                        });
                    }))
                })
            });
        Self::row(t!("Audio.Graph.Follows").to_string(), picker, cx).into_any_element()
    }

    /// One of the branches or points of a node, with a button that takes it
    /// away.
    fn item(
        &self,
        id: &str,
        at: usize,
        title: String,
        settings: Vec<AnyElement>,
        remove: impl Fn(&mut Kind) + 'static,
        cx: &App,
    ) -> AnyElement {
        let what = format!("remove.{at}");
        let remove = self.button(id, &what, IconName::Trash, "Audio.Graph.Remove", cx, remove);
        v_flex()
            .pt_2()
            .gap_1()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .gap_1()
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(title))
                    .child(remove),
            )
            .children(settings)
            .into_any_element()
    }

    /// What is connected to a branch.
    fn connected(graph: &SoundGraph, from: Option<&String>) -> String {
        let node = from.and_then(|from| graph.nodes.get(from));
        node.map_or_else(
            || t!("Audio.Graph.Silence").to_string(),
            |node| words::title(&node.kind),
        )
    }

    /// The branches of a node: each with what it is connected to and its
    /// settings, and a button for one more.
    fn branches(
        &mut self,
        id: &str,
        graph: &SoundGraph,
        kind: &Kind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut items = Vec::new();
        let otherwise = usize::from(matches!(kind, Kind::Switch { .. }));
        let inputs = kind.inputs();
        for (at, from) in inputs.iter().enumerate().take(inputs.len() - otherwise) {
            let mut settings = self.branch(id, at, graph, kind, window, cx);
            if at > 0 && matches!(kind, Kind::Row { .. } | Kind::Turns { .. }) {
                let raise = self.button(
                    id,
                    &format!("raise.{at}"),
                    IconName::ArrowUp,
                    "Audio.Graph.Raise",
                    cx,
                    move |kind| edit::raise_branch(kind, at),
                );
                settings.push(h_flex().child(raise).into_any_element());
            }
            let title = format!("{}. {}", at + 1, Self::connected(graph, from.as_ref()));
            let remove = move |kind: &mut Kind| edit::remove_branch(kind, at);
            items.push(self.item(id, at, title, settings, remove, cx));
        }
        let add = self
            .button(
                id,
                "branch",
                IconName::Plus,
                "Audio.Graph.AddBranch",
                cx,
                |kind| {
                    edit::add_branch(kind, None);
                },
            )
            .label(t!("Audio.Graph.AddBranch").to_string());
        items.push(h_flex().pt_2().child(add).into_any_element());
        items
    }

    fn branch(
        &mut self,
        id: &str,
        at: usize,
        graph: &SoundGraph,
        kind: &Kind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        match kind {
            Kind::Random { branches, .. } => {
                let weight = Setting {
                    what: format!("weight.{at}"),
                    label: "Audio.Graph.Weight",
                    range: WEIGHT,
                    value: branches[at].weight,
                    set: Box::new(move |kind, value| {
                        if let Kind::Random { branches, .. } = kind
                            && let Some(branch) = branches.get_mut(at)
                        {
                            branch.weight = value;
                        }
                    }),
                };
                vec![self.setting(id, weight, window, cx)]
            }
            Kind::Layers { branches } => {
                let volume = Setting {
                    what: format!("layer.{at}"),
                    label: "Audio.Graph.Volume",
                    range: fields::VOLUME,
                    value: branches[at].volume,
                    set: Box::new(move |kind, value| {
                        if let Kind::Layers { branches } = kind
                            && let Some(branch) = branches.get_mut(at)
                        {
                            branch.volume = value;
                        }
                    }),
                };
                vec![self.setting(id, volume, window, cx)]
            }
            Kind::Switch { by, branches, .. } => {
                let choices = graph.parameter(by).map(|at| &graph.parameters[at].choices);
                vec![self.case(id, at, &branches[at].is, choices, window, cx)]
            }
            Kind::Blend { branches, .. } => {
                let what = format!("within.{at}");
                let mut settings = Vec::from(self.span(
                    id,
                    &what,
                    fields::FREE,
                    branches[at].within,
                    at,
                    window,
                    cx,
                ));
                let fade = Setting {
                    what: format!("fade.{at}"),
                    label: "Audio.Graph.Fade",
                    range: fields::FREE,
                    value: branches[at].fade,
                    set: Box::new(move |kind, value| {
                        if let Kind::Blend { branches, .. } = kind
                            && let Some(branch) = branches.get_mut(at)
                        {
                            branch.fade = value.max(0.0);
                        }
                    }),
                };
                settings.push(self.setting(id, fade, window, cx));
                settings
            }
            _ => Vec::new(),
        }
    }

    /// The text that a branch of a switch is for.
    fn case(
        &mut self,
        id: &str,
        at: usize,
        is: &str,
        choices: Option<&Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let node = id.to_owned();
        let what = format!("node.{id}.is.{at}");
        let set = move |graph: &mut SoundGraph, text: &str| {
            let node = graph.nodes.get_mut(&node);
            if let Some(Kind::Switch { branches, .. }) = node.map(|node| &mut node.kind)
                && let Some(branch) = branches.get_mut(at)
            {
                text.clone_into(&mut branch.is);
            }
        };
        let control = match (choices, self.document(cx)) {
            (Some(choices), Some(document)) if !choices.is_empty() => {
                let enabled = document.read(cx).can_edit();
                let set = Document::on_text(&document, what.clone(), set);
                choice(what, is, choices.clone(), enabled, set)
            }
            _ => self.text(what, is, set, window, cx),
        };
        Self::row(t!("Audio.Graph.When").to_string(), control, cx).into_any_element()
    }

    /// The points of a curve: what the volume and the pitch are where.
    fn points(
        &mut self,
        id: &str,
        points: &[Point],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        type Set = fn(&mut Point) -> &mut f32;
        let mut items = Vec::new();
        for (n, point) in points.iter().enumerate() {
            let numbers: [(&str, &str, Range, f32, Set); 3] = [
                ("at", "Audio.Graph.At", fields::FREE, point.at, |p| {
                    &mut p.at
                }),
                (
                    "volume",
                    "Audio.Graph.Volume",
                    fields::VOLUME,
                    point.volume,
                    |p| &mut p.volume,
                ),
                (
                    "pitch",
                    "Audio.Graph.Pitch",
                    fields::PITCH,
                    point.pitch,
                    |p| &mut p.pitch,
                ),
            ];
            let numbers = numbers.map(|(what, label, range, value, of)| {
                let setting = Setting {
                    what: format!("point.{n}.{what}"),
                    label,
                    range,
                    value,
                    set: Box::new(move |kind, value| {
                        if let Kind::Follow { points, .. } = kind
                            && let Some(point) = points.get_mut(n)
                        {
                            *of(point) = value;
                        }
                    }),
                };
                self.setting(id, setting, window, cx)
            });
            let title = t!("Audio.Graph.Point", n = n + 1).to_string();
            let remove = move |kind: &mut Kind| {
                if let Kind::Follow { points, .. } = kind
                    && n < points.len()
                {
                    points.remove(n);
                }
            };
            items.push(self.item(id, n, title, numbers.into(), remove, cx));
        }
        let add = self
            .button(
                id,
                "point",
                IconName::Plus,
                "Audio.Graph.AddPoint",
                cx,
                |kind| {
                    if let Kind::Follow { points, .. } = kind {
                        let last = points.last().copied().unwrap_or_default();
                        let at = last.at + 1.0;
                        points.push(Point { at, ..last });
                    }
                },
            )
            .label(t!("Audio.Graph.AddPoint").to_string());
        items.push(h_flex().pt_2().child(add).into_any_element());
        items
    }

    fn node(
        &mut self,
        id: &str,
        graph: &SoundGraph,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(node) = graph.nodes.get(id) else {
            return div();
        };
        let kind = &node.kind;
        let settings: Vec<AnyElement> = match kind {
            Kind::File {
                file,
                volume,
                pitch,
                looping,
            } => {
                let mut settings = Vec::new();
                if let Some(document) = self.document(cx) {
                    let (what, node) = (format!("node.{id}.file"), id.to_owned());
                    let enabled = document.read(cx).can_edit();
                    let set = Document::on_text(&document, what.clone(), move |graph, path| {
                        let node = graph.nodes.get_mut(&node);
                        if let Some(Kind::File { file, .. }) = node.map(|node| &mut node.kind) {
                            path.clone_into(file);
                        }
                    });
                    let picker = self.fields.recording(what, file, enabled, set, window, cx);
                    let label = t!("Audio.Graph.File").to_string();
                    settings.push(Self::row(label, picker, cx).into_any_element());
                }
                settings.extend(self.tune(id, [*volume, *pitch], window, cx));
                settings.push(self.toggle(
                    id,
                    "looping",
                    "Audio.Loop",
                    *looping,
                    cx,
                    |kind, on| {
                        if let Kind::File { looping, .. } = kind {
                            *looping = on;
                        }
                    },
                ));
                settings
            }
            Kind::Recording { volume, pitch, .. } => {
                self.tune(id, [*volume, *pitch], window, cx).into()
            }
            Kind::Random { repeats, .. } => {
                let mut settings = vec![self.toggle(
                    id,
                    "repeats",
                    "Audio.Graph.Repeats",
                    *repeats,
                    cx,
                    |kind, on| {
                        if let Kind::Random { repeats, .. } = kind {
                            *repeats = on;
                        }
                    },
                )];
                settings.extend(self.branches(id, graph, kind, window, cx));
                settings
            }
            Kind::Turns { .. } | Kind::Row { .. } | Kind::Layers { .. } => {
                self.branches(id, graph, kind, window, cx)
            }
            Kind::Switch { by, .. } => {
                let mut settings = vec![self.by(id, by, true, graph, cx)];
                settings.extend(self.branches(id, graph, kind, window, cx));
                settings
            }
            Kind::Blend { by, .. } => {
                let mut settings = vec![self.by(id, by, false, graph, cx)];
                settings.extend(self.branches(id, graph, kind, window, cx));
                settings
            }
            Kind::Vary { volume, pitch, .. } => {
                let volume = Setting {
                    what: "volume".into(),
                    label: "Audio.Graph.Quieter",
                    range: QUIETER,
                    value: volume.abs(),
                    set: Box::new(|kind, value| {
                        if let Kind::Vary { volume, .. } = kind {
                            *volume = value;
                        }
                    }),
                };
                let pitch = Setting {
                    what: "pitch".into(),
                    label: "Audio.Graph.Shift",
                    range: SHIFT,
                    value: pitch.abs(),
                    set: Box::new(|kind, value| {
                        if let Kind::Vary { pitch, .. } = kind {
                            *pitch = value;
                        }
                    }),
                };
                let settings = [volume, pitch];
                settings
                    .map(|setting| self.setting(id, setting, window, cx))
                    .into()
            }
            Kind::Follow { by, points, .. } => {
                let mut settings = vec![self.by(id, by, false, graph, cx)];
                settings.extend(self.points(id, points, window, cx));
                settings
            }
            Kind::Delay { seconds, .. } => self
                .span(id, "seconds", WAIT, *seconds, 0, window, cx)
                .into(),
            Kind::Repeat { times, gap, .. } => {
                let times = Setting {
                    what: "times".into(),
                    label: "Audio.Graph.HowOften",
                    range: TIMES,
                    value: *times as f32,
                    set: Box::new(|kind, value| {
                        if let Kind::Repeat { times, .. } = kind {
                            *times = value.round() as u32;
                        }
                    }),
                };
                let mut settings = vec![self.setting(id, times, window, cx)];
                settings.push(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("Audio.Graph.GapAbout").to_string())
                        .into_any_element(),
                );
                settings.extend(self.span(id, "gap", WAIT, *gap, 0, window, cx));
                settings
            }
        };
        let (of, node) = (self.of.clone(), id.to_owned());
        let play = Button::new("play-node")
            .debug_selector(|| "sound-play-node".to_owned())
            .icon(IconName::Play)
            .ghost()
            .xsmall()
            .tooltip(t!("Audio.Graph.PlayNode").to_string())
            .on_click(move |_, _, cx| {
                let _ = of.update(cx, |panel, cx| panel.play(Some(node.clone()), cx));
            });
        group(words::title(kind))
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .pb_2()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(words::help(kind)),
                    )
                    .child(play),
            )
            .children(settings)
    }

    fn parameter(
        &mut self,
        at: usize,
        graph: &SoundGraph,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(parameter) = graph.parameters.get(at) else {
            return div();
        };
        let what = |field: &str| format!("parameter.{at}.{field}");
        let rename = move |graph: &mut SoundGraph, name: &str| {
            // Another's name would join the two.
            if graph.parameter(name).is_none_or(|there| there == at) {
                graph.rename_parameter(at, name);
            }
        };
        let name = self.text(what("name"), &parameter.name, rename, window, cx);
        let mut settings =
            vec![Self::row(t!("Audio.Graph.Name").to_string(), name, cx).into_any_element()];
        match &parameter.value {
            Value::Number(value) => {
                let shown = tried_range(parameter);
                let field = format!("value.{}.{}", shown.min, shown.max);
                settings.push(self.number(
                    what(&field),
                    "Audio.Graph.Usually",
                    shown,
                    *value,
                    move |graph, value| {
                        if let Some(parameter) = graph.parameters.get_mut(at) {
                            parameter.value = Value::Number(value);
                        }
                    },
                    window,
                    cx,
                ));
                let ends = [(0, "Audio.Graph.From"), (1, "Audio.Graph.To")];
                let held = parameter.range.unwrap_or([0.0, 1.0]);
                for (end, label) in ends {
                    settings.push(self.number(
                        what(&format!("range.{end}")),
                        label,
                        fields::FREE,
                        held[end],
                        move |graph, value| {
                            if let Some(parameter) = graph.parameters.get_mut(at) {
                                parameter.range.get_or_insert([0.0, 1.0])[end] = value;
                            }
                        },
                        window,
                        cx,
                    ));
                }
                settings.push(self.number(
                    what("smooth"),
                    "Audio.Graph.Smooth",
                    SMOOTH,
                    parameter.smooth,
                    move |graph, value| {
                        if let Some(parameter) = graph.parameters.get_mut(at) {
                            parameter.smooth = value;
                        }
                    },
                    window,
                    cx,
                ));
            }
            Value::Text(value) => {
                let set = move |graph: &mut SoundGraph, text: &str| {
                    if let Some(parameter) = graph.parameters.get_mut(at) {
                        parameter.value = Value::Text(text.to_owned());
                    }
                };
                let usually = self.text(what("value"), value, set, window, cx);
                let label = t!("Audio.Graph.Usually").to_string();
                settings.push(Self::row(label, usually, cx).into_any_element());
                let set = move |graph: &mut SoundGraph, text: &str| {
                    if let Some(parameter) = graph.parameters.get_mut(at) {
                        let choices = text.split(',').map(str::trim);
                        let choices = choices.filter(|choice| !choice.is_empty());
                        parameter.choices = choices.map(str::to_owned).collect();
                    }
                };
                let now = parameter.choices.join(", ");
                let choices = self.text(what("choices"), &now, set, window, cx);
                let label = t!("Audio.Graph.Choices").to_string();
                settings.push(Self::row(label, choices, cx).into_any_element());
            }
        }
        let known = key(&parameter.name);
        let is_engine = edit::of_the_engine().iter().any(|p| p.name == known);
        let about = if is_engine {
            t!("Audio.Graph.FromEngine")
        } else {
            t!("Audio.Graph.FromGame")
        };
        let document = self.document(cx);
        let enabled = document.as_ref().is_some_and(|d| d.read(cx).can_edit());
        group(parameter.name.clone())
            .child(
                div()
                    .pb_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(about.to_string()),
            )
            .children(settings)
            .child(
                h_flex().pt_2().child(
                    Button::new("remove-parameter")
                        .debug_selector(|| "remove-parameter".to_owned())
                        .icon(IconName::Trash)
                        .label(t!("Audio.Graph.Remove").to_string())
                        .ghost()
                        .small()
                        .disabled(!enabled)
                        .when_some(document, |button, document| {
                            button.on_click(move |_, _, cx| {
                                document.update(cx, |document, cx| {
                                    document.edit("parameter.remove", cx, |graph| {
                                        graph.parameters.remove(at);
                                    });
                                });
                            })
                        }),
                ),
            )
    }

    fn output(&mut self, graph: &SoundGraph, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let volume = self.number(
            "output.volume".into(),
            "Audio.Graph.Volume",
            fields::VOLUME,
            graph.output.volume,
            |graph, value| graph.output.volume = value,
            window,
            cx,
        );
        group(words::output())
            .child(
                div()
                    .pb_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("Audio.Graph.OutputAbout").to_string()),
            )
            .child(volume)
    }
}

impl Render for PropertiesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(panel) = self.of.upgrade() else {
            return div().into_any_element();
        };
        let (graph, selected) = {
            let panel = panel.read(cx);
            (panel.graph(cx).clone(), panel.selected.clone())
        };
        let node = match &selected {
            Selected::Node(id) => Some(id.clone()),
            Selected::Output | Selected::Parameter(_) => None,
        };
        let faults: Vec<String> = panel
            .read(cx)
            .problems()
            .iter()
            .filter(|problem| problem.node == node)
            .map(|problem| words::problem(&graph, problem))
            .collect();
        let is_parameter = matches!(selected, Selected::Parameter(_));
        let shown = match &selected {
            Selected::Output => self.output(&graph, window, cx),
            Selected::Node(id) => self.node(id, &graph, window, cx),
            Selected::Parameter(at) => self.parameter(*at, &graph, window, cx),
        };
        let color = cx.theme().warning;
        v_flex()
            .id("sound-properties")
            .size_full()
            .p_3()
            .gap_2()
            .overflow_y_scroll()
            .track_focus(&self.focus)
            .when(!is_parameter, |column| {
                let faults = faults.into_iter();
                column.children(faults.map(|fault| div().text_xs().text_color(color).child(fault)))
            })
            .child(shown)
            .into_any_element()
    }
}
