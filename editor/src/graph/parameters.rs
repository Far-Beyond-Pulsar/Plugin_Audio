//! The left column: the values of the game that the sound follows, and trying
//! them out.

use audio_component::graph::{Parameter, SoundGraph, Value, key};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use rust_i18n::t;
use ui::button::Button;
use ui::menu::PopupMenuItem;
use ui::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex, v_flex};

use super::edit;
use super::panel::{Selected, side_panel};
use crate::fields::{Range, choice, range};

side_panel!(
    ParametersPanel,
    "sound-parameters",
    "Audio.Graph.Parameters",
    fields
);

/// `name`, or with a number behind it if there is one called so.
fn free_name(graph: &SoundGraph, name: &str) -> String {
    let mut free = name.to_owned();
    for n in 2.. {
        if graph.parameter(&free).is_none() {
            break;
        }
        free = format!("{name} {n}");
    }
    free
}

/// How the slider of a number goes.
pub fn tried_range(parameter: &Parameter) -> Range {
    let [low, high] = parameter.range.unwrap_or([0.0, 1.0]);
    let high = high.max(low + 0.01);
    let step = ((high - low) / 100.0).max(0.01);
    range(low, high, step, 2, "")
}

impl ParametersPanel {
    fn add(&self, parameter: Parameter, cx: &mut App) {
        let _ = self.of.update(cx, |panel, cx| {
            let count = panel.graph(cx).parameters.len();
            panel.edit("parameter.add", cx, |graph| {
                let name = free_name(graph, &parameter.name);
                graph.parameters.push(Parameter { name, ..parameter });
            });
            panel.select(Selected::Parameter(count), cx);
        });
    }

    fn add_buttons(&self, graph: &SoundGraph, enabled: bool, cx: &mut Context<Self>) -> Div {
        let button = |id: &'static str, label: &str| {
            Button::new(id)
                .debug_selector(|| id.to_owned())
                .icon(IconName::Plus)
                .label(t!(label).to_string())
                .xsmall()
                .outline()
                .disabled(!enabled)
        };
        let missing: Vec<Parameter> = edit::of_the_engine()
            .into_iter()
            .filter(|parameter| graph.parameter(&parameter.name).is_none())
            .collect();
        let this = cx.entity();
        h_flex()
            .gap_1()
            .flex_wrap()
            .child(
                button("add-number", "Audio.Graph.AddNumber").on_click(cx.listener(
                    |this, _, _, cx| {
                        let number = Parameter {
                            name: t!("Audio.Graph.NewNumber").to_string(),
                            range: Some([0.0, 1.0]),
                            ..Parameter::default()
                        };
                        this.add(number, cx);
                    },
                )),
            )
            .child(
                button("add-text", "Audio.Graph.AddText").on_click(cx.listener(
                    |this, _, _, cx| {
                        let text = Parameter {
                            name: t!("Audio.Graph.NewText").to_string(),
                            value: Value::Text(String::new()),
                            ..Parameter::default()
                        };
                        this.add(text, cx);
                    },
                )),
            )
            .child(
                button("add-engine", "Audio.Graph.AddEngine")
                    .disabled(!enabled || missing.is_empty())
                    .dropdown_caret(true)
                    .dropdown_menu_with_anchor(Corner::TopLeft, move |menu, _, _| {
                        missing.iter().fold(menu, |menu, parameter| {
                            let (this, parameter) = (this.clone(), parameter.clone());
                            let item = PopupMenuItem::new(parameter.name.clone());
                            menu.item(item.on_click(move |_, _, cx| {
                                this.update(cx, |this, cx| this.add(parameter.clone(), cx));
                            }))
                        })
                    }),
            )
    }

    /// The control that tries a parameter out.
    fn trying(
        &mut self,
        at: usize,
        parameter: &Parameter,
        now: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (of, name) = (self.of.clone(), parameter.name.clone());
        let set = move |value: Value, cx: &mut App| {
            let _ = of.update(cx, |panel, cx| {
                let preview = panel.preview.clone();
                preview.update(cx, |preview, cx| preview.try_out(&name, value, cx));
            });
        };
        let known = key(&parameter.name);
        match now {
            Value::Number(number) => {
                let range = tried_range(parameter);
                // Its range and its name are part of what it does.
                let what = format!("try.{at}.{known}.{}.{}", range.min, range.max);
                let change = move |number, cx: &mut App| set(Value::Number(number), cx);
                self.fields
                    .number(what, range, number, true, change, window, cx)
            }
            Value::Text(text) if !parameter.choices.is_empty() => {
                let names = parameter.choices.clone();
                choice(format!("try.{at}"), &text, names, true, move |name, cx| {
                    set(Value::Text(name.to_owned()), cx);
                })
            }
            Value::Text(text) => {
                let change = move |text: &str, cx: &mut App| set(Value::Text(text.to_owned()), cx);
                let what = format!("try.{at}.{known}");
                self.fields.name(what, &text, true, change, window, cx)
            }
        }
    }
}

impl Render for ParametersPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(panel) = self.of.upgrade() else {
            return div().into_any_element();
        };
        let (graph, enabled, selected, values) = {
            let panel = panel.read(cx);
            let graph = panel.graph(cx).clone();
            let preview = panel.preview.read(cx);
            let values: Vec<Value> = graph
                .parameters
                .iter()
                .map(|p| match (preview.tried(&p.name), &p.value) {
                    (Some(tried), own)
                        if std::mem::discriminant(tried) == std::mem::discriminant(own) =>
                    {
                        tried.clone()
                    }
                    (_, own) => own.clone(),
                })
                .collect();
            (graph, panel.can_edit(cx), panel.selected.clone(), values)
        };
        let mut rows = Vec::new();
        for (at, (parameter, value)) in graph.parameters.iter().zip(values).enumerate() {
            let trying = self.trying(at, parameter, value, window, cx);
            let is_selected = selected == Selected::Parameter(at);
            let theme = cx.theme();
            let (chosen, hover) = (theme.list_active, theme.list_hover);
            let of = self.of.clone();
            rows.push(
                v_flex()
                    .id(("parameter", at))
                    .debug_selector(move || format!("parameter-{at}"))
                    .w_full()
                    .px_3()
                    .py_2()
                    .gap_1()
                    .cursor_pointer()
                    .when(is_selected, |row| row.bg(chosen))
                    .hover(move |row| row.bg(hover))
                    .on_click(move |_, _, cx| {
                        let _ = of.update(cx, |panel, cx| {
                            panel.select(Selected::Parameter(at), cx);
                        });
                    })
                    .child(div().text_sm().child(parameter.name.clone()))
                    .child(trying),
            );
        }
        let quiet = cx.theme().muted_foreground;
        let about = if rows.is_empty() {
            t!("Audio.Graph.ParametersNone")
        } else {
            t!("Audio.Graph.ParametersTry")
        };
        v_flex()
            .id("sound-parameters")
            .size_full()
            .overflow_y_scroll()
            .track_focus(&self.focus)
            .child(
                div()
                    .p_3()
                    .text_xs()
                    .text_color(quiet)
                    .child(about.to_string()),
            )
            .children(rows)
            .child(div().p_3().child(self.add_buttons(&graph, enabled, cx)))
            .into_any_element()
    }
}
