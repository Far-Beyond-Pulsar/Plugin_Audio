//! How the music editor says what a piece does.

use audio_component::graph::{Parameter, Value};
use audio_component::music::{Case, Change, Fault, Music, Place, Problem, Rule, Then, Time};
use rust_i18n::t;

use super::edit;

/// `1.5`, `3`.
fn number(value: f32) -> String {
    format!("{}", (value * 100.0).round() / 100.0)
}

pub fn time(on: Time) -> String {
    match on {
        Time::Now => t!("Audio.Music.On.Now"),
        Time::Beat => t!("Audio.Music.On.Beat"),
        Time::Bar => t!("Audio.Music.On.Bar"),
        Time::End => t!("Audio.Music.On.End"),
    }
    .to_string()
}

/// `When Danger is 0.5 to 1`.
pub fn case(case: &Case) -> String {
    let is = match case.within {
        Some([from, to]) if from == to => number(from),
        Some([from, to]) => {
            t!("Audio.Graph.Span", from = number(from), to = number(to)).to_string()
        }
        None => case.is.clone(),
    };
    t!("Audio.Music.Case", by = case.by, is = is).to_string()
}

/// When a change happens and what is in between.
pub fn change(change: &Change) -> String {
    let every = change.every.max(1);
    let on = match change.on {
        Time::Beat if every > 1 => t!("Audio.Music.EveryBeats", count = every).to_string(),
        Time::Bar if every > 1 => t!("Audio.Music.EveryBars", count = every).to_string(),
        on => time(on),
    };
    match &change.through {
        Some(through) => format!("{on}, {}", t!("Audio.Music.Through", section = through)),
        None => on,
    }
}

pub fn rule(rule: &Rule) -> String {
    let any = || t!("Audio.Music.Any").to_string();
    let from = rule.from.clone().unwrap_or_else(any);
    let to = rule.to.clone().unwrap_or_else(any);
    t!("Audio.Music.Rule", from = from, to = to).to_string()
}

/// How long the section at `at` is and what follows it.
pub fn section(music: &Music, at: usize) -> String {
    let section = &music.sections[at];
    let (tempo, beats) = music.meter(at);
    let mut said = Vec::new();
    match section.bars {
        0 => {}
        1 => said.push(t!("Audio.Music.BarLong").to_string()),
        bars => said.push(t!("Audio.Music.BarsLong", count = bars).to_string()),
    }
    if section.tempo.is_some() || section.beats.is_some() {
        said.push(meter(tempo, beats));
    }
    let then = match &section.then {
        Then::Called => None,
        Then::Stop => Some(t!("Audio.Music.ThenStop").to_string()),
        Then::Section(name) => Some(t!("Audio.Music.ThenSection", section = name).to_string()),
    };
    match section.times {
        0 => return said.join(", "),
        1 => said.push(t!("Audio.Music.Once").to_string()),
        times => said.push(t!("Audio.Graph.Times", count = times).to_string()),
    }
    said.extend(then);
    said.join(", ")
}

pub fn meter(tempo: f32, beats: u32) -> String {
    t!("Audio.Music.Meter", tempo = number(tempo), beats = beats).to_string()
}

/// When the game calls for a section, or that it does not.
pub fn called(when: Option<&Case>) -> String {
    when.map_or_else(|| t!("Audio.Music.NeverCalled").to_string(), case)
}

pub fn layer(music: &Music, section: usize, at: usize) -> String {
    let layer = &music.sections[section].layers[at];
    if !layer.name.trim().is_empty() {
        return layer.name.clone();
    }
    match layer.files.iter().find(|file| !file.trim().is_empty()) {
        Some(file) => edit::stem(file),
        None => t!("Audio.Music.Layer", n = at + 1).to_string(),
    }
}

/// What to do about a fault, with where it is.
pub fn problem(music: &Music, problem: &Problem) -> String {
    let named = |at: usize| music.sections[at].name.clone();
    let place = match problem.at {
        Place::Piece => t!("Audio.Music.Piece").to_string(),
        Place::Section(at) => named(at),
        Place::Layer(at, of) => format!("{}, {}", named(at), layer(music, at, of)),
        Place::Rule(at) => rule(&music.rules[at]),
    };
    let what = match &problem.what {
        Fault::Empty => t!("Audio.Music.Fault.Empty"),
        Fault::SameName(name) => t!("Audio.Music.Fault.SameName", name = name),
        Fault::NoFile => t!("Audio.Graph.Fault.NoFile"),
        Fault::NoRecording => t!("Audio.Music.Fault.NoRecording"),
        Fault::NoSection(name) => t!("Audio.Music.Fault.NoSection", name = name),
        Fault::NoParameter(by) => t!("Audio.Graph.Fault.NoParameter", by = by),
    };
    format!("{place}: {what}")
}

/// Whether the text of a parameter is one of a few.
pub fn choices(parameter: Option<&Parameter>) -> Option<Vec<String>> {
    let parameter = parameter?;
    let is_text = matches!(parameter.value, Value::Text(_));
    (is_text && !parameter.choices.is_empty()).then(|| parameter.choices.clone())
}
