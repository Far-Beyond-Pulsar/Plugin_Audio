//! The buses: a strip each, and the page of the one that is chosen.

use audio_component::mixer::{BusFile, CompressorFile, MASTER, MixerFile};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::switch::Switch;
use ui::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _, StyledExt as _,
    h_flex, v_flex,
};

use super::panel::MixerPanel;
use crate::document::Document;
use crate::fields::{self, Range, choice, decibels, fader_place, group, row};

/// What a bus puts out at this moment.
#[derive(Clone, Copy)]
struct Meter {
    /// Left and right, in decibels.
    peak: [f32; 2],
    /// What ducking and the compressor take from it, in decibels.
    taken: f32,
    paused: bool,
}

impl Meter {
    const NOTHING: Self = Self {
        peak: [quasar_audio::desk::SILENCE_DB; 2],
        taken: 0.0,
        paused: false,
    };
}

impl MixerPanel {
    pub(super) fn strips(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mixer = self.document.read(cx).content().clone();
        let can_edit = self.document.read(cx).can_edit();
        let strips: Vec<_> = mixer
            .in_order()
            .into_iter()
            .map(|(at, _)| self.strip(&mixer, at, window, cx).into_any_element())
            .collect();
        h_flex()
            .id("mixer-strips")
            .flex_none()
            .h(px(290.0))
            .p_2()
            .gap_2()
            .items_stretch()
            .overflow_x_scroll()
            .children(strips)
            .child(
                Button::new("mixer-add-bus")
                    .icon(IconName::Plus)
                    .ghost()
                    .disabled(!can_edit)
                    .tooltip(t!("Audio.Mixer.AddBus").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.add_bus(cx))),
            )
    }

    fn meter(&self, name: &str) -> Option<Meter> {
        let buses = &self.live.as_ref()?.shown.buses;
        let (_, bus) = buses
            .iter()
            .find(|(there, _)| audio_component::mixer::same(there, name))?;
        Some(Meter {
            peak: bus.peak().map(quasar_audio::desk::decibels),
            taken: bus.lowered_db() + bus.squeezed_db(),
            paused: bus.is_paused(),
        })
    }

    fn strip(
        &mut self,
        mixer: &MixerFile,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let bus = &mixer.buses[at];
        let document = self.document.clone();
        let (can_edit, solo) = {
            let document = document.read(cx);
            (document.can_edit(), document.is_solo(&bus.name))
        };
        let what = format!("bus.{at}.volume");
        let set = Document::on_number(&document, what.clone(), move |mixer, level| {
            if let Some(bus) = mixer.buses.get_mut(at) {
                bus.volume = level;
            }
        });
        let fader = self
            .fields
            .fader(what, bus.volume, can_edit, set, window, cx);
        let meter = self.meter(&bus.name).unwrap_or(Meter::NOTHING);
        let theme = cx.theme();
        let (quiet, chosen) = (theme.muted_foreground, self.bus == at);
        let into = mixer.parent(at).map(|parent| &mixer.buses[parent].name);
        // Only what is not the usual is said.
        let into = into.filter(|_| mixer.parent(at) != Some(0));
        let state = if meter.paused {
            t!("Audio.Mixer.Paused").to_string()
        } else if meter.taken < -0.5 {
            t!("Audio.Mixer.Taken", by = format!("{:.0}", meter.taken)).to_string()
        } else {
            into.map_or(String::new(), |into| {
                t!("Audio.Mixer.Into", bus = into).to_string()
            })
        };
        let small = |text: String| {
            div()
                .w_full()
                .h(px(16.0))
                .text_xs()
                .text_center()
                .truncate()
                .text_color(quiet)
                .child(text)
        };
        let name = bus.name.clone();
        v_flex()
            .id(("mixer-strip", at))
            .debug_selector(move || format!("mixer-strip-{at}"))
            .flex_none()
            .w(px(88.0))
            .p_2()
            .gap_1()
            .items_center()
            .rounded(theme.radius)
            .border_1()
            .border_color(if chosen { theme.primary } else { theme.border })
            .bg(theme.secondary)
            .on_click(cx.listener(move |this, _, _, cx| this.show_bus(at, cx)))
            .child(
                div()
                    .w_full()
                    .text_sm()
                    .text_center()
                    .font_semibold()
                    .truncate()
                    .child(bus.name.clone()),
            )
            .child(small(state))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .items_stretch()
                    .child(fader)
                    .children(meter_bars(meter, cx)),
            )
            .child(small(format!("{} dB", decibels(bus.volume))))
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        Button::new(("mixer-mute", at))
                            .label("M")
                            .xsmall()
                            .when(bus.muted, |button| button.danger())
                            .when(!bus.muted, |button| button.ghost())
                            .disabled(!can_edit)
                            .tooltip(t!("Audio.Mixer.Mute").to_string())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.edit(format!("bus.{at}.muted"), cx, |mixer| {
                                    if let Some(bus) = mixer.buses.get_mut(at) {
                                        bus.muted = !bus.muted;
                                    }
                                });
                            })),
                    )
                    .child(
                        Button::new(("mixer-solo", at))
                            .label("S")
                            .xsmall()
                            .when(solo, |button| button.warning())
                            .when(!solo, |button| button.ghost())
                            .selected(solo)
                            .disabled(!can_edit)
                            .tooltip(t!("Audio.Mixer.Solo").to_string())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.document
                                    .update(cx, |document, cx| document.toggle_solo(&name, cx));
                            })),
                    ),
            )
    }

    fn add_bus(&mut self, cx: &mut Context<Self>) {
        let mut added = self.bus;
        self.edit("bus.add", cx, |mixer| {
            let name =
                MixerFile::free_name(&t!("Audio.Mixer.NewBus"), |name| mixer.bus(name).is_some());
            let master = mixer.buses.first();
            let into = master.map_or(MASTER.to_owned(), |bus| bus.name.clone());
            added = mixer.buses.len();
            mixer.buses.push(BusFile {
                name,
                into,
                ..BusFile::default()
            });
        });
        self.show_bus(added, cx);
    }

    /// A number of the bus at `at`.
    #[expect(clippy::too_many_arguments)]
    fn bus_number(
        &mut self,
        at: usize,
        label: &str,
        range: Range,
        value: f32,
        set: fn(&mut BusFile, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.document.read(cx).can_edit();
        let what = format!("bus.{at}.{label}");
        let set = Document::on_number(&self.document, what.clone(), move |mixer, value| {
            if let Some(bus) = mixer.buses.get_mut(at) {
                set(bus, value);
            }
        });
        let number = self
            .fields
            .number(what, range, value, enabled, set, window, cx);
        row(t!(label).to_string(), number, cx)
    }

    pub(super) fn bus_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mixer = self.document.read(cx).content().clone();
        let can_edit = self.document.read(cx).can_edit();
        let at = self.bus;
        let Some(bus) = mixer.buses.get(at) else {
            return div().into_any_element();
        };
        let document = self.document.clone();
        let rename = move |mixer: &mut MixerFile, name: &str| {
            // Another's name would join the two.
            if mixer.bus(name).is_none_or(|there| there == at) {
                mixer.rename_bus(at, name);
            }
        };
        let what = format!("bus.{at}.name");
        let rename = Document::on_text(&document, what.clone(), rename);
        let name = self
            .fields
            .name(what, &bus.name, can_edit, rename, window, cx);
        let into = mixer.parent(at).map(|parent| {
            let document = document.clone();
            let picker = choice(
                "mixer-into",
                &mixer.buses[parent].name,
                parents_of(&mixer, at),
                can_edit,
                move |name, cx| {
                    document.update(cx, |document, cx| {
                        document.edit(format!("bus.{at}.into"), cx, |mixer| {
                            if let Some(bus) = mixer.buses.get_mut(at) {
                                name.clone_into(&mut bus.into);
                            }
                        });
                    });
                },
            );
            row(t!("Audio.Mixer.PlaysInto").to_string(), picker, cx)
        });
        let mut number = |label, range, value, set, cx: &mut Context<Self>| {
            self.bus_number(at, label, range, value, set, window, cx)
        };
        let general = group(bus.name.clone())
            .child(row(t!("Audio.Mixer.Name").to_string(), name, cx))
            .children(into)
            .child(number(
                "Audio.Mixer.Volume",
                fields::VOLUME,
                bus.volume,
                |bus, value| bus.volume = value,
                cx,
            ));
        let tone = group(t!("Audio.Mixer.Tone").to_string())
            .child(number(
                "Audio.Mixer.HighPass",
                fields::HERTZ,
                bus.high_pass,
                |bus, value| bus.high_pass = value,
                cx,
            ))
            .child(number(
                "Audio.Mixer.LowPass",
                fields::HERTZ,
                bus.low_pass,
                |bus, value| bus.low_pass = value,
                cx,
            ))
            .child(number(
                "Audio.Mixer.Low",
                fields::TONE,
                bus.low,
                |bus, value| bus.low = value,
                cx,
            ))
            .child(number(
                "Audio.Mixer.Middle",
                fields::TONE,
                bus.middle,
                |bus, value| bus.middle = value,
                cx,
            ))
            .child(number(
                "Audio.Mixer.MiddleHz",
                fields::HERTZ,
                bus.middle_hz,
                |bus, value| bus.middle_hz = value,
                cx,
            ))
            .child(number(
                "Audio.Mixer.High",
                fields::TONE,
                bus.high,
                |bus, value| bus.high = value,
                cx,
            ));
        let mut compressor = group(t!("Audio.Mixer.Compressor").to_string());
        if let Some(settings) = &bus.compressor {
            compressor = compressor
                .child(number(
                    "Audio.Mixer.Above",
                    fields::LEVEL,
                    settings.above,
                    |bus, value| with_compressor(bus, |c| c.above = value),
                    cx,
                ))
                .child(number(
                    "Audio.Mixer.Ratio",
                    fields::RATIO,
                    settings.ratio,
                    |bus, value| with_compressor(bus, |c| c.ratio = value),
                    cx,
                ))
                .child(number(
                    "Audio.Mixer.Attack",
                    fields::BRIEF,
                    settings.attack,
                    |bus, value| with_compressor(bus, |c| c.attack = value),
                    cx,
                ))
                .child(number(
                    "Audio.Mixer.Release",
                    fields::BRIEF,
                    settings.release,
                    |bus, value| with_compressor(bus, |c| c.release = value),
                    cx,
                ))
                .child(number(
                    "Audio.Mixer.Makeup",
                    fields::MAKEUP,
                    settings.makeup,
                    |bus, value| with_compressor(bus, |c| c.makeup = value),
                    cx,
                ));
        }
        let evens_out = Switch::new("mixer-compressor")
            .checked(bus.compressor.is_some())
            .label(t!("Audio.Mixer.CompressorAbout").to_string())
            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                this.edit(format!("bus.{at}.compressor"), cx, |mixer| {
                    if let Some(bus) = mixer.buses.get_mut(at) {
                        bus.compressor = on.then(CompressorFile::default);
                    }
                });
            }));
        let compressor = compressor.when(can_edit, |group| group.child(evens_out));
        let has_compressor = can_edit || bus.compressor.is_some();
        let remove = Button::new("mixer-remove-bus")
            .icon(IconName::Trash)
            .label(t!("Audio.Mixer.RemoveBus").to_string())
            .ghost()
            .small()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.edit("bus.remove", cx, |mixer| mixer.remove_bus(at));
                this.show_bus(at.saturating_sub(1), cx);
            }));
        let column = || v_flex().flex_1().min_w(px(320.0)).gap_4();
        h_flex()
            .id("mixer-bus-page")
            .size_full()
            .p_4()
            .gap_8()
            .items_start()
            .overflow_y_scroll()
            .child(
                column()
                    .child(general)
                    .when(has_compressor, |column| column.child(compressor))
                    .when(at > 0 && can_edit, |column| {
                        column.child(h_flex().child(remove))
                    }),
            )
            .child(column().child(tone))
            .into_any_element()
    }
}

fn with_compressor(bus: &mut BusFile, set: impl FnOnce(&mut CompressorFile)) {
    if let Some(compressor) = &mut bus.compressor {
        set(compressor);
    }
}

/// The buses the one at `at` can play into: all but itself and those that
/// play into it.
fn parents_of(mixer: &MixerFile, at: usize) -> Vec<String> {
    let plays_through = |from: usize| {
        let path = std::iter::successors(Some(from), |at| mixer.parent(*at));
        path.take(mixer.buses.len()).any(|on| on == at)
    };
    (0..mixer.buses.len())
        .filter(|from| !plays_through(*from))
        .map(|from| mixer.buses[from].name.clone())
        .collect()
}

/// The left and right level beside a fader, on the fader's own scale.
fn meter_bars(meter: Meter, cx: &App) -> [Div; 2] {
    let theme = cx.theme();
    meter.peak.map(|peak| {
        let color = match peak {
            p if p > 0.0 => theme.danger,
            p if p > -6.0 => theme.warning,
            _ => theme.success,
        };
        div()
            .relative()
            .w(px(6.0))
            .rounded_sm()
            .bg(theme.muted)
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    .h(relative(fader_place(peak)))
                    .rounded_sm()
                    .bg(color),
            )
            // Where full scale is, for the fader too.
            .child(
                div()
                    .absolute()
                    .bottom(relative(fader_place(0.0)))
                    .left_0()
                    .w_full()
                    .h(px(1.0))
                    .bg(theme.foreground),
            )
    })
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    use super::*;

    #[test]
    fn a_bus_cannot_play_into_what_plays_into_it() {
        let mut mixer = MixerFile::default();
        let (effects, voice) = (mixer.bus("Effects").unwrap(), mixer.bus("Voice").unwrap());
        mixer.buses[voice].into = "Effects".into();
        assert_eq!(
            parents_of(&mixer, effects),
            ["Master", "Music", "Ambience", "Interface"]
        );
    }
}
