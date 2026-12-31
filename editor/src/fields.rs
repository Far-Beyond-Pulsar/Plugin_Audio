//! The controls that the audio editors are made of: numbers and names, made
//! as they are first shown and kept in step with what they show, and rows,
//! groups and choices of them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use audio_component::SoundAssetPath;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use plugin_editor_api::AssetPayload;
use rust_i18n::t;
use ui::button::Button;
use ui::input::{Input, InputEvent, InputState, NumberInput, NumberInputEvent, StepAction};
use ui::menu::PopupMenuItem;
use ui::slider::{Slider, SliderEvent, SliderState};
use ui::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, h_flex, v_flex};
use ui_common::asset_picker::{AssetPickedEvent, AssetPicker, AssetQuery};

/// How a number is shown and typed.
#[derive(Clone, Copy)]
pub struct Range {
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub decimals: usize,
    pub unit: &'static str,
    /// The slider goes by ratios and not by differences: frequencies.
    pub by_ratio: bool,
    /// It has a slider: it is known how far it goes.
    pub slides: bool,
}

pub const VOLUME: Range = range(-80.0, 12.0, 0.5, 1, "dB");
pub const TONE: Range = range(-24.0, 24.0, 0.5, 1, "dB");
pub const LEVEL: Range = range(-80.0, 0.0, 1.0, 0, "dB");
pub const LESS: Range = range(0.0, 48.0, 0.5, 1, "dB");
pub const MAKEUP: Range = range(0.0, 24.0, 0.5, 1, "dB");
pub const RATIO: Range = range(1.0, 20.0, 0.5, 1, ": 1");
pub const SECONDS: Range = range(0.0, 10.0, 0.05, 2, "s");
pub const BRIEF: Range = range(0.0, 2.0, 0.01, 3, "s");
pub const HERTZ: Range = Range {
    by_ratio: true,
    ..range(20.0, 20_000.0, 10.0, 0, "Hz")
};

pub const PITCH: Range = range(-24.0, 24.0, 0.5, 1, "st");
/// Any number.
pub const FREE: Range = Range {
    slides: false,
    ..range(-1.0e6, 1.0e6, 1.0, 2, "")
};

pub const fn range(min: f32, max: f32, step: f32, decimals: usize, unit: &'static str) -> Range {
    Range {
        min,
        max,
        step,
        decimals,
        unit,
        by_ratio: false,
        slides: true,
    }
}

impl Range {
    /// Where `value` is on the slider, 0 to 1.
    fn place(&self, value: f32) -> f32 {
        let value = value.clamp(self.min, self.max);
        if self.by_ratio {
            (value / self.min).ln() / (self.max / self.min).ln()
        } else {
            (value - self.min) / (self.max - self.min)
        }
    }

    fn at(&self, place: f32) -> f32 {
        if self.by_ratio {
            let value = self.min * (self.max / self.min).powf(place);
            // Three figures are enough to hear.
            let round = 10.0f32.powf(value.log10().floor() - 2.0);
            (value / round).round() * round
        } else {
            let value = self.min + place * (self.max - self.min);
            (value / self.step).round() * self.step
        }
    }
}

/// Where a fader at `place` (0 to 1) stands in decibels. Most of its way is
/// for the levels a mix is made in.
pub fn fader_level(place: f32) -> f32 {
    match place {
        p if p <= 0.0 => -80.0,
        p if p < 0.25 => -60.0 + p * 4.0 * 30.0,
        p => -30.0 + (p - 0.25) / 0.75 * 42.0,
    }
}

pub fn fader_place(level: f32) -> f32 {
    match level {
        l if l <= -60.0 => 0.0,
        l if l < -30.0 => (l + 60.0) / 120.0,
        l => 0.25 + (l + 30.0).min(42.0) / 42.0 * 0.75,
    }
}

struct Number {
    slider: Entity<SliderState>,
    typed: Entity<InputState>,
    /// The value that was last shown.
    shown: f32,
    /// What was typed was written since then.
    wrote: Rc<Cell<bool>>,
    _events: [Subscription; 3],
}

struct Fader {
    slider: Entity<SliderState>,
    _events: Subscription,
}

struct Name {
    typed: Entity<InputState>,
    /// The name that the box was last given: another text in it was typed.
    /// `None` once that was taken, and the box is given the name there is.
    given: Rc<RefCell<Option<String>>>,
    _events: Subscription,
}

struct File {
    picker: Entity<AssetPicker>,
    _events: Subscription,
}

/// The controls that were shown, by what they change.
#[derive(Default)]
pub struct Fields {
    files: HashMap<SharedString, File>,
    numbers: HashMap<SharedString, Number>,
    faders: HashMap<SharedString, Fader>,
    names: HashMap<SharedString, Name>,
}

/// Bring `slider` to `place`, 0 to 1.
fn move_to(slider: &Entity<SliderState>, place: f32, window: &mut Window, cx: &mut App) {
    if (slider.read(cx).value().end() - place).abs() > 0.004 {
        slider.update(cx, |slider, cx| slider.set_value(place, window, cx));
    }
}

fn is_typed_in(input: &Entity<InputState>, window: &Window, cx: &App) -> bool {
    let focus = input.read(cx).focus_handle(cx);
    focus.contains_focused(window, cx)
}

/// Have `typed` show `text`. The cursor of a box that is typed in stays.
fn show(typed: &Entity<InputState>, text: String, window: &mut Window, cx: &mut App) {
    if typed.read(cx).value() == text {
        return;
    }
    let is_typed_in = is_typed_in(typed, window, cx);
    typed.update(cx, |typed, cx| {
        let cursor = typed.cursor_position();
        typed.set_value_silent(text, window, cx);
        if is_typed_in {
            typed.set_cursor_position(cursor, window, cx);
        }
    });
}

impl Fields {
    /// The box of the name or the number called `what`.
    #[cfg(test)]
    pub fn typed(&self, what: &str) -> Entity<InputState> {
        let name = self.names.get(what).map(|name| &name.typed);
        let number = || self.numbers.get(what).map(|number| &number.typed);
        name.or_else(number).expect(what).clone()
    }

    /// A number called `what` that stands at `value`, as a slider and a box
    /// to type in. `change` is told what it is moved to; it is the one that
    /// `what` was first shown with.
    #[allow(clippy::too_many_arguments)]
    pub fn number<P: 'static>(
        &mut self,
        what: impl Into<SharedString>,
        range: Range,
        value: f32,
        enabled: bool,
        change: impl Fn(f32, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<P>,
    ) -> AnyElement {
        let number = self.numbers.entry(what.into()).or_insert_with(|| {
            let slider = cx.new(|_| slider(range.place(value)));
            let typed = cx.new(|cx| {
                InputState::new(window, cx).default_value(format!("{value:.*}", range.decimals))
            });
            let edit = Rc::new(move |value: f32, cx: &mut App| {
                if value.is_finite() {
                    change(value.clamp(range.min, range.max), cx);
                }
            });
            let (slid, write, stepped) = (Rc::clone(&edit), Rc::clone(&edit), edit);
            let wrote = Rc::new(Cell::new(false));
            let own = Rc::clone(&wrote);
            Number {
                _events: [
                    cx.subscribe(&slider, move |_, _, event: &SliderEvent, cx| {
                        let SliderEvent::Change(place) = event;
                        slid(range.at(place.end()), cx);
                    }),
                    cx.subscribe(&typed, move |_, typed, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Change)
                            && let Ok(value) = typed.read(cx).value().trim().parse()
                        {
                            write(value, cx);
                            own.set(true);
                            cx.notify();
                        }
                    }),
                    cx.subscribe_in(&typed, window, {
                        move |_, typed, event: &NumberInputEvent, window, cx| {
                            let NumberInputEvent::Step { action, fine } = event;
                            let Ok(value) = typed.read(cx).value().trim().parse::<f32>() else {
                                return;
                            };
                            let step = if *fine { range.step * 0.1 } else { range.step };
                            let value = match action {
                                StepAction::Increment => value + step,
                                StepAction::Decrement => value - step,
                            };
                            let value = value.clamp(range.min, range.max);
                            typed.update(cx, |typed, cx| {
                                typed.set_value_silent(
                                    format!("{value:.*}", range.decimals),
                                    window,
                                    cx,
                                );
                            });
                            stepped(value, cx);
                        }
                    }),
                ],
                slider,
                typed,
                shown: value,
                wrote,
            }
        });
        if range.slides {
            move_to(&number.slider, range.place(value), window, cx);
        }
        // What is typed stays as it is, until something else changes the number.
        let is_changed = std::mem::replace(&mut number.shown, value) != value;
        let is_others = is_changed && !number.wrote.get();
        number.wrote.set(false);
        if is_others || !is_typed_in(&number.typed, window, cx) {
            let text = format!("{value:.*}", range.decimals);
            show(&number.typed, text, window, cx);
        }
        let unit = div()
            .w(px(26.0))
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(range.unit);
        h_flex()
            .flex_1()
            .gap_2()
            .when(range.slides, |row| {
                let slider = Slider::new(&number.slider).disabled(!enabled);
                row.child(div().flex_1().min_w_0().child(slider))
            })
            .child(
                div()
                    .w(px(84.0))
                    .child(NumberInput::new(&number.typed).xsmall().disabled(!enabled)),
            )
            .when(!range.unit.is_empty(), |row| row.child(unit))
            .into_any_element()
    }

    /// A volume called `what`, as the fader of a desk.
    pub fn fader<P: 'static>(
        &mut self,
        what: impl Into<SharedString>,
        level: f32,
        enabled: bool,
        change: impl Fn(f32, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<P>,
    ) -> AnyElement {
        let fader = self.faders.entry(what.into()).or_insert_with(|| {
            let slider = cx.new(|_| slider(fader_place(level)));
            Fader {
                _events: cx.subscribe(&slider, move |_, _, event: &SliderEvent, cx| {
                    let SliderEvent::Change(place) = event;
                    change((fader_level(place.end()) * 2.0).round() / 2.0, cx);
                }),
                slider,
            }
        });
        // Half a decibel moves it by less than that.
        let off = fader.slider.read(cx).value().end() - fader_place(level);
        if off.abs() > 0.01 {
            move_to(&fader.slider, fader_place(level), window, cx);
        }
        Slider::new(&fader.slider)
            .vertical()
            .h_full()
            .disabled(!enabled)
            .into_any_element()
    }

    /// A recording of the project's, picked from those there are.
    pub fn recording<P: 'static>(
        &mut self,
        what: impl Into<SharedString>,
        value: &str,
        enabled: bool,
        change: impl Fn(&str, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<P>,
    ) -> AnyElement {
        let what = what.into();
        let file = self.files.entry(what.clone()).or_insert_with(|| {
            let root = engine_state::get_project_path().map(PathBuf::from);
            let endings = SoundAssetPath::recordings().map(AssetQuery::extension);
            let picker = cx
                .new(|cx| AssetPicker::new(value, Vec::new(), root, endings.collect(), window, cx));
            File {
                _events: cx.subscribe(&picker, move |_, picker, _: &AssetPickedEvent, cx| {
                    let path = picker.read(cx).selected_path().replace('\\', "/");
                    change(&path, cx);
                }),
                picker,
            }
        });
        if file.picker.read(cx).selected_path() != value {
            file.picker
                .update(cx, |picker, _| picker.set_selected_path(value));
        }
        let name = value.rsplit('/').next().filter(|name| !name.is_empty());
        let name = name.map_or_else(|| t!("Audio.Graph.Choose").to_string(), str::to_owned);
        let button = Button::new("recording").small().outline();
        AssetPicker::control(
            file.picker.clone(),
            what,
            Corner::TopLeft,
            button.disabled(!enabled),
            name,
        )
        .into_any_element()
    }

    /// A name to type, taken once it is left or entered. `change` says
    /// whether it will do. When the name changes while it is typed in, the box
    /// shows that one: `what` may be another thing's place by now.
    pub fn name<P: 'static>(
        &mut self,
        what: impl Into<SharedString>,
        value: &str,
        enabled: bool,
        change: impl Fn(&str, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<P>,
    ) -> AnyElement {
        let name = self.names.entry(what.into()).or_insert_with(|| {
            let typed = cx.new(|cx| InputState::new(window, cx).default_value(value.to_owned()));
            let given = Rc::new(RefCell::new(Some(value.to_owned())));
            let last = Rc::clone(&given);
            Name {
                _events: cx.subscribe(&typed, move |_, typed, event: &InputEvent, cx| {
                    if !matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                        return;
                    }
                    let text = typed.read(cx).value();
                    let is_typed = last.take().is_some_and(|given| text != given);
                    if is_typed && !text.trim().is_empty() {
                        change(text.trim(), cx);
                    }
                    cx.notify();
                }),
                typed,
                given,
            }
        });
        // Not by whether it has the focus: a box that is left is drawn once more
        // before it hears of that, and still has what was typed.
        if name.given.borrow().as_deref() != Some(value) {
            name.given.replace(Some(value.to_owned()));
            show(&name.typed, value.to_owned(), window, cx);
        }
        Input::new(&name.typed)
            .small()
            .disabled(!enabled)
            .into_any_element()
    }
}

/// The recording that was dragged here, as the project calls it.
pub fn dragged_sound(dragged: &AssetPayload) -> Option<String> {
    let mut endings = SoundAssetPath::recordings();
    let is_sound = endings.any(|ending| dragged.extension == ending);
    is_sound.then(|| in_project(&dragged.engine_path))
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

/// `-12.0`, and a line for silence.
pub fn decibels(value: f32) -> String {
    if value <= -80.0 {
        "-\u{221e}".to_owned()
    } else {
        // Adding 0 turns -0.0 into 0.0.
        format!("{:.1}", (value * 10.0).round() / 10.0 + 0.0)
    }
}

/// A named control on a page.
pub fn row(label: impl Into<SharedString>, control: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .gap_2()
        .min_h(px(28.0))
        .child(
            div()
                .w(px(120.0))
                .flex_none()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(label.into()),
        )
        .child(control)
}

/// A group of rows with a heading.
pub fn group(heading: impl Into<SharedString>) -> Div {
    v_flex()
        .gap_1()
        .child(div().pb_1().text_sm().font_semibold().child(heading.into()))
}

/// One of `options`, picked from a menu by its place.
pub fn pick(
    id: impl Into<SharedString>,
    current: Option<usize>,
    options: Vec<String>,
    enabled: bool,
    pick: impl Fn(usize, &mut App) + 'static,
) -> AnyElement {
    let (id, pick) = (id.into(), Rc::new(pick));
    let shown = current.and_then(|at| options.get(at)).cloned();
    let selector = id.clone();
    Button::new(id)
        .debug_selector(move || selector.to_string())
        .label(shown.unwrap_or_else(|| t!("Audio.Graph.Choose").to_string()))
        .dropdown_caret(true)
        .outline()
        .small()
        .disabled(!enabled)
        .dropdown_menu_with_anchor(Corner::TopLeft, move |menu, _, _| {
            options.iter().enumerate().fold(menu, |menu, (at, name)| {
                let pick = Rc::clone(&pick);
                let item = PopupMenuItem::new(name.clone()).checked(Some(at) == current);
                menu.item(item.on_click(move |_, _, cx| pick(at, cx)))
            })
        })
        .into_any_element()
}

/// One of `names`, picked from a menu.
pub fn choice(
    id: impl Into<SharedString>,
    current: &str,
    names: Vec<String>,
    enabled: bool,
    pick: impl Fn(&str, &mut App) + 'static,
) -> AnyElement {
    let pick = Rc::new(pick);
    let shown = current.to_owned();
    Button::new(id.into())
        .label(shown.clone())
        .dropdown_caret(true)
        .outline()
        .small()
        .disabled(!enabled)
        .dropdown_menu_with_anchor(Corner::TopLeft, move |menu, _, _| {
            names.iter().fold(menu, |menu, name| {
                let (pick, name) = (Rc::clone(&pick), name.clone());
                let item = PopupMenuItem::new(name.clone())
                    .checked(audio_component::mixer::same(&name, &shown));
                menu.item(item.on_click(move |_, _, cx| pick(&name, cx)))
            })
        })
        .into_any_element()
}

fn slider(place: f32) -> SliderState {
    SliderState::new()
        .min(0.0)
        .max(1.0)
        .step(0.001)
        .default_value(place)
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    use super::*;

    #[test]
    fn a_fader_stands_where_it_was_put() {
        for level in [-60.0, -45.0, -30.0, -12.0, 0.0, 12.0] {
            assert!((fader_level(fader_place(level)) - level).abs() < 0.01 || level <= -60.0);
        }
        assert_eq!((fader_level(0.0), fader_place(-80.0)), (-80.0, 0.0));
        for (range, value) in [(HERTZ, 1_000.0), (VOLUME, -6.0), (RATIO, 4.0)] {
            assert!((range.at(range.place(value)) - value).abs() < 0.01 * value.abs());
        }
    }
}
