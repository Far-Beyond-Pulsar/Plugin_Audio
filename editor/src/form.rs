//! The settings of what is selected in a document: controls that edit it.

use audio_component::graph::{Parameter, Value, key};
use gpui::*;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::switch::Switch;
use ui::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex};

use crate::document::{Content, Document};
use crate::fields::{self, Fields, Range, group, range};

pub const SMOOTH: Range = range(0.0, 5.0, 0.05, 2, "s");

/// A document that follows values of the game.
pub trait Parametric: Content {
    /// What is said while it has none.
    const NONE: &'static str;

    fn parameters(&self) -> &Vec<Parameter>;

    fn parameters_mut(&mut self) -> &mut Vec<Parameter>;

    /// Give one another name wherever it is used.
    fn rename(&mut self, at: usize, name: &str);

    /// Those that the engine sets by itself.
    fn of_the_engine() -> Vec<Parameter> {
        Vec::new()
    }

    fn find(&self, name: &str) -> Option<usize> {
        let (name, mut all) = (key(name), self.parameters().iter());
        all.position(|parameter| key(&parameter.name) == name)
    }
}

/// How the slider of a number goes.
pub fn tried_range(parameter: &Parameter) -> Range {
    let [low, high] = parameter.range.unwrap_or([0.0, 1.0]);
    let high = high.max(low + 0.01);
    let step = ((high - low) / 100.0).max(0.01);
    range(low, high, step, 2, "")
}

/// A named control in a narrow column.
pub fn row(label: impl Into<SharedString>, control: impl IntoElement, cx: &App) -> AnyElement {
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
        .into_any_element()
}

/// A line that explains something.
pub fn about(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .pb_2()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
        .into_any_element()
}

pub struct Form<C: Content> {
    pub document: Entity<Document<C>>,
    pub fields: Fields,
}

impl<C: Content> Form<C> {
    pub fn new(document: Entity<Document<C>>) -> Self {
        Self {
            document,
            fields: Fields::default(),
        }
    }

    pub fn can_edit(&self, cx: &App) -> bool {
        self.document.read(cx).can_edit()
    }

    /// For a button or a switch: it edits `what` by `change`.
    pub fn on_click<E: 'static>(
        &self,
        what: impl Into<SharedString>,
        change: impl Fn(&mut C) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let (document, what) = (self.document.clone(), what.into());
        move |_, _, cx| {
            document.update(cx, |document, cx| document.edit(what.clone(), cx, &change));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn number<P: 'static>(
        &mut self,
        what: String,
        label: &str,
        range: Range,
        value: f32,
        set: impl Fn(&mut C, f32) + 'static,
        window: &mut Window,
        cx: &mut Context<P>,
    ) -> AnyElement {
        let enabled = self.can_edit(cx);
        let set = Document::on_number(&self.document, what.clone(), set);
        let number = self
            .fields
            .number(what, range, value, enabled, set, window, cx);
        row(t!(label).to_string(), number, cx)
    }

    /// A text, without its label.
    pub fn text<P: 'static>(
        &mut self,
        what: String,
        value: &str,
        set: impl Fn(&mut C, &str) + 'static,
        window: &mut Window,
        cx: &mut Context<P>,
    ) -> AnyElement {
        let enabled = self.can_edit(cx);
        let set = Document::on_text(&self.document, what.clone(), set);
        self.fields.name(what, value, enabled, set, window, cx)
    }

    /// A recording of the project's.
    pub fn recording<P: 'static>(
        &mut self,
        what: String,
        value: &str,
        set: impl Fn(&mut C, &str) + 'static,
        window: &mut Window,
        cx: &mut Context<P>,
    ) -> AnyElement {
        let enabled = self.can_edit(cx);
        let set = Document::on_text(&self.document, what.clone(), set);
        self.fields.recording(what, value, enabled, set, window, cx)
    }

    pub fn toggle(
        &self,
        what: String,
        label: &str,
        on: bool,
        set: impl Fn(&mut C, bool) + 'static,
        cx: &App,
    ) -> AnyElement {
        Switch::new(SharedString::from(what.clone()))
            .checked(on)
            .small()
            .disabled(!self.can_edit(cx))
            .label(t!(label).to_string())
            .on_click(self.on_click(what, move |content| set(content, !on)))
            .into_any_element()
    }

    /// One of `options`, by its place, with its label.
    pub fn pick(
        &self,
        what: String,
        label: &str,
        options: Vec<String>,
        current: Option<usize>,
        set: impl Fn(&mut C, usize) + 'static,
        cx: &App,
    ) -> AnyElement {
        let (document, name) = (self.document.clone(), SharedString::from(what.clone()));
        let picked = move |at: usize, cx: &mut App| {
            document.update(cx, |document, cx| {
                document.edit(name.clone(), cx, |content| set(content, at));
            });
        };
        let control = fields::pick(what, current, options, self.can_edit(cx), picked);
        row(t!(label).to_string(), control, cx)
    }

    /// A small button in a list.
    pub fn button(
        &self,
        what: String,
        icon: IconName,
        tip: &str,
        change: impl Fn(&mut C) + 'static,
        cx: &App,
    ) -> Button {
        Button::new(SharedString::from(what.clone()))
            .icon(icon)
            .ghost()
            .xsmall()
            .disabled(!self.can_edit(cx))
            .tooltip(t!(tip).to_string())
            .on_click(self.on_click(what, change))
    }
}

impl<C: Parametric> Form<C> {
    /// The settings of the parameter at `at`.
    pub fn parameter<P: 'static>(
        &mut self,
        at: usize,
        window: &mut Window,
        cx: &mut Context<P>,
    ) -> Div {
        let parameters = self.document.read(cx).content().parameters();
        let Some(parameter) = parameters.get(at).cloned() else {
            return div();
        };
        let set = |set: fn(&mut Parameter, f32)| {
            move |content: &mut C, value: f32| {
                if let Some(parameter) = content.parameters_mut().get_mut(at) {
                    set(parameter, value);
                }
            }
        };
        let write = |set: fn(&mut Parameter, &str)| {
            move |content: &mut C, text: &str| {
                if let Some(parameter) = content.parameters_mut().get_mut(at) {
                    set(parameter, text);
                }
            }
        };
        let what = |field: &str| format!("parameter.{at}.{field}");
        let rename = move |content: &mut C, name: &str| {
            // Another's name would join the two.
            if content.find(name).is_none_or(|there| there == at) {
                content.rename(at, name);
            }
        };
        let name = self.text(what("name"), &parameter.name, rename, window, cx);
        let mut settings = vec![row(t!("Audio.Graph.Name").to_string(), name, cx)];
        match &parameter.value {
            Value::Number(value) => {
                let shown = tried_range(&parameter);
                let field = format!("value.{}.{}", shown.min, shown.max);
                let usually = set(|parameter, value| parameter.value = Value::Number(value));
                let label = "Audio.Graph.Usually";
                settings.push(self.number(what(&field), label, shown, *value, usually, window, cx));
                let held = parameter.range.unwrap_or([0.0, 1.0]);
                let from = set(|p, value| p.range.get_or_insert([0.0, 1.0])[0] = value);
                let to = set(|p, value| p.range.get_or_insert([0.0, 1.0])[1] = value);
                let (label, free) = ("Audio.Graph.From", fields::FREE);
                settings.push(self.number(what("range.0"), label, free, held[0], from, window, cx));
                let label = "Audio.Graph.To";
                settings.push(self.number(what("range.1"), label, free, held[1], to, window, cx));
                let smooth = set(|parameter, value| parameter.smooth = value);
                settings.push(self.number(
                    what("smooth"),
                    "Audio.Graph.Smooth",
                    SMOOTH,
                    parameter.smooth,
                    smooth,
                    window,
                    cx,
                ));
            }
            Value::Text(value) => {
                let usually = write(|parameter, text| parameter.value = Value::Text(text.into()));
                let usually = self.text(what("value"), value, usually, window, cx);
                settings.push(row(t!("Audio.Graph.Usually").to_string(), usually, cx));
                let choices = write(|parameter, text| {
                    let choices = text.split(',').map(str::trim);
                    let choices = choices.filter(|choice| !choice.is_empty());
                    parameter.choices = choices.map(str::to_owned).collect();
                });
                let now = parameter.choices.join(", ");
                let choices = self.text(what("choices"), &now, choices, window, cx);
                settings.push(row(t!("Audio.Graph.Choices").to_string(), choices, cx));
            }
        }
        let known = key(&parameter.name);
        let from = if C::of_the_engine().iter().any(|p| p.name == known) {
            t!("Audio.Graph.FromEngine")
        } else {
            t!("Audio.Graph.FromGame")
        };
        let remove = self.on_click("parameter.remove", move |content| {
            if at < content.parameters().len() {
                content.parameters_mut().remove(at);
            }
        });
        group(parameter.name.clone())
            .child(about(from.to_string(), cx))
            .children(settings)
            .child(
                h_flex().pt_2().child(
                    Button::new("remove-parameter")
                        .debug_selector(|| "remove-parameter".to_owned())
                        .icon(IconName::Trash)
                        .label(t!("Audio.Graph.Remove").to_string())
                        .ghost()
                        .small()
                        .disabled(!self.can_edit(cx))
                        .on_click(remove),
                ),
            )
    }
}
