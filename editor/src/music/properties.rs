//! The right column: the settings of what is selected.

use audio_component::graph::Value;
use audio_component::music::{Case, Change, Layer, Music, Problem, Section, Then, Time};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::{ActiveTheme as _, Disableable as _, IconName, Sizable as _, h_flex, v_flex};

use super::edit;
use super::panel::{MusicPanel, Selected};
use super::words;
use crate::column::{column, watch};
use crate::document::Document;
use crate::fields::{self, Range, group, range};
use crate::form::{Form, Parametric as _, about, row, tried_range};

pub(super) const TEMPO: Range = range(20.0, 300.0, 1.0, 2, "BPM");
pub(super) const BEATS: Range = range(1.0, 16.0, 1.0, 0, "");
pub(super) const BARS: Range = range(0.0, 64.0, 1.0, 0, "");
pub(super) const EVERY: Range = range(1.0, 16.0, 1.0, 0, "");
pub(super) const TIMES: Range = range(0.0, 16.0, 1.0, 0, "");
pub(super) const PICKUP: Range = range(0.0, 10.0, 0.01, 3, "s");
pub(super) const RING: Range = range(0.0, 20.0, 0.1, 1, "s");
pub(super) const FADE: Range = range(0.0, 10.0, 0.05, 2, "s");

pub struct PropertiesPanel {
    of: WeakEntity<MusicPanel>,
    form: Form<Music>,
    focus: FocusHandle,
}

column!([] PropertiesPanel, "music-properties", "Audio.Graph.Properties");

/// A setting of the section at `at`.
fn of_section<V>(at: usize, set: fn(&mut Section, V)) -> impl Fn(&mut Music, V) + 'static
where
    V: 'static,
{
    move |music, value| {
        if let Some(section) = music.sections.get_mut(at) {
            set(section, value);
        }
    }
}

fn layer_of(music: &mut Music, section: usize, at: usize) -> Option<&mut Layer> {
    music.sections.get_mut(section)?.layers.get_mut(at)
}

/// When the section, or its `layer`, is so.
fn when_of(music: &mut Music, section: usize, layer: Option<usize>) -> Option<&mut Option<Case>> {
    match layer {
        Some(layer) => Some(&mut layer_of(music, section, layer)?.when),
        None => Some(&mut music.sections.get_mut(section)?.when),
    }
}

/// The change of a rule, or of the piece.
fn change_of(music: &mut Music, rule: Option<usize>) -> Option<&mut Change> {
    match rule {
        Some(rule) => Some(&mut music.rules.get_mut(rule)?.change),
        None => Some(&mut music.change),
    }
}

fn change_set<V: 'static>(
    rule: Option<usize>,
    set: fn(&mut Change, V),
) -> impl Fn(&mut Music, V) + 'static {
    move |music, value| {
        if let Some(change) = change_of(music, rule) {
            set(change, value);
        }
    }
}

/// `first`, and the sections, with the place of the one called `name` in that.
fn or_section(music: &Music, first: &str, name: Option<&str>) -> (Vec<String>, Option<usize>) {
    let names = music.sections.iter().map(|section| section.name.clone());
    let options = [t!(first).to_string()].into_iter().chain(names).collect();
    let at = match name {
        Some(name) => music.section(name).map(|at| at + 1),
        None => Some(0),
    };
    (options, at)
}

/// The name of the one that was picked from [`or_section`].
fn picked_section(music: &Music, at: usize) -> Option<String> {
    let section = music.sections.get(at.checked_sub(1)?)?;
    Some(section.name.clone())
}

fn times() -> Vec<String> {
    Time::ALL.map(words::time).into()
}

fn time_at(on: Time) -> Option<usize> {
    Time::ALL.iter().position(|time| *time == on)
}

impl PropertiesPanel {
    pub fn new(
        of: WeakEntity<MusicPanel>,
        document: Entity<Document<Music>>,
        cx: &mut Context<Self>,
    ) -> Self {
        watch(&of, cx);
        Self {
            of,
            form: Form::new(document),
            focus: cx.focus_handle(),
        }
    }

    /// A button that takes what is selected away, and more beside it.
    fn remove(
        &self,
        what: &str,
        others: Option<Button>,
        change: impl Fn(&mut Music) + 'static,
        cx: &App,
    ) -> Div {
        h_flex()
            .pt_2()
            .gap_1()
            .child(
                Button::new("remove-selected")
                    .debug_selector(|| "remove-selected".to_owned())
                    .icon(IconName::Trash)
                    .label(t!("Audio.Graph.Remove").to_string())
                    .ghost()
                    .small()
                    .disabled(!self.form.can_edit(cx))
                    .on_click(self.form.on_click(format!("{what}.remove"), change)),
            )
            .children(others)
    }

    fn heading(text: impl Into<SharedString>, cx: &App) -> AnyElement {
        div()
            .mt_2()
            .pt_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .text_xs()
            .child(text.into())
            .into_any_element()
    }

    /// When a section or a layer is so: nothing, or the values of a parameter.
    /// `never` is what is said without one.
    fn case(
        &mut self,
        music: &Music,
        (section, layer): (usize, Option<usize>),
        never: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let what = match layer {
            Some(layer) => format!("section.{section}.layer.{layer}.when"),
            None => format!("section.{section}.when"),
        };
        let held = &music.sections[section];
        let case = match layer {
            Some(layer) => held.layers[layer].when.clone(),
            None => held.when.clone(),
        };
        let names = music.parameters.iter().map(|p| p.name.clone());
        let options = [t!(never).to_string()].into_iter().chain(names).collect();
        let parameter = case.as_ref().and_then(|case| music.find(&case.by));
        let current = match &case {
            Some(_) => parameter.map(|at| at + 1),
            None => Some(0),
        };
        let by = move |music: &mut Music, at: usize| {
            let parameter = at.checked_sub(1).and_then(|at| music.parameters.get(at));
            let parameter = parameter.cloned();
            if let Some(when) = when_of(music, section, layer) {
                *when = parameter.map(|parameter| edit::follow(&parameter, when.as_ref()));
            }
        };
        let label = "Audio.Graph.Follows";
        let by = self
            .form
            .pick(format!("{what}.by"), label, options, current, by, cx);
        let mut settings = vec![by];
        let parameter = parameter.map(|at| &music.parameters[at]);
        let (Some(case), Some(parameter)) = (case, parameter) else {
            return settings;
        };
        if matches!(parameter.value, Value::Text(_)) {
            let set = move |case: &mut Option<Case>, text: &str| {
                if let Some(case) = case {
                    text.clone_into(&mut case.is);
                }
            };
            let what = format!("{what}.is");
            settings.push(match words::choices(Some(parameter)) {
                Some(choices) => {
                    let current = choices
                        .iter()
                        .position(|choice| case.holds(&Value::Text(choice.clone())));
                    let offered = choices.clone();
                    let set = move |music: &mut Music, at: usize| {
                        if let Some(when) = when_of(music, section, layer) {
                            set(when, &offered[at]);
                        }
                    };
                    self.form
                        .pick(what, "Audio.Graph.When", choices, current, set, cx)
                }
                None => {
                    let set = move |music: &mut Music, text: &str| {
                        if let Some(when) = when_of(music, section, layer) {
                            set(when, text);
                        }
                    };
                    let text = self.form.text(what, &case.is, set, window, cx);
                    row(t!("Audio.Graph.When").to_string(), text, cx)
                }
            });
            return settings;
        }
        let shown = tried_range(parameter);
        let within = case.within.unwrap_or_default();
        for (end, label) in [(0, "Audio.Graph.From"), (1, "Audio.Graph.To")] {
            let set = move |music: &mut Music, value: f32| {
                let when = when_of(music, section, layer).and_then(Option::as_mut);
                if let Some(case) = when {
                    let within = case.within.get_or_insert_default();
                    within[end] = value;
                    // The other end goes along when it is met.
                    if within[0] > within[1] {
                        within[1 - end] = value;
                    }
                }
            };
            // Its range is part of what a slider is.
            let what = format!("{what}.{end}.{}.{}", shown.min, shown.max);
            settings.push(
                self.form
                    .number(what, label, shown, within[end], set, window, cx),
            );
        }
        settings
    }

    /// How it goes from one section to another: by a rule, or by none.
    fn change(
        &mut self,
        music: &Music,
        rule: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let change = rule.map_or(&music.change, |at| &music.rules[at].change);
        let what = |field: &str| match rule {
            Some(at) => format!("rule.{at}.{field}"),
            None => format!("change.{field}"),
        };
        let on = change_set(rule, |change, at: usize| change.on = Time::ALL[at]);
        let label = "Audio.Music.ChangeOn";
        let (now, form) = (time_at(change.on), &self.form);
        let mut settings = vec![form.pick(what("on"), label, times(), now, on, cx)];
        if edit::counts(change.on) {
            let set = change_set(rule, |change, every: f32| change.every = every as u32);
            let (label, every) = ("Audio.Music.Every", change.every.max(1) as f32);
            settings.push(
                self.form
                    .number(what("every"), label, EVERY, every, set, window, cx),
            );
        }
        if change.on != Time::End {
            let set = change_set(rule, |change, value| change.fade_out = value);
            let (label, value) = ("Audio.Music.FadeOut", change.fade_out);
            settings.push(
                self.form
                    .number(what("fade_out"), label, FADE, value, set, window, cx),
            );
            let set = change_set(rule, |change, value| change.fade_in = value);
            let (label, value) = ("Audio.Music.FadeIn", change.fade_in);
            settings.push(
                self.form
                    .number(what("fade_in"), label, FADE, value, set, window, cx),
            );
        }
        let (options, now) = or_section(music, "Audio.Music.Nothing", change.through.as_deref());
        let through = move |music: &mut Music, at: usize| {
            let through = picked_section(music, at);
            if let Some(change) = change_of(music, rule) {
                change.through = through;
            }
        };
        let label = "Audio.Music.PlayFirst";
        settings.push(
            self.form
                .pick(what("through"), label, options, now, through, cx),
        );
        let same = change_set(rule, |change, on| change.same_place = on);
        let label = "Audio.Music.SamePlace";
        settings.push(
            self.form
                .toggle(what("same"), label, change.same_place, same, cx),
        );
        settings
    }

    fn piece(&mut self, music: &Music, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let numbers: [(&str, &str, Range, f32, fn(&mut Music, f32)); 3] = [
            ("tempo", "Audio.Music.Tempo", TEMPO, music.tempo, |m, v| {
                m.tempo = v;
            }),
            (
                "beats",
                "Audio.Music.Beats",
                BEATS,
                music.beats as f32,
                |m, v| m.beats = v as u32,
            ),
            (
                "volume",
                "Audio.Graph.Volume",
                fields::VOLUME,
                music.volume,
                |m, v| m.volume = v,
            ),
        ];
        let numbers = numbers.map(|(what, label, range, value, set)| {
            self.form
                .number(what.to_owned(), label, range, value, set, window, cx)
        });
        let (options, now) = or_section(music, "Audio.Music.Called", music.start.as_deref());
        let set = |music: &mut Music, at| music.start = picked_section(music, at);
        let label = "Audio.Music.Start";
        let start = self.form.pick("start".into(), label, options, now, set, cx);
        let on = |music: &mut Music, at: usize| music.layers.on = Time::ALL[at];
        let (label, now) = ("Audio.Music.LayersOn", time_at(music.layers.on));
        let on = self
            .form
            .pick("layers.on".into(), label, times(), now, on, cx);
        let fade = self.form.number(
            "layers.fade".into(),
            "Audio.Music.LayersFade",
            FADE,
            music.layers.fade,
            |music, value| music.layers.fade = value,
            window,
            cx,
        );
        group(t!("Audio.Music.Piece").to_string())
            .child(about(t!("Audio.Music.PieceAbout").to_string(), cx))
            .children(numbers)
            .child(start)
            .child(Self::heading(t!("Audio.Music.LayersAbout").to_string(), cx))
            .child(on)
            .child(fade)
            .child(Self::heading(t!("Audio.Music.ChangeAbout").to_string(), cx))
            .children(self.change(music, None, window, cx))
    }

    fn section(
        &mut self,
        music: &Music,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let section = &music.sections[at];
        let what = |field: &str| format!("section.{at}.{field}");
        let rename = move |music: &mut Music, name: &str| {
            // Another's name would join the two.
            if music.section(name).is_none_or(|there| there == at) {
                music.rename_section(at, name);
            }
        };
        let name = self
            .form
            .text(what("name"), &section.name, rename, window, cx);
        let mut settings = vec![row(t!("Audio.Graph.Name").to_string(), name, cx)];
        settings.push(Self::heading(t!("Audio.Music.WhenAbout").to_string(), cx));
        settings.extend(self.case(music, (at, None), "Audio.Music.NeverCalled", window, cx));

        settings.push(Self::heading(t!("Audio.Music.LengthAbout").to_string(), cx));
        let (tempo, beats) = music.meter(at);
        let own = section.tempo.is_some() || section.beats.is_some();
        let set = move |music: &mut Music, on: bool| {
            let meter = on.then(|| music.meter(at));
            if let Some(section) = music.sections.get_mut(at) {
                section.tempo = meter.map(|(tempo, _)| tempo);
                section.beats = meter.map(|(_, beats)| beats);
            }
        };
        let label = "Audio.Music.OwnMeter";
        settings.push(self.form.toggle(what("own"), label, own, set, cx));
        type Set = fn(&mut Section, f32);
        let mut numbers: Vec<(&str, &str, Range, f32, Set)> = Vec::new();
        if own {
            numbers.push(("tempo", "Audio.Music.Tempo", TEMPO, tempo, |s, v| {
                s.tempo = Some(v);
            }));
            let beats = beats as f32;
            numbers.push(("beats", "Audio.Music.Beats", BEATS, beats, |s, v| {
                s.beats = Some(v as u32);
            }));
        }
        let bars = section.bars as f32;
        numbers.push(("bars", "Audio.Music.Bars", BARS, bars, |s, v| {
            s.bars = v as u32;
        }));
        let pickup = section.pickup;
        numbers.push(("pickup", "Audio.Music.Pickup", PICKUP, pickup, |s, v| {
            s.pickup = v;
        }));
        numbers.push(("tail", "Audio.Music.Tail", RING, section.tail, |s, v| {
            s.tail = v;
        }));
        let times = section.times as f32;
        numbers.push(("times", "Audio.Graph.HowOften", TIMES, times, |s, v| {
            s.times = v as u32;
        }));
        for (field, label, range, value, set) in numbers {
            let set = of_section(at, set);
            settings.push(
                self.form
                    .number(what(field), label, range, value, set, window, cx),
            );
        }
        if section.times > 0 {
            let names = music.sections.iter().map(|section| section.name.clone());
            let first = ["Audio.Music.ThenCalled", "Audio.Music.ThenStop"];
            let first = first.map(|label| t!(label).to_string());
            let options = first.into_iter().chain(names).collect();
            let now = match &section.then {
                Then::Called => Some(0),
                Then::Stop => Some(1),
                Then::Section(name) => music.section(name).map(|at| at + 2),
            };
            let set = move |music: &mut Music, picked: usize| {
                let then = match picked {
                    0 => Then::Called,
                    1 => Then::Stop,
                    section => Then::Section(music.sections[section - 2].name.clone()),
                };
                if let Some(section) = music.sections.get_mut(at) {
                    section.then = then;
                }
            };
            let label = "Audio.Music.Then";
            settings.push(self.form.pick(what("then"), label, options, now, set, cx));
        }
        let raise = move |music: &mut Music| {
            if at > 0 && at < music.sections.len() {
                music.sections.swap(at - 1, at);
            }
        };
        let raise = (at > 0).then(|| {
            let tip = "Audio.Music.Raise";
            self.form
                .button(what("raise"), IconName::ArrowUp, tip, raise, cx)
        });
        let remove = move |music: &mut Music| {
            if at < music.sections.len() {
                music.sections.remove(at);
            }
        };
        group(section.name.clone())
            .children(settings)
            .child(self.remove("section", raise, remove, cx))
    }

    fn layer(
        &mut self,
        music: &Music,
        (section, at): (usize, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let layer = &music.sections[section].layers[at];
        let what = |field: &str| format!("section.{section}.layer.{at}.{field}");
        let rename = move |music: &mut Music, name: &str| {
            if let Some(layer) = layer_of(music, section, at) {
                name.clone_into(&mut layer.name);
            }
        };
        let name = self
            .form
            .text(what("name"), &layer.name, rename, window, cx);
        let mut settings = vec![row(t!("Audio.Graph.Name").to_string(), name, cx)];
        for (n, file) in layer.files.iter().enumerate() {
            let set = move |music: &mut Music, path: &str| {
                let layer = layer_of(music, section, at);
                if let Some(file) = layer.and_then(|layer| layer.files.get_mut(n)) {
                    path.clone_into(file);
                }
            };
            let what = what(&format!("file.{n}"));
            let picker = self.form.recording(what.clone(), file, set, window, cx);
            let remove = move |music: &mut Music| {
                if let Some(layer) = layer_of(music, section, at)
                    && n < layer.files.len()
                {
                    layer.files.remove(n);
                }
            };
            let what = format!("{what}.remove");
            let tip = "Audio.Graph.Remove";
            let remove = self.form.button(what, IconName::Trash, tip, remove, cx);
            let picked = h_flex()
                .gap_1()
                .child(div().flex_1().min_w_0().child(picker))
                .when(layer.files.len() > 1, |row| row.child(remove));
            let label = if n == 0 {
                t!("Audio.Graph.File").to_string()
            } else {
                String::new()
            };
            settings.push(row(label, picked, cx));
        }
        let add = move |music: &mut Music| {
            if let Some(layer) = layer_of(music, section, at) {
                layer.files.push(String::new());
            }
        };
        let tip = "Audio.Music.AddFileAbout";
        let add = self.form.button(what("file"), IconName::Plus, tip, add, cx);
        let add = add.label(t!("Audio.Music.AddFile").to_string());
        settings.push(row(String::new(), h_flex().child(add), cx));
        let set = move |music: &mut Music, value: f32| {
            if let Some(layer) = layer_of(music, section, at) {
                layer.volume = value;
            }
        };
        let (label, range) = ("Audio.Graph.Volume", fields::VOLUME);
        settings.push(self.form.number(
            what("volume"),
            label,
            range,
            layer.volume,
            set,
            window,
            cx,
        ));
        settings.push(Self::heading(t!("Audio.Music.HeardAbout").to_string(), cx));
        settings.extend(self.case(music, (section, Some(at)), "Audio.Music.Always", window, cx));
        if layer
            .when
            .as_ref()
            .is_some_and(|when| when.within.is_some())
        {
            let set = move |music: &mut Music, value: f32| {
                if let Some(layer) = layer_of(music, section, at) {
                    layer.beyond = value.max(0.0);
                }
            };
            let (label, range) = ("Audio.Music.Beyond", fields::FREE);
            settings.push(self.form.number(
                what("beyond"),
                label,
                range,
                layer.beyond,
                set,
                window,
                cx,
            ));
        }
        let raise = move |music: &mut Music| {
            let held = music.sections.get_mut(section);
            if let Some(held) = held.filter(|held| at > 0 && at < held.layers.len()) {
                held.layers.swap(at - 1, at);
            }
        };
        let raise = (at > 0).then(|| {
            let tip = "Audio.Music.Raise";
            self.form
                .button(what("raise"), IconName::ArrowUp, tip, raise, cx)
        });
        let remove = move |music: &mut Music| {
            let held = music.sections.get_mut(section);
            if let Some(held) = held.filter(|held| at < held.layers.len()) {
                held.layers.remove(at);
            }
        };
        group(words::layer(music, section, at))
            .children(settings)
            .child(self.remove("layer", raise, remove, cx))
    }

    fn rule(
        &mut self,
        music: &Music,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let rule = &music.rules[at];
        type Set = fn(&mut audio_component::music::Rule, Option<String>);
        let ends: [(&str, &str, Option<&str>, Set); 2] = [
            (
                "from",
                "Audio.Graph.From",
                rule.from.as_deref(),
                |r, name| {
                    r.from = name;
                },
            ),
            ("to", "Audio.Graph.To", rule.to.as_deref(), |r, name| {
                r.to = name;
            }),
        ];
        let ends = ends.map(|(what, label, name, set)| {
            let (options, now) = or_section(music, "Audio.Music.Any", name);
            let set = move |music: &mut Music, picked: usize| {
                let name = picked_section(music, picked);
                if let Some(rule) = music.rules.get_mut(at) {
                    set(rule, name);
                }
            };
            let what = format!("rule.{at}.{what}");
            self.form.pick(what, label, options, now, set, cx)
        });
        let raise = move |music: &mut Music| {
            if at > 0 && at < music.rules.len() {
                music.rules.swap(at - 1, at);
            }
        };
        let raise = (at > 0).then(|| {
            let (what, tip) = (format!("rule.{at}.raise"), "Audio.Music.Raise");
            self.form.button(what, IconName::ArrowUp, tip, raise, cx)
        });
        let remove = move |music: &mut Music| {
            if at < music.rules.len() {
                music.rules.remove(at);
            }
        };
        group(words::rule(rule))
            .child(about(t!("Audio.Music.RuleAbout").to_string(), cx))
            .children(ends)
            .children(self.change(music, Some(at), window, cx))
            .child(self.remove("rule", raise, remove, cx))
    }
}

impl Render for PropertiesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(panel) = self.of.upgrade() else {
            return div().into_any_element();
        };
        let (music, selected, faults) = {
            let panel = panel.read(cx);
            let (music, selected) = (panel.music(cx).clone(), panel.selected);
            let is_here = |problem: &&Problem| Selected::of(problem.at) == selected;
            let faults = panel.problems.iter().filter(is_here);
            let faults = faults.map(|problem| words::problem(&music, problem));
            let mut faults: Vec<String> = faults.collect();
            if let Selected::Layer(section, at) = selected {
                let mut files = music.sections[section].layers[at].files.iter();
                if files.any(|file| panel.waves.is_unreadable(file)) {
                    faults.push(t!("Audio.Music.Fault.Unreadable").to_string());
                }
            }
            (music, selected, faults)
        };
        let shown = match selected {
            Selected::Piece => self.piece(&music, window, cx),
            Selected::Section(at) => self.section(&music, at, window, cx),
            Selected::Layer(section, at) => self.layer(&music, (section, at), window, cx),
            Selected::Rule(at) => self.rule(&music, at, window, cx),
            Selected::Parameter(at) => self.form.parameter(at, window, cx),
        };
        let color = cx.theme().warning;
        let faults = faults.into_iter();
        v_flex()
            .id("music-properties")
            .size_full()
            .p_3()
            .gap_2()
            .overflow_y_scroll()
            .track_focus(&self.focus)
            .children(faults.map(|fault| div().text_xs().text_color(color).child(fault)))
            .child(shown)
            .into_any_element()
    }
}
