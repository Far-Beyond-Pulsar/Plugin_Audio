//! The saved mixes and the ducking rules.

use audio_component::mixer::{ChangeFile, DuckFile, MixFile, MixerFile};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::switch::Switch;
use ui::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex, v_flex};

use super::panel::MixerPanel;
use crate::document::Document;
use crate::fields::{self, Range, choice, row};

fn names(mixer: &MixerFile) -> Vec<String> {
    mixer.buses.iter().map(|bus| bus.name.clone()).collect()
}

/// A page of cards, with a word on what they are for.
fn page(id: &'static str, about: String, cx: &App) -> Stateful<Div> {
    v_flex()
        .id(id)
        .size_full()
        .p_4()
        .gap_3()
        .overflow_y_scroll()
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(about),
        )
}

fn card(cx: &App) -> Div {
    v_flex()
        .flex_none()
        .p_3()
        .gap_2()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
}

fn remove(id: SharedString, enabled: bool) -> Button {
    Button::new(id)
        .icon(IconName::Trash)
        .ghost()
        .small()
        .disabled(!enabled)
        .tooltip(t!("Audio.Mixer.Remove").to_string())
}

impl MixerPanel {
    #[expect(clippy::too_many_arguments)]
    fn number_row(
        &mut self,
        what: String,
        label: &str,
        range: Range,
        value: f32,
        set: impl Fn(&mut MixerFile, f32) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.document.read(cx).can_edit();
        let set = Document::on_number(&self.document, what.clone(), set);
        let number = self
            .fields
            .number(what, range, value, enabled, set, window, cx);
        row(t!(label).to_string(), number, cx)
            .flex_1()
            .min_w(px(380.0))
    }

    /// A bus that is picked: `set` puts its name where it goes.
    fn bus_picker(
        &self,
        what: String,
        current: &str,
        set: impl Fn(&mut MixerFile, String) + 'static,
        cx: &App,
    ) -> AnyElement {
        let document = self.document.read(cx);
        let (names, enabled) = (names(document.content()), document.can_edit());
        let document = self.document.clone();
        choice(what.clone(), current, names, enabled, move |name, cx| {
            document.update(cx, |document, cx| {
                document.edit(what.clone(), cx, |mixer| set(mixer, name.to_owned()));
            });
        })
    }

    pub(super) fn mixes_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mixer = self.document.read(cx).content().clone();
        let can_edit = self.document.read(cx).can_edit();
        let mut cards = Vec::new();
        for (at, mix) in mixer.mixes.iter().enumerate() {
            cards.push(self.mix_card(at, mix, window, cx));
        }
        let add = Button::new("mixer-add-mix")
            .debug_selector(|| "mixer-add-mix".to_owned())
            .icon(IconName::Plus)
            .label(t!("Audio.Mixer.AddMix").to_string())
            .small()
            .disabled(!can_edit)
            .on_click(cx.listener(|this, _, _, cx| {
                this.edit("mix.add", cx, |mixer| {
                    let name = MixerFile::free_name(&t!("Audio.Mixer.NewMix"), |name| {
                        let mut mixes = mixer.mixes.iter();
                        mixes.any(|mix| audio_component::mixer::same(&mix.name, name))
                    });
                    mixer.mixes.push(MixFile {
                        name,
                        ..MixFile::default()
                    });
                });
            }));
        page("mixer-mixes", t!("Audio.Mixer.MixesAbout").to_string(), cx)
            .children(cards)
            .child(h_flex().flex_none().child(add))
            .into_any_element()
    }

    fn mix_card(
        &mut self,
        at: usize,
        mix: &MixFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let document = self.document.clone();
        let (can_edit, tried) = {
            let document = document.read(cx);
            (document.can_edit(), document.is_tried(&mix.name))
        };
        let rename = move |mixer: &mut MixerFile, name: &str| {
            let mut mixes = mixer.mixes.iter().enumerate();
            let taken = mixes
                .any(|(there, mix)| there != at && audio_component::mixer::same(&mix.name, name));
            if let Some(mix) = mixer.mixes.get_mut(at).filter(|_| !taken) {
                name.clone_into(&mut mix.name);
            }
        };
        let what = format!("mix.{at}.name");
        let rename = Document::on_text(&self.document, what.clone(), rename);
        let name = self
            .fields
            .name(what, &mix.name, can_edit, rename, window, cx);
        let is_on = self.live.as_ref().is_some_and(|live| {
            let mut mixes = live.shown.mixes.iter();
            mixes.any(|(there, mix_control)| {
                audio_component::mixer::same(there, &mix.name) && mix_control.is_on()
            })
        });
        let tried_name = mix.name.clone();
        let head = h_flex()
            .gap_2()
            .child(div().w(px(220.0)).child(name))
            .child(
                Button::new(("mixer-try", at))
                    .label(t!("Audio.Mixer.Try").to_string())
                    .small()
                    .when(tried, |button| button.primary())
                    .when(!tried, |button| button.outline())
                    .disabled(!can_edit)
                    .tooltip(t!("Audio.Mixer.TryAbout").to_string())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.document.update(cx, |document, cx| {
                            document.toggle_tried(&tried_name, cx);
                        });
                    })),
            )
            .when(is_on, |head| {
                head.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().success)
                        .child(t!("Audio.Mixer.IsOn").to_string()),
                )
            })
            .child(div().flex_1())
            .child(
                remove(format!("mixer-remove-mix-{at}").into(), can_edit).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.edit("mix.remove", cx, |mixer| {
                            mixer.mixes.remove(at);
                        });
                    },
                )),
            );
        let fade_in = self.number_row(
            format!("mix.{at}.fade_in"),
            "Audio.Mixer.FadeIn",
            fields::SECONDS,
            mix.fade_in,
            move |mixer, value| with_mix(mixer, at, |mix| mix.fade_in = value),
            window,
            cx,
        );
        let fade_out = self.number_row(
            format!("mix.{at}.fade_out"),
            "Audio.Mixer.FadeOut",
            fields::SECONDS,
            mix.fade_out,
            move |mixer, value| with_mix(mixer, at, |mix| mix.fade_out = value),
            window,
            cx,
        );
        let mut card = card(cx)
            .child(head)
            .child(h_flex().gap_6().flex_wrap().child(fade_in).child(fade_out));
        for (n, change) in mix.changes.iter().enumerate() {
            card = card.child(self.change_row(at, n, change, window, cx));
        }
        card.child(
            h_flex().child(
                Button::new(("mixer-add-change", at))
                    .icon(IconName::Plus)
                    .label(t!("Audio.Mixer.AddChange").to_string())
                    .ghost()
                    .small()
                    .disabled(!can_edit)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.edit(format!("mix.{at}.add"), cx, |mixer| {
                            // One that the mix does not change yet.
                            let changed = |name: &str| {
                                let mut changes = mixer.mixes[at].changes.iter();
                                changes.any(|c| audio_component::mixer::same(&c.bus, name))
                            };
                            let names = names(mixer);
                            let bus = names.iter().skip(1).find(|name| !changed(name));
                            let bus = bus.or(names.first()).cloned().unwrap_or_default();
                            with_mix(mixer, at, |mix| {
                                mix.changes.push(ChangeFile {
                                    bus,
                                    ..ChangeFile::default()
                                });
                            });
                        });
                    })),
            ),
        )
    }

    /// What the mix at `at` does to one bus.
    fn change_row(
        &mut self,
        at: usize,
        n: usize,
        change: &ChangeFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let can_edit = self.document.read(cx).can_edit();
        let bus = self.bus_picker(
            format!("mix.{at}.{n}.bus"),
            &change.bus,
            move |mixer, name| with_change(mixer, at, n, |change| change.bus = name),
            cx,
        );
        let pauses = Switch::new(SharedString::from(format!("mix-{at}-{n}-pauses")))
            .checked(change.pauses)
            .label(t!("Audio.Mixer.Pauses").to_string())
            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                this.edit(format!("mix.{at}.{n}.pauses"), cx, |mixer| {
                    with_change(mixer, at, n, |change| change.pauses = *on);
                });
            }));
        let head = h_flex()
            .gap_3()
            .child(bus)
            .child(pauses)
            .child(div().flex_1())
            .child(
                remove(format!("mixer-remove-change-{at}-{n}").into(), can_edit).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.edit(format!("mix.{at}.remove"), cx, |mixer| {
                            with_mix(mixer, at, |mix| {
                                mix.changes.remove(n);
                            });
                        });
                    }),
                ),
            );
        let row = v_flex()
            .pt_2()
            .gap_1()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(head);
        // What is held is not heard, however it would sound.
        if change.pauses {
            return row;
        }
        let mut number = |key: &str,
                          label: &str,
                          range,
                          value,
                          set: fn(&mut ChangeFile, f32),
                          cx: &mut Context<Self>| {
            self.number_row(
                format!("mix.{at}.{n}.{key}"),
                label,
                range,
                value,
                move |mixer, value| with_change(mixer, at, n, |change| set(change, value)),
                window,
                cx,
            )
        };
        let volume = number(
            "volume",
            "Audio.Mixer.Volume",
            fields::VOLUME,
            change.volume,
            |change, value| change.volume = value,
            cx,
        );
        let low_pass = number(
            "low_pass",
            "Audio.Mixer.LowPass",
            fields::HERTZ,
            change.low_pass,
            |change, value| change.low_pass = value,
            cx,
        );
        let high_pass = number(
            "high_pass",
            "Audio.Mixer.HighPass",
            fields::HERTZ,
            change.high_pass,
            |change, value| change.high_pass = value,
            cx,
        );
        row.child(
            h_flex()
                .gap_6()
                .flex_wrap()
                .child(volume)
                .child(low_pass)
                .child(high_pass),
        )
    }

    pub(super) fn ducking_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mixer = self.document.read(cx).content().clone();
        let can_edit = self.document.read(cx).can_edit();
        let mut cards = Vec::new();
        for (at, duck) in mixer.ducking.iter().enumerate() {
            cards.push(self.duck_card(at, duck, window, cx));
        }
        let add = Button::new("mixer-add-duck")
            .debug_selector(|| "mixer-add-duck".to_owned())
            .icon(IconName::Plus)
            .label(t!("Audio.Mixer.AddDuck").to_string())
            .small()
            .disabled(!can_edit || mixer.buses.len() < 3)
            .on_click(cx.listener(|this, _, _, cx| {
                this.edit("duck.add", cx, |mixer| {
                    let names = names(mixer);
                    let mut duck = DuckFile::default();
                    if mixer.bus(&duck.listens).is_none() || mixer.bus(&duck.lowers).is_none() {
                        (duck.listens, duck.lowers) = (names[1].clone(), names[2].clone());
                    }
                    mixer.ducking.push(duck);
                });
            }));
        page(
            "mixer-ducking",
            t!("Audio.Mixer.DuckingAbout").to_string(),
            cx,
        )
        .children(cards)
        .child(h_flex().flex_none().child(add))
        .into_any_element()
    }

    fn duck_card(
        &mut self,
        at: usize,
        duck: &DuckFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let can_edit = self.document.read(cx).can_edit();
        let listens = self.bus_picker(
            format!("duck.{at}.listens"),
            &duck.listens,
            move |mixer, name| with_duck(mixer, at, |duck| duck.listens = name),
            cx,
        );
        let lowers = self.bus_picker(
            format!("duck.{at}.lowers"),
            &duck.lowers,
            move |mixer, name| with_duck(mixer, at, |duck| duck.lowers = name),
            cx,
        );
        let head = h_flex()
            .gap_2()
            .text_sm()
            .child(t!("Audio.Mixer.When").to_string())
            .child(listens)
            .child(t!("Audio.Mixer.Lower").to_string())
            .child(lowers)
            .child(div().flex_1())
            .child(
                remove(format!("mixer-remove-duck-{at}").into(), can_edit).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.edit("duck.remove", cx, |mixer| {
                            mixer.ducking.remove(at);
                        });
                    },
                )),
            );
        type Setting = (&'static str, Range, f32, fn(&mut DuckFile, f32));
        let settings: [Setting; 5] = [
            ("Audio.Mixer.By", fields::LESS, duck.by, |duck, value| {
                duck.by = value;
            }),
            (
                "Audio.Mixer.Above",
                fields::LEVEL,
                duck.above,
                |duck, value| duck.above = value,
            ),
            (
                "Audio.Mixer.Attack",
                fields::BRIEF,
                duck.attack,
                |duck, value| duck.attack = value,
            ),
            (
                "Audio.Mixer.Hold",
                fields::BRIEF,
                duck.hold,
                |duck, value| {
                    duck.hold = value;
                },
            ),
            (
                "Audio.Mixer.Release",
                fields::BRIEF,
                duck.release,
                |duck, value| duck.release = value,
            ),
        ];
        let numbers = settings.map(|(label, range, value, set)| {
            self.number_row(
                format!("duck.{at}.{label}"),
                label,
                range,
                value,
                move |mixer, value| with_duck(mixer, at, |duck| set(duck, value)),
                window,
                cx,
            )
        });
        card(cx)
            .child(head)
            .child(h_flex().gap_6().flex_wrap().children(numbers))
    }
}

// What a control changes may be gone by the time it says so.

fn with_mix(mixer: &mut MixerFile, at: usize, set: impl FnOnce(&mut MixFile)) {
    if let Some(mix) = mixer.mixes.get_mut(at) {
        set(mix);
    }
}

fn with_change(mixer: &mut MixerFile, at: usize, n: usize, set: impl FnOnce(&mut ChangeFile)) {
    with_mix(mixer, at, |mix| {
        if let Some(change) = mix.changes.get_mut(n) {
            set(change);
        }
    });
}

fn with_duck(mixer: &mut MixerFile, at: usize, set: impl FnOnce(&mut DuckFile)) {
    if let Some(duck) = mixer.ducking.get_mut(at) {
        set(duck);
    }
}
