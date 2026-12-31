//! What the editor calls the nodes of a sound graph and what is wrong with
//! them.

use audio_component::graph::{Fault, Kind, Problem, SoundGraph};
use rust_i18n::t;

use super::edit::{Group, id, made};

pub fn group(group: Group) -> String {
    match group {
        Group::Sounds => t!("Audio.Graph.Group.Sounds"),
        Group::Choose => t!("Audio.Graph.Group.Choose"),
        Group::Combine => t!("Audio.Graph.Group.Combine"),
        Group::Change => t!("Audio.Graph.Group.Change"),
    }
    .to_string()
}

pub fn output() -> String {
    t!("Audio.Graph.Output").to_string()
}

pub fn more() -> String {
    t!("Audio.Graph.More").to_string()
}

pub fn circle() -> String {
    t!("Audio.Graph.Fault.Circle").to_string()
}

/// `step_wood` as people read it.
fn recording(name: &str) -> String {
    match name.split_once('_') {
        Some(("step", of)) => t!("Audio.Graph.Step", of = of).to_string(),
        Some(("hit", of)) => t!("Audio.Graph.Hit", of = of).to_string(),
        _ => name.to_owned(),
    }
}

fn kind(kind: &str) -> String {
    match kind {
        "file" => t!("Audio.Graph.Kind.File"),
        "recording" => t!("Audio.Graph.Kind.Recording"),
        "random" => t!("Audio.Graph.Kind.Random"),
        "turns" => t!("Audio.Graph.Kind.Turns"),
        "row" => t!("Audio.Graph.Kind.Row"),
        "layers" => t!("Audio.Graph.Kind.Layers"),
        "switch" => t!("Audio.Graph.Kind.Switch"),
        "blend" => t!("Audio.Graph.Kind.Blend"),
        "vary" => t!("Audio.Graph.Kind.Vary"),
        "follow" => t!("Audio.Graph.Kind.Follow"),
        "delay" => t!("Audio.Graph.Kind.Delay"),
        "repeat" => t!("Audio.Graph.Kind.Repeat"),
        other => return other.to_owned(),
    }
    .to_string()
}

/// What a node does, in a line.
pub fn help(of: &Kind) -> String {
    match of {
        Kind::File { .. } => t!("Audio.Graph.Help.File"),
        Kind::Recording { .. } => t!("Audio.Graph.Help.Recording"),
        Kind::Random { .. } => t!("Audio.Graph.Help.Random"),
        Kind::Turns { .. } => t!("Audio.Graph.Help.Turns"),
        Kind::Row { .. } => t!("Audio.Graph.Help.Row"),
        Kind::Layers { .. } => t!("Audio.Graph.Help.Layers"),
        Kind::Switch { .. } => t!("Audio.Graph.Help.Switch"),
        Kind::Blend { .. } => t!("Audio.Graph.Help.Blend"),
        Kind::Vary { .. } => t!("Audio.Graph.Help.Vary"),
        Kind::Follow { .. } => t!("Audio.Graph.Help.Follow"),
        Kind::Delay { .. } => t!("Audio.Graph.Help.Delay"),
        Kind::Repeat { .. } => t!("Audio.Graph.Help.Repeat"),
    }
    .to_string()
}

/// What the node picker calls what [`made`] makes of `definition`.
pub fn offered(definition: &str) -> String {
    match made(definition) {
        Kind::Recording { recording: of, .. } => recording(&of),
        other => kind(id(&other)),
    }
}

/// What a node is called: a sound by what it plays.
pub fn title(of: &Kind) -> String {
    match of {
        Kind::File { file, .. } if !file.trim().is_empty() => {
            let name = file.rsplit(['/', '\\']).next();
            name.unwrap_or_default().to_owned()
        }
        Kind::Recording { recording: of, .. } if !of.is_empty() => recording(of),
        other => kind(id(other)),
    }
}

/// `1.5`, `3`.
fn number(value: f32) -> String {
    format!("{}", (value * 100.0).round() / 100.0)
}

pub fn volume(volume: f32) -> String {
    if volume == 0.0 {
        String::new()
    } else {
        format!("{} dB", number(volume))
    }
}

/// How loud and how high, where that is not as it was recorded.
fn tune(loud: f32, pitch: f32) -> String {
    let pitch = (pitch != 0.0).then(|| format!("{} st", number(pitch)));
    let loud = Some(volume(loud)).filter(|loud| !loud.is_empty());
    let both: Vec<String> = loud.into_iter().chain(pitch).collect();
    both.join(", ")
}

fn span([from, to]: [f32; 2]) -> String {
    if from == to {
        number(from)
    } else {
        t!("Audio.Graph.Span", from = number(from), to = number(to)).to_string()
    }
}

/// What is said beside a node's title.
pub fn about(of: &Kind) -> String {
    match of {
        Kind::File {
            volume,
            pitch,
            looping,
            ..
        } => {
            let tune = tune(*volume, *pitch);
            match (looping, tune.is_empty()) {
                (false, _) => tune,
                (true, true) => t!("Audio.Loop").to_string(),
                (true, false) => format!("{tune}, {}", t!("Audio.Loop")),
            }
        }
        Kind::Recording { volume, pitch, .. } => tune(*volume, *pitch),
        other => match other.follows() {
            Some((by, _)) if !by.is_empty() => t!("Audio.Graph.By", by = by).to_string(),
            _ => String::new(),
        },
    }
}

/// What each input of a node is called.
pub fn inputs(of: &Kind) -> Vec<String> {
    let numbered = |count: usize| (1..=count).map(|n| n.to_string()).collect();
    match of {
        Kind::File { .. } | Kind::Recording { .. } => Vec::new(),
        Kind::Random { branches, .. } => {
            let whole: f32 = branches.iter().map(|branch| branch.weight.max(0.0)).sum();
            let share = |weight: f32| weight.max(0.0) / whole.max(f32::MIN_POSITIVE) * 100.0;
            let branches = branches.iter();
            branches
                .map(|branch| format!("{:.0} %", share(branch.weight)))
                .collect()
        }
        Kind::Turns { branches, .. } | Kind::Row { branches, .. } => numbered(branches.len()),
        Kind::Layers { branches, .. } => {
            let branches = branches.iter().enumerate();
            branches
                .map(|(at, branch)| match volume(branch.volume) {
                    plain if plain.is_empty() => (at + 1).to_string(),
                    volume => volume,
                })
                .collect()
        }
        Kind::Switch { branches, .. } => {
            let cases = branches.iter().map(|branch| branch.is.clone());
            cases
                .chain([t!("Audio.Graph.Otherwise").to_string()])
                .collect()
        }
        Kind::Blend { branches, .. } => branches.iter().map(|b| span(b.within)).collect(),
        Kind::Vary { volume, pitch, .. } => {
            let volume = (*volume != 0.0).then(|| format!("-{} dB", number(volume.abs())));
            let pitch = (*pitch != 0.0).then(|| format!("\u{b1}{} st", number(pitch.abs())));
            let both: Vec<String> = volume.into_iter().chain(pitch).collect();
            vec![both.join(", ")]
        }
        Kind::Follow { points, .. } => {
            let ends = points.first().zip(points.last());
            let ends = ends.map(|(first, last)| span([first.at, last.at]));
            vec![ends.unwrap_or_default()]
        }
        Kind::Delay { seconds, .. } => vec![format!("{} s", span(*seconds))],
        Kind::Repeat { times: 0, .. } => vec![t!("Audio.Graph.Endless").to_string()],
        Kind::Repeat { times, .. } => vec![t!("Audio.Graph.Times", count = times).to_string()],
    }
}

/// What to do about a fault of a graph, with where it is.
pub fn problem(graph: &SoundGraph, problem: &Problem) -> String {
    let node = problem.node.as_ref().and_then(|id| graph.nodes.get(id));
    let node = node.map_or_else(output, |node| title(&node.kind));
    let what = match &problem.what {
        Fault::Unconnected => t!("Audio.Graph.Fault.Unconnected").to_string(),
        Fault::Circle => circle(),
        Fault::NoFile => t!("Audio.Graph.Fault.NoFile").to_string(),
        Fault::GraphInGraph => t!("Audio.Graph.Fault.GraphInGraph").to_string(),
        Fault::NoParameter(by) if by.trim().is_empty() => {
            t!("Audio.Graph.Fault.ByNothing").to_string()
        }
        Fault::NoParameter(by) => t!("Audio.Graph.Fault.NoParameter", by = by).to_string(),
        Fault::OtherParameter(by) => t!("Audio.Graph.Fault.OtherParameter", by = by).to_string(),
    };
    format!("{node}: {what}")
}
