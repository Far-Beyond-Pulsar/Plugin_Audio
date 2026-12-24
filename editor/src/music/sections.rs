//! The middle: every section with its layers along its bars, and how the
//! music goes from one to another.

use std::sync::Arc;

use audio_component::music::{Music, Place};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use plugin_editor_api::AssetPayload;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _, StyledExt as _,
    h_flex, v_flex,
};

use super::edit;
use super::panel::{MusicPanel, Selected};
use super::waves::Strip;
use super::words;
use crate::column::{column, watch};
use crate::fields::dragged_sound;
use crate::tab::Editor as _;

/// Of the column of names.
const NAMES: Pixels = px(132.0);

pub struct SectionsPanel {
    of: WeakEntity<MusicPanel>,
    focus: FocusHandle,
}

column!([] SectionsPanel, "music-sections", "Audio.Music.Sections");

impl SectionsPanel {
    pub fn new(of: WeakEntity<MusicPanel>, cx: &mut Context<Self>) -> Self {
        watch(&of, cx);
        Self {
            of,
            focus: cx.focus_handle(),
        }
    }
}

impl Render for SectionsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self
            .of
            .upgrade()
            .map(|panel| panel.update(cx, |panel, cx| panel.sections(cx)));
        div().size_full().track_focus(&self.focus).children(shown)
    }
}

/// What a drop of a sound does here.
fn on_sound(
    cx: &Context<MusicPanel>,
    what: &'static str,
    change: impl Fn(&mut Music, &str) -> Option<Selected> + 'static,
) -> impl Fn(&AssetPayload, &mut Window, &mut App) + 'static {
    cx.listener(move |this, dragged: &AssetPayload, _, cx| {
        if let Some(sound) = dragged_sound(dragged) {
            this.edit(what, cx, |music| change(music, &sound));
        }
    })
}

impl MusicPanel {
    fn sections(&self, cx: &mut Context<Self>) -> AnyElement {
        let music = self.music(cx).clone();
        let new_section = on_sound(cx, "section.add", |music, sound| {
            let at = edit::add_section(music, &edit::stem(sound));
            edit::add_layer(music, at, Some(sound));
            Some(Selected::Section(at))
        });
        let cards = (0..music.sections.len()).map(|at| self.section(&music, at, cx));
        let cards: Vec<AnyElement> = cards.collect();
        v_flex()
            .id("music-sections")
            .size_full()
            .p_3()
            .gap_3()
            .overflow_y_scroll()
            .on_drop(new_section)
            .when(cards.is_empty(), |list| {
                let hint = t!("Audio.Music.NoSections").to_string();
                list.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(hint),
                )
            })
            .children(cards)
            .child(self.changes(&music, cx))
            .into_any_element()
    }

    fn is_wrong(&self, is_there: impl Fn(Place) -> bool) -> bool {
        self.problems.iter().any(|problem| is_there(problem.at))
    }

    fn section(&self, music: &Music, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let section = &music.sections[at];
        let preview = self.tab().preview.read(cx);
        let place = preview.heard().at.as_ref();
        let is_here = place.is_some_and(|place| place.section == at);
        let is_next = place.is_some_and(|place| place.next == Some(at));
        let playhead = place.filter(|_| is_here).map(|place| place.at);
        let is_selected = self.selected == Selected::Section(at);
        let is_wrong = self.is_wrong(|place| place == Place::Section(at));

        let seconds = |file: &str| Some(self.waves.of(file)?.seconds);
        let (tempo, beats) = music.meter(at);
        let pickup = f64::from(section.pickup);
        let long = music.length(at, seconds);
        let files = section
            .layers
            .iter()
            .filter_map(|layer| layer.files.first());
        let longest = files.filter_map(|file| seconds(file)).fold(0.0, f64::max);
        let strip = Strip {
            wave: None,
            pickup,
            long,
            shown: longest.max(pickup + long),
            beat: 60.0 / f64::from(tempo),
            beats,
            playhead,
        };

        let theme = cx.theme();
        let border = if is_wrong {
            theme.warning
        } else if is_here {
            theme.success
        } else if is_selected {
            theme.primary
        } else {
            theme.border
        };
        let muted = theme.muted_foreground;
        let badge = if is_here {
            Some((t!("Audio.Music.Here"), theme.success))
        } else {
            is_next.then(|| (t!("Audio.Music.Next"), theme.warning))
        };
        let (chosen, hover) = (theme.list_active, theme.list_hover);
        let small = move |text: String| div().text_xs().text_color(muted).child(text);
        let head = h_flex()
            .id(("music-section", at))
            .debug_selector(move || format!("music-section-{at}"))
            .px_2()
            .py_1()
            .gap_2()
            .cursor_pointer()
            .when(is_selected, |head| head.bg(chosen))
            .hover(move |head| head.bg(hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select(Selected::Section(at), cx);
            }))
            .child(
                Button::new(("music-go", at))
                    .debug_selector(move || format!("music-go-{at}"))
                    .icon(IconName::Play)
                    .xsmall()
                    .selected(is_here)
                    .tooltip(t!("Audio.Music.Go").to_string())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.go(at, cx);
                    })),
            )
            .child(div().text_sm().font_semibold().child(section.name.clone()))
            .children(
                badge
                    .map(|(text, color)| div().text_xs().text_color(color).child(text.to_string())),
            )
            .child(small(words::called(section.when.as_ref())))
            .child(div().flex_1())
            .child(small(words::section(music, at)))
            .child(
                Button::new(("add-layer", at))
                    .debug_selector(move || format!("add-layer-{at}"))
                    .icon(IconName::Plus)
                    .ghost()
                    .xsmall()
                    .disabled(!self.can_edit(cx))
                    .tooltip(t!("Audio.Music.AddLayer").to_string())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.edit("layer.add", cx, |music| {
                            Some(Selected::Layer(at, edit::add_layer(music, at, None)?))
                        });
                    })),
            );
        let new_layer = on_sound(cx, "layer.add", move |music, sound| {
            Some(Selected::Layer(
                at,
                edit::add_layer(music, at, Some(sound))?,
            ))
        });
        let layers = (0..section.layers.len()).map(|of| self.layer(music, at, of, &strip, cx));
        let layers: Vec<AnyElement> = layers.collect();
        v_flex()
            .id(("music-card", at))
            .flex_none()
            .w_full()
            .rounded(px(6.0))
            .overflow_hidden()
            .border_1()
            .border_color(border)
            .on_drop(new_layer)
            .child(head)
            .child(
                h_flex()
                    .child(div().w(NAMES).flex_none())
                    .child(strip.ruler(cx)),
            )
            .when(layers.is_empty(), |card| {
                let hint = small(t!("Audio.Music.NoLayers").to_string());
                card.child(div().px_2().py_2().child(hint))
            })
            .children(layers)
            .into_any_element()
    }

    fn layer(
        &self,
        music: &Music,
        section: usize,
        at: usize,
        strip: &Strip,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let layer = &music.sections[section].layers[at];
        let first = layer.files.first().map_or("", String::as_str);
        let preview = self.tab().preview.read(cx);
        let heard = preview.heard().layers.iter();
        let level = heard
            .filter(|heard| (heard.section, heard.layer) == (section, at))
            .map(|heard| heard.level)
            .reduce(f32::max);
        // What plays but is not heard is pale.
        let level = if preview.is_playing() {
            level.unwrap_or(0.0)
        } else {
            1.0
        };
        let strip = Strip {
            wave: self.waves.of(first).map(Arc::clone),
            ..strip.clone()
        };
        let selected = Selected::Layer(section, at);
        let is_wrong = self.is_wrong(|place| place == Place::Layer(section, at))
            || self.waves.is_unreadable(first);
        let theme = cx.theme();
        let (chosen, hover, muted) = (theme.list_active, theme.list_hover, theme.muted_foreground);
        let color = if is_wrong {
            theme.warning
        } else {
            theme.foreground
        };
        let mut about = Vec::new();
        about.extend(layer.when.as_ref().map(words::case));
        if layer.files.len() > 1 {
            about.push(t!("Audio.Music.InTurn", count = layer.files.len()).to_string());
        }
        let new_file = on_sound(cx, "layer.file", move |music, sound| {
            edit::add_file(music.sections.get_mut(section)?.layers.get_mut(at)?, sound);
            Some(selected)
        });
        h_flex()
            .id(SharedString::from(format!("music-layer-{section}-{at}")))
            .debug_selector(move || format!("music-layer-{section}-{at}"))
            .h(px(44.0))
            .w_full()
            .border_t_1()
            .border_color(theme.border)
            .cursor_pointer()
            .when(self.selected == selected, |row| row.bg(chosen))
            .hover(move |row| row.bg(hover))
            .on_click(cx.listener(move |this, _, _, cx| this.select(selected, cx)))
            .on_drop(new_file)
            .child(
                v_flex()
                    .w(NAMES)
                    .flex_none()
                    .px_2()
                    .child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(color)
                            .child(words::layer(music, section, at)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(muted)
                            .child(about.join(", ")),
                    ),
            )
            .child(strip.drawn(0.25 + 0.75 * level.clamp(0.0, 1.0), cx))
            .into_any_element()
    }

    /// How it goes from one section to another.
    fn changes(&self, music: &Music, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (chosen, hover, muted) = (theme.list_active, theme.list_hover, theme.muted_foreground);
        let (warning, foreground) = (theme.warning, theme.foreground);
        let row = |selected: Selected, what: String, how: String, is_wrong: bool| {
            let id = SharedString::from(format!("music-change-{selected:?}"));
            let selector = id.clone();
            h_flex()
                .id(id)
                .debug_selector(move || selector.to_string())
                .px_2()
                .py_1()
                .gap_3()
                .rounded(px(4.0))
                .text_xs()
                .cursor_pointer()
                .when(self.selected == selected, |row| row.bg(chosen))
                .hover(move |row| row.bg(hover))
                .on_click(cx.listener(move |this, _, _, cx| this.select(selected, cx)))
                .child(
                    div()
                        .w(px(220.0))
                        .flex_none()
                        .truncate()
                        .text_color(if is_wrong { warning } else { foreground })
                        .child(what),
                )
                .child(div().flex_1().truncate().text_color(muted).child(how))
        };
        let rules: Vec<_> = music
            .rules
            .iter()
            .enumerate()
            .map(|(at, rule)| {
                let is_wrong = self.is_wrong(|place| place == Place::Rule(at));
                let how = words::change(&rule.change);
                row(Selected::Rule(at), words::rule(rule), how, is_wrong)
            })
            .collect();
        let otherwise = if rules.is_empty() {
            t!("Audio.Music.AnyChange")
        } else {
            t!("Audio.Music.OtherChange")
        };
        let otherwise = row(
            Selected::Piece,
            otherwise.to_string(),
            words::change(&music.change),
            false,
        );
        let add = Button::new("add-rule")
            .debug_selector(|| "add-rule".to_owned())
            .icon(IconName::Plus)
            .label(t!("Audio.Music.AddRule").to_string())
            .ghost()
            .xsmall()
            .disabled(!self.can_edit(cx))
            .on_click(cx.listener(|this, _, _, cx| {
                this.edit("rule.add", cx, |music| {
                    Some(Selected::Rule(edit::add_rule(music)))
                });
            }));
        v_flex()
            .flex_none()
            .w_full()
            .gap_1()
            .child(
                h_flex()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .font_semibold()
                            .child(t!("Audio.Music.Changes").to_string()),
                    )
                    .child(add),
            )
            .children(rules)
            .child(otherwise)
            .into_any_element()
    }
}
