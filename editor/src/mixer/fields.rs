//! The mixer's controls for numbers and names, made as they are first shown
//! and kept in step with the document.

use std::collections::HashMap;
use std::rc::Rc;

use audio_component::mixer::MixerFile;
use gpui::*;
use ui::input::{Input, InputEvent, InputState, NumberInput, NumberInputEvent, StepAction};
use ui::slider::{Slider, SliderEvent, SliderState};
use ui::{ActiveTheme as _, Disableable as _, Sizable as _, h_flex};

use super::document::Document;
use super::panel::MixerPanel;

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

const fn range(min: f32, max: f32, step: f32, decimals: usize, unit: &'static str) -> Range {
    Range {
        min,
        max,
        step,
        decimals,
        unit,
        by_ratio: false,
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

type Set<T> = Rc<dyn Fn(&mut MixerFile, T)>;

struct Number {
    slider: Entity<SliderState>,
    typed: Entity<InputState>,
    _events: [Subscription; 3],
}

struct Fader {
    slider: Entity<SliderState>,
    _events: Subscription,
}

struct Name {
    typed: Entity<InputState>,
    _events: Subscription,
}

/// The controls that were shown, by what they change.
#[derive(Default)]
pub struct Fields {
    numbers: HashMap<SharedString, Number>,
    faders: HashMap<usize, Fader>,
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

impl Fields {
    /// A number called `what` that stands at `value`, as a slider and a box
    /// to type in.
    #[allow(clippy::too_many_arguments)]
    pub fn number(
        &mut self,
        document: &Entity<Document>,
        what: impl Into<SharedString>,
        range: Range,
        value: f32,
        set: impl Fn(&mut MixerFile, f32) + 'static,
        window: &mut Window,
        cx: &mut Context<MixerPanel>,
    ) -> AnyElement {
        let what = what.into();
        let enabled = document.read(cx).can_edit();
        let number = self.numbers.entry(what.clone()).or_insert_with(|| {
            let set: Set<f32> = Rc::new(set);
            let slider = cx.new(|_| slider(range.place(value)));
            let typed = cx.new(|cx| {
                InputState::new(window, cx).default_value(format!("{value:.*}", range.decimals))
            });
            let edit = {
                let (document, what) = (document.clone(), what.clone());
                move |value: f32, cx: &mut Context<MixerPanel>| {
                    if value.is_finite() {
                        let value = value.clamp(range.min, range.max);
                        let (set, what) = (Rc::clone(&set), what.clone());
                        document.update(cx, |document, cx| {
                            document.edit(what, cx, |mixer| set(mixer, value));
                        });
                    }
                }
            };
            let (slid, wrote, stepped) = (edit.clone(), edit.clone(), edit);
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
                            wrote(value, cx);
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
            }
        });
        move_to(&number.slider, range.place(value), window, cx);
        let text = format!("{value:.*}", range.decimals);
        if !is_typed_in(&number.typed, window, cx) && number.typed.read(cx).value() != text {
            number
                .typed
                .update(cx, |typed, cx| typed.set_value_silent(text, window, cx));
        }
        let unit = div()
            .w(px(26.0))
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(range.unit);
        h_flex()
            .flex_1()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .child(Slider::new(&number.slider).disabled(!enabled)),
            )
            .child(
                div()
                    .w(px(84.0))
                    .child(NumberInput::new(&number.typed).xsmall().disabled(!enabled)),
            )
            .child(unit)
            .into_any_element()
    }

    /// The fader of the bus at `at`.
    pub fn fader(
        &mut self,
        document: &Entity<Document>,
        at: usize,
        level: f32,
        window: &mut Window,
        cx: &mut Context<MixerPanel>,
    ) -> AnyElement {
        let enabled = document.read(cx).can_edit();
        let fader = self.faders.entry(at).or_insert_with(|| {
            let slider = cx.new(|_| slider(fader_place(level)));
            let document = document.clone();
            Fader {
                _events: cx.subscribe(&slider, move |_, _, event: &SliderEvent, cx| {
                    let SliderEvent::Change(place) = event;
                    let level = (fader_level(place.end()) * 2.0).round() / 2.0;
                    document.update(cx, |document, cx| {
                        document.edit(format!("bus.{at}.volume"), cx, |mixer| {
                            if let Some(bus) = mixer.buses.get_mut(at) {
                                bus.volume = level;
                            }
                        });
                    });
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

    /// A name to type, taken once it is left or entered. `set` says whether
    /// it will do.
    pub fn name(
        &mut self,
        document: &Entity<Document>,
        what: impl Into<SharedString>,
        value: &str,
        set: impl Fn(&mut MixerFile, &str) + 'static,
        window: &mut Window,
        cx: &mut Context<MixerPanel>,
    ) -> AnyElement {
        let what = what.into();
        let enabled = document.read(cx).can_edit();
        let name = self.names.entry(what.clone()).or_insert_with(|| {
            let typed = cx.new(|cx| InputState::new(window, cx).default_value(value.to_owned()));
            let (document, what) = (document.clone(), what.clone());
            Name {
                _events: cx.subscribe(&typed, move |_, typed, event: &InputEvent, cx| {
                    if !matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                        return;
                    }
                    let name = typed.read(cx).value().trim().to_owned();
                    if !name.is_empty() {
                        document.update(cx, |document, cx| {
                            document.edit(what.clone(), cx, |mixer| set(mixer, &name));
                        });
                    }
                    cx.notify();
                }),
                typed,
            }
        });
        if !is_typed_in(&name.typed, window, cx) && name.typed.read(cx).value() != value {
            let value = value.to_owned();
            name.typed
                .update(cx, |typed, cx| typed.set_value_silent(value, window, cx));
        }
        Input::new(&name.typed)
            .small()
            .disabled(!enabled)
            .into_any_element()
    }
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
