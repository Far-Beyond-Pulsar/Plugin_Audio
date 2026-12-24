//! The left column of an editor: the values of the game that the sound or
//! music follows, and trying them out.

use audio_component::graph::{Parameter, Value, key};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use rust_i18n::t;
use ui::button::Button;
use ui::menu::PopupMenuItem;
use ui::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex, v_flex};

use crate::column::{column, watch};
use crate::fields::{Fields, choice};
use crate::form::{Parametric, about, tried_range};
use crate::tab::Editor;

pub struct ParametersPanel<E: Editor> {
    of: WeakEntity<E>,
    fields: Fields,
    focus: FocusHandle,
}

column!([<E: Editor>] ParametersPanel<E>, "sound-parameters", "Audio.Graph.Parameters");

/// `name`, or with a number behind it if one that `is_taken`.
pub fn free_name(name: &str, is_taken: impl Fn(&str) -> bool) -> String {
    let mut free = name.to_owned();
    for n in 2.. {
        if !is_taken(&free) {
            break;
        }
        free = format!("{name} {n}");
    }
    free
}

impl<E: Editor> ParametersPanel<E> {
    pub fn new(of: WeakEntity<E>, cx: &mut Context<Self>) -> Self {
        watch(&of, cx);
        Self {
            of,
            fields: Fields::default(),
            focus: cx.focus_handle(),
        }
    }

    fn add(&self, parameter: Parameter, cx: &mut App) {
        let _ = self.of.update(cx, |editor, cx| {
            let at = editor.tab().document.clone().update(cx, |document, cx| {
                document.edit("parameter.add", cx, |content| {
                    let is_taken = |name: &str| content.find(name).is_some();
                    let name = free_name(&parameter.name, is_taken);
                    let parameters = content.parameters_mut();
                    parameters.push(Parameter { name, ..parameter });
                });
                document.content().parameters().len().saturating_sub(1)
            });
            editor.select_parameter(at, cx);
        });
    }

    fn add_buttons(&self, content: &E::File, enabled: bool, cx: &mut Context<Self>) -> Div {
        let button = |id: &'static str, label: &str| {
            Button::new(id)
                .debug_selector(|| id.to_owned())
                .icon(IconName::Plus)
                .label(t!(label).to_string())
                .xsmall()
                .outline()
                .disabled(!enabled)
        };
        let engine = E::File::of_the_engine();
        let has_any = !engine.is_empty();
        let missing = engine.into_iter();
        let missing: Vec<Parameter> = missing
            .filter(|parameter| content.find(&parameter.name).is_none())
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
            .when(has_any, |row| {
                let button = button("add-engine", "Audio.Graph.AddEngine")
                    .disabled(!enabled || missing.is_empty())
                    .dropdown_caret(true);
                row.child(
                    button.dropdown_menu_with_anchor(Corner::TopLeft, move |menu, _, _| {
                        missing.iter().fold(menu, |menu, parameter| {
                            let (this, parameter) = (this.clone(), parameter.clone());
                            let item = PopupMenuItem::new(parameter.name.clone());
                            menu.item(item.on_click(move |_, _, cx| {
                                this.update(cx, |this, cx| this.add(parameter.clone(), cx));
                            }))
                        })
                    }),
                )
            })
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
            let _ = of.update(cx, |editor, cx| editor.try_out(&name, value, cx));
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

impl<E: Editor> Render for ParametersPanel<E> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(editor) = self.of.upgrade() else {
            return div().into_any_element();
        };
        let (content, enabled, selected, values) = {
            let editor = editor.read(cx);
            let document = editor.tab().document.read(cx);
            let content = document.content().clone();
            let preview = editor.tab().preview.read(cx);
            let values: Vec<Value> = content
                .parameters()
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
            (content, document.can_edit(), editor.parameter(), values)
        };
        let mut rows = Vec::new();
        for (at, (parameter, value)) in content.parameters().iter().zip(values).enumerate() {
            let trying = self.trying(at, parameter, value, window, cx);
            let is_selected = selected == Some(at);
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
                        let _ = of.update(cx, |editor, cx| editor.select_parameter(at, cx));
                    })
                    .child(div().text_sm().child(parameter.name.clone()))
                    .child(trying),
            );
        }
        let what = if rows.is_empty() {
            t!(E::File::NONE)
        } else {
            t!("Audio.Graph.ParametersTry")
        };
        v_flex()
            .id("sound-parameters")
            .size_full()
            .overflow_y_scroll()
            .track_focus(&self.focus)
            .child(div().px_3().pt_3().child(about(what.to_string(), cx)))
            .children(rows)
            .child(div().p_3().child(self.add_buttons(&content, enabled, cx)))
            .into_any_element()
    }
}
