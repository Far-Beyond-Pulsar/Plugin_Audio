//! A sound that plays: one recording, or those that a sound graph or a piece
//! of music makes it of.
//!
//! A [`Graph`] is a [`SoundGraph`] ready to be played, shared by all that
//! play it. A [`Cue`] is one of those: which recordings it chose, and what
//! comes next. Its [`tick`](Cue::tick) starts what is due and sets the volume
//! and the pitch of each [`Part`]; where they are heard from is up to whoever
//! plays it. What follows another recording does so to the sample: it is
//! started ahead of time, to begin as that ends. How music goes on is
//! [`score`](crate::score)'s.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use quasar_audio::{Placed, Start, VoiceControl};

use crate::asset::Asset;
use crate::engine::{After, AudioEngine, PlayCommand};
use crate::graph::{Input, Kind, Parameter, Parameters, Point, SoundGraph, Value, check, key};
use crate::music::Time;
use crate::recorded::{Bank, Recording};
use crate::score::{Beat, Performance, Score};

/// Seconds before the end of a recording at which what follows it is started.
const AHEAD: f64 = 0.25;
/// Seconds until something that could not be played is tried again.
const AGAIN: f32 = 1.0;

/// Numbers that look random (SplitMix64).
pub fn roll(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut bits = *state;
    bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    bits ^ (bits >> 31)
}

/// One from `least` to `most`.
fn between(dice: &mut u64, [least, most]: [f32; 2]) -> f32 {
    let share = (roll(dice) >> 40) as f32 / (1u32 << 24) as f32;
    least + (most - least) * share
}

/// How loud and how high something is against another: both are multiplied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Tune {
    gain: f32,
    pitch: f32,
}

impl Tune {
    const PLAIN: Self = Self {
        gain: 1.0,
        pitch: 1.0,
    };

    /// Of `volume` decibels and `pitch` semitones. A file is written by
    /// people and tools: what is out of range is brought in.
    pub(crate) fn of(volume: f32, pitch: f32) -> Self {
        let finite = |value: f32| if value.is_finite() { value } else { 0.0 };
        Self {
            gain: 10.0f32.powf(finite(volume).clamp(-120.0, 24.0) / 20.0),
            pitch: 2.0f32.powf(finite(pitch).clamp(-48.0, 24.0) / 12.0),
        }
    }

    pub(crate) fn with(self, other: Self) -> Self {
        Self {
            gain: self.gain * other.gain,
            pitch: self.pitch * other.pitch,
        }
    }
}

// ── A graph that can be played ──────────────────────────────────────────────

/// The place of a step in its [`Graph`]; `None` is silence.
type Of = Option<usize>;

enum Does {
    Play {
        asset: Asset,
        tune: Tune,
        looping: bool,
    },
    Recording {
        bank: Bank,
        tune: Tune,
    },
    Random {
        branches: Vec<(Of, f32)>,
        repeats: bool,
    },
    Turns(Vec<Of>),
    Row(Vec<Of>),
    Layers(Vec<(Of, Tune)>),
    Switch {
        by: usize,
        branches: Vec<(String, Of)>,
        otherwise: Of,
    },
    /// Each with where it is heard in full, and how far beyond it is heard.
    Blend {
        by: usize,
        branches: Vec<(Of, [f32; 2], f32)>,
    },
    Vary {
        of: Of,
        volume: f32,
        pitch: f32,
    },
    Follow {
        of: Of,
        by: usize,
        points: Vec<Point>,
    },
    Delay {
        of: Of,
        seconds: [f32; 2],
    },
    Repeat {
        of: Of,
        times: u32,
        gap: [f32; 2],
    },
}

struct Step {
    does: Does,
    /// The node it is of.
    node: String,
    /// What it picked last, from 1 on, whoever plays it.
    last: AtomicU32,
}

/// A parameter that something goes by.
pub(crate) struct Held {
    key: String,
    value: Value,
    smooth: f32,
}

impl Held {
    pub(crate) fn all(parameters: &[Parameter]) -> Vec<Self> {
        let held = parameters.iter().map(|parameter| Self {
            key: key(&parameter.name),
            value: parameter.value.clone(),
            smooth: parameter.smooth,
        });
        held.collect()
    }

    /// Bring `values` to what the game wants of them.
    fn follow(all: &[Self], values: &mut Vec<Value>, playing: &Playing<'_>) {
        let is_new = values.len() != all.len();
        if is_new {
            *values = all.iter().map(|held| held.value.clone()).collect();
        }
        for (now, held) in values.iter_mut().zip(all) {
            let wanted = (playing.parameter)(&held.key);
            match (now, wanted.as_ref().unwrap_or(&held.value)) {
                // One bad number from the game would stay in the smoothed
                // value for good: it is not taken.
                (Value::Number(now), Value::Number(wanted)) if wanted.is_finite() => {
                    let share = if is_new || held.smooth <= 0.0 {
                        1.0
                    } else {
                        1.0 - (-playing.seconds / held.smooth).exp()
                    };
                    *now += (wanted - *now) * share;
                    if !now.is_finite() {
                        *now = *wanted;
                    }
                }
                (Value::Text(now), Value::Text(wanted)) if now != wanted => {
                    now.clone_from(wanted);
                }
                // The game's is of another kind: it is not this one.
                _ => {}
            }
        }
    }
}

/// See the module.
pub struct Graph {
    parameters: Vec<Held>,
    steps: Vec<Step>,
    root: Of,
    /// Plays the root over and over: for a source that loops.
    round: usize,
    tune: Tune,
    files: Vec<Asset>,
    /// How many nodes are being made, each for the one before it.
    deep: usize,
}

/// The longest chain of nodes that is made. What lies further is silent.
const MOST_DEEP: usize = 256;

/// The most steps one cue starts in one go. Nodes that share their inputs can
/// ask for more than any memory holds.
const MOST_STEPS_AT_ONCE: usize = 1024;

impl Graph {
    /// What is wrong with it ([`check`]) is silent.
    pub fn new(graph: &SoundGraph) -> Self {
        let mut made = Self {
            parameters: Held::all(&graph.parameters),
            steps: Vec::new(),
            root: None,
            round: 0,
            tune: Tune::of(graph.output.volume, 0.0),
            files: graph.files().into_iter().map(Asset::from).collect(),
            deep: 0,
        };
        made.root = made.add(graph, &graph.output.from, &mut HashMap::new());
        made.round = made.steps.len();
        let round = Does::Repeat {
            of: made.root,
            times: 0,
            gap: [0.0; 2],
        };
        made.push(String::new(), round);
        made
    }

    /// The files it may play.
    pub fn files(&self) -> &[Asset] {
        &self.files
    }

    fn push(&mut self, node: String, does: Does) -> usize {
        self.steps.push(Step {
            does,
            node,
            last: AtomicU32::new(0),
        });
        self.steps.len() - 1
    }

    /// The step of the node that `input` is connected to. `made` has those
    /// that were made, and no step for those that are being made: a circle
    /// ends there.
    fn add<'g>(
        &mut self,
        graph: &'g SoundGraph,
        input: &'g Input,
        made: &mut HashMap<&'g str, Of>,
    ) -> Of {
        let id = input.as_deref()?;
        if let Some(step) = made.get(id) {
            return *step;
        }
        let node = graph.nodes.get(id)?;
        if self.deep >= MOST_DEEP {
            return None;
        }
        made.insert(id, None);
        self.deep += 1;
        let does = self.does(graph, &node.kind, made);
        self.deep -= 1;
        let does = does?;
        let step = Some(self.push(id.to_owned(), does));
        made.insert(id, step);
        step
    }

    fn does<'g>(
        &mut self,
        graph: &'g SoundGraph,
        kind: &'g Kind,
        made: &mut HashMap<&'g str, Of>,
    ) -> Option<Does> {
        let seconds = |span: &[f32; 2]| {
            let [least, most] = span.map(|s| {
                if s.is_finite() {
                    s.clamp(0.0, 3600.0)
                } else {
                    0.0
                }
            });
            [least, most.max(least)]
        };
        let by = |name: &str, is_text: bool| {
            let at = graph.parameter(name)?;
            let holds_text = matches!(graph.parameters[at].value, Value::Text(_));
            (holds_text == is_text).then_some(at)
        };
        Some(match kind {
            Kind::File {
                file,
                volume,
                pitch,
                looping,
            } => {
                if file.trim().is_empty() || crate::graph::is_made(file) {
                    return None;
                }
                Does::Play {
                    asset: Asset::from(file.as_str()),
                    tune: Tune::of(*volume, *pitch),
                    looping: *looping,
                }
            }
            Kind::Recording {
                recording,
                volume,
                pitch,
            } => Does::Recording {
                bank: Bank::named(recording)?,
                tune: Tune::of(*volume, *pitch),
            },
            Kind::Random { branches, repeats } => Does::Random {
                branches: branches
                    .iter()
                    .map(|b| {
                        let weight = if b.weight.is_finite() { b.weight } else { 0.0 };
                        (self.add(graph, &b.from, made), weight.max(0.0))
                    })
                    .collect(),
                repeats: *repeats,
            },
            Kind::Turns { branches } => {
                let branches = branches.iter();
                Does::Turns(branches.map(|b| self.add(graph, &b.from, made)).collect())
            }
            Kind::Row { branches } => {
                let branches = branches.iter();
                Does::Row(branches.map(|b| self.add(graph, &b.from, made)).collect())
            }
            Kind::Layers { branches } => {
                let branches = branches.iter();
                let layer = |b: &'g crate::graph::Layer| {
                    (self.add(graph, &b.from, made), Tune::of(b.volume, 0.0))
                };
                Does::Layers(branches.map(layer).collect())
            }
            Kind::Switch {
                by: name,
                branches,
                otherwise,
            } => Does::Switch {
                by: by(name, true)?,
                branches: branches
                    .iter()
                    .map(|b| (key(&b.is), self.add(graph, &b.from, made)))
                    .collect(),
                otherwise: self.add(graph, otherwise, made),
            },
            Kind::Blend { by: name, branches } => Does::Blend {
                by: by(name, false)?,
                branches: branches
                    .iter()
                    .map(|b| (self.add(graph, &b.from, made), b.within, b.fade))
                    .collect(),
            },
            Kind::Vary {
                from,
                volume,
                pitch,
            } => Does::Vary {
                of: self.add(graph, from, made),
                volume: volume.abs(),
                pitch: pitch.abs(),
            },
            Kind::Follow {
                from,
                by: name,
                points,
            } => {
                let mut points = points.clone();
                points.sort_by(|a, b| a.at.total_cmp(&b.at));
                Does::Follow {
                    of: self.add(graph, from, made),
                    by: by(name, false)?,
                    points,
                }
            }
            Kind::Delay {
                from,
                seconds: span,
            } => Does::Delay {
                of: self.add(graph, from, made),
                seconds: seconds(span),
            },
            Kind::Repeat { from, times, gap } => Does::Repeat {
                of: self.add(graph, from, made),
                times: *times,
                gap: seconds(gap),
            },
        })
    }
}

/// How loud a branch of a blend is where its number is `at`: the powers of
/// two that fade over the same stretch add up to one.
pub(crate) fn within([low, high]: [f32; 2], fade: f32, at: f32) -> f32 {
    let beyond = (low - at).max(at - high).max(0.0);
    if beyond <= 0.0 {
        return 1.0;
    }
    if beyond >= fade {
        return 0.0;
    }
    (beyond / fade * std::f32::consts::FRAC_PI_2).cos()
}

fn along(points: &[Point], at: f32) -> Tune {
    let after = points.partition_point(|point| point.at <= at);
    let (Some(from), Some(to)) = (
        points.get(after.saturating_sub(1)),
        points.get(after.min(points.len().saturating_sub(1))),
    ) else {
        return Tune::PLAIN;
    };
    let stretch = to.at - from.at;
    let share = if stretch > 0.0 {
        ((at - from.at) / stretch).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mix = |from: f32, to: f32| from + (to - from) * share;
    Tune::of(mix(from.volume, to.volume), mix(from.pitch, to.pitch))
}

// ── One that plays ──────────────────────────────────────────────────────────

/// A recording of a [`Cue`] that plays, or is about to.
pub struct Part {
    pub control: Arc<VoiceControl>,
    pub asset: Asset,
    /// How loud it is within the cue.
    pub gain: f32,
    own: Tune,
    looping: bool,
    /// As it was started, or told since.
    pitch: f32,
    channel: u32,
    /// Of its graph, that it plays for.
    step: Option<usize>,
}

/// Something that goes on in a cue.
enum Act {
    Part(Part),
    Layers(Vec<Act>),
    /// One whose volume and pitch are settled, or go by a parameter.
    Tuned(Tuning, Box<Act>),
    Series(Series),
}

enum Tuning {
    Fixed(Tune),
    /// The step, and its branch.
    Blend(usize, usize),
    Follow(usize),
}

/// What plays one thing after the other.
struct Series {
    step: usize,
    /// How many of its things have begun.
    begun: usize,
    /// The one that plays, and the one that is to follow it.
    acts: VecDeque<Act>,
    /// Seconds until the next, while none plays.
    pause: f32,
}

/// When something is to start: at once, or after `after` is so many seconds
/// into its recording; and `wait` seconds later than that.
#[derive(Clone, Default)]
struct Due {
    after: Option<After>,
    wait: f32,
}

/// How something ends.
enum End {
    Over,
    /// With this voice, so many seconds into its recording, and so many from
    /// now.
    With(Arc<VoiceControl>, f64, f64),
    /// Never, or it cannot be told yet.
    Unknown,
}

/// Whoever plays a [`Cue`], and how: what all its parts have in common.
pub struct Playing<'a> {
    pub engine: &'a AudioEngine,
    pub dice: &'a mut u64,
    /// What starts, to be played together once every cue had its tick.
    pub starting: &'a mut Vec<PlayCommand>,
    /// Since the last tick.
    pub seconds: f32,
    /// What the game set, by names in lower case.
    pub parameter: &'a dyn Fn(&str) -> Option<Value>,
    pub pitch: f32,
    /// What the movement of its source and the listener multiplies the pitch
    /// by ([`crate::spatial::doppler`]).
    pub doppler: f32,
    pub priority: f32,
    pub bus: u32,
    pub channel: u32,
    /// All channels of a recording mixed to one.
    pub mono: bool,
    /// The clock of the music that plays, and when the next beat or bar of it
    /// is there.
    pub beat: &'a dyn Fn(Time) -> Option<(Arc<VoiceControl>, f64)>,
}

/// What makes a sound of recordings.
#[derive(Clone)]
enum Made {
    /// It is one.
    Not,
    Graph(Arc<Graph>),
    Music(Arc<Score>),
}

impl Made {
    /// The files it is made of.
    fn files<'a>(&'a self, own: &'a Asset) -> &'a [Asset] {
        match self {
            Self::Not => std::slice::from_ref(own),
            Self::Graph(graph) => graph.files(),
            Self::Music(score) => score.files(),
        }
    }

    fn held(&self) -> &[Held] {
        match self {
            Self::Not => &[],
            Self::Graph(graph) => &graph.parameters,
            Self::Music(score) => &score.held,
        }
    }
}

/// See the module.
pub struct Cue {
    asset: Asset,
    looping: bool,
    fade_in: f32,
    /// When it begins, in the music that plays.
    on: Time,
    /// `None` until that is known.
    made: Option<Made>,
    /// What its parameters are now.
    values: Vec<Value>,
    /// `None` until it began, which a graph does once it was read.
    act: Option<Act>,
    /// What plays instead of a piece of music.
    performance: Option<Performance>,
    /// Made, and waiting for all their files to be read: they start together.
    held: Vec<PlayCommand>,
    /// It fades out: nothing more starts.
    stops: bool,
    over: bool,
}

/// What a step needs to begin.
struct Stage<'a, 'p> {
    graph: &'a Graph,
    values: &'a [Value],
    playing: &'a mut Playing<'p>,
    commands: &'a mut Vec<PlayCommand>,
    fade_in: f32,
    stops: bool,
    /// How many more steps may start ([`MOST_STEPS_AT_ONCE`]).
    left: usize,
}

impl Cue {
    pub fn new(asset: Asset, looping: bool, fade_in: f32, on: Time) -> Self {
        Self {
            made: (!is_made(&asset)).then_some(Made::Not),
            asset,
            looping,
            fade_in,
            on,
            values: Vec::new(),
            act: None,
            performance: None,
            held: Vec::new(),
            stops: false,
            over: false,
        }
    }

    /// One of `graph`, whatever file it is of.
    pub fn of(graph: Arc<Graph>) -> Self {
        Self::made(Made::Graph(graph))
    }

    /// One of `score`, whatever file it is of.
    pub fn of_music(score: Arc<Score>) -> Self {
        Self::made(Made::Music(score))
    }

    /// Sound that is made as it is heard and comes from no file, for the voice
    /// that `control` is of.
    pub fn live(asset: Asset, control: Arc<VoiceControl>) -> Self {
        let part = Part {
            control,
            asset: asset.clone(),
            gain: 1.0,
            own: Tune::PLAIN,
            looping: false,
            pitch: 1.0,
            channel: 0,
            step: None,
        };
        Self {
            made: Some(Made::Not),
            act: Some(Act::Part(part)),
            ..Self::new(asset, false, 0.0, Time::Now)
        }
    }

    fn made(made: Made) -> Self {
        Self {
            made: Some(made),
            ..Self::new(Asset::from(""), false, 0.0, Time::Now)
        }
    }

    /// It is made of recordings, and not one itself.
    pub fn is_made(&self) -> bool {
        !matches!(self.made, Some(Made::Not))
    }

    /// The music that it plays.
    pub fn performance(&self) -> Option<&Performance> {
        self.performance.as_ref()
    }

    /// Go on as `score`, a changed version of the music it plays. False when
    /// what is heard now is not in that: it goes on as it was.
    pub fn change_music(&mut self, score: Arc<Score>) -> bool {
        let is_changed = match (&mut self.performance, &self.made) {
            (Some(performance), Some(Made::Music(old))) => performance.change(old, &score),
            (None, _) => true,
            _ => false,
        };
        if is_changed {
            self.made = Some(Made::Music(score));
        }
        is_changed
    }

    /// Its beats since they were last taken.
    pub fn take_beats(&mut self) -> Vec<Beat> {
        self.performance
            .as_mut()
            .map_or_else(Vec::new, Performance::take_beats)
    }

    /// The clock of its music, and when the next beat or bar of that is there.
    pub fn beat(&self, on: Time) -> Option<(Arc<VoiceControl>, f64)> {
        match (&self.performance, &self.made) {
            (Some(performance), Some(Made::Music(score))) if !self.stops => {
                performance.next(score, on)
            }
            _ => None,
        }
    }

    /// Nothing of it is heard yet: files are being read.
    pub fn is_loading(&self, engine: &AudioEngine) -> bool {
        match (&self.act, &self.performance) {
            (_, Some(performance)) => performance.whereabouts().is_none(),
            (None, None) => !self.over,
            (Some(_), None) if self.is_made() => !self.held.is_empty(),
            (Some(_), None) => engine.is_loading(&self.asset),
        }
    }

    pub fn parts(&self) -> Vec<&Part> {
        let mut parts = Vec::new();
        if let Some(act) = &self.act {
            act.parts(&mut parts);
        }
        parts.extend(self.performance.iter().flat_map(Performance::parts));
        parts
    }

    /// The nodes of its graph whose recordings are heard now.
    pub fn nodes(&self) -> Vec<&str> {
        let Some(Made::Graph(graph)) = &self.made else {
            return Vec::new();
        };
        let is_heard = |part: &&Part| part.control.has_begun() && !part.control.is_finished();
        let steps = self.parts().into_iter().filter(is_heard);
        let steps = steps.filter_map(|part| part.step);
        steps.map(|step| graph.steps[step].node.as_str()).collect()
    }

    /// End it, fading out over `seconds`.
    pub fn stop(&mut self, seconds: f32) {
        self.stops = true;
        for command in self.held.drain(..) {
            command.control.finish();
        }
        for part in self.parts() {
            part.control.stop(seconds);
        }
    }

    /// It was told to end.
    pub fn is_stopping(&self) -> bool {
        self.stops
    }

    pub fn is_over(&self) -> bool {
        self.over
    }

    /// Go on for a tick: false once it is over.
    pub fn tick(&mut self, playing: &mut Playing<'_>) -> bool {
        self.over |= self.stops && self.act.is_none() && self.performance.is_none();
        if self.over {
            return false;
        }
        let made = match self.made.take() {
            Some(made) => made,
            None => match playing.engine.made(&self.asset) {
                Loading::Yet => return true,
                Loading::Failed => {
                    self.over = true;
                    return false;
                }
                Loading::Done(Read::Graph(graph)) => Made::Graph(graph),
                Loading::Done(Read::Music(score)) => Made::Music(score),
            },
        };
        let goes_on = self.go_on(&made, playing);
        self.made = Some(made);
        self.over = !goes_on;
        goes_on
    }

    #[expect(
        clippy::unnecessary_fold,
        reason = "every item must be visited, `all` stops early"
    )]
    fn go_on(&mut self, made: &Made, playing: &mut Playing<'_>) -> bool {
        Held::follow(made.held(), &mut self.values, playing);
        let is_ready = |engine: &AudioEngine, files: &[Asset]| {
            let files = files.iter();
            files.fold(true, |ready, file| engine.is_ready(file) && ready)
        };
        let is_new = self.act.is_none();
        let mut due = Due::default();
        if is_new && self.on != Time::Now && !matches!(made, Made::Music(_)) {
            // What is not read by its beat would come after it.
            if !is_ready(playing.engine, made.files(&self.asset)) {
                return true;
            }
            due.after = (playing.beat)(self.on).map(|(leader, at)| After {
                leader,
                at,
                stays: false,
            });
        }
        let mut commands = std::mem::take(&mut self.held);
        let goes_on = match made {
            Made::Music(score) => {
                let fade_in = self.fade_in;
                let performance = self
                    .performance
                    .get_or_insert_with(|| Performance::new(score, playing, fade_in));
                return performance.tick(score, &self.values, playing, self.stops);
            }
            Made::Graph(graph) => {
                // Its files are chosen for what they are.
                playing.channel = 0;
                let mut stage = Stage {
                    graph,
                    values: &self.values,
                    playing,
                    commands: &mut commands,
                    fade_in: if is_new { self.fade_in } else { 0.0 },
                    stops: self.stops,
                    left: MOST_STEPS_AT_ONCE,
                };
                let tune = graph.tune;
                if is_new {
                    let root = if self.looping {
                        Some(graph.round)
                    } else {
                        graph.root
                    };
                    self.act = stage.begin(root, due, tune);
                }
                self.act.as_mut().is_some_and(|act| stage.go_on(act, tune))
            }
            Made::Not => {
                if is_new {
                    let part = Part::new(
                        playing,
                        self.asset.clone(),
                        self.looping,
                        Tune::PLAIN,
                        Tune::PLAIN,
                    );
                    commands.push(PlayCommand {
                        after: due.after,
                        ..part.command(playing, 0.0, self.fade_in)
                    });
                    self.act = Some(Act::Part(part));
                }
                match &mut self.act {
                    Some(Act::Part(part)) => part.go_on(playing, &mut commands, Tune::PLAIN),
                    _ => false,
                }
            }
        };
        let starts = matches!(made, Made::Not)
            || commands
                .iter()
                .fold(true, |ready, c| playing.engine.is_ready(&c.asset) && ready);
        if starts {
            playing.starting.append(&mut commands);
        }
        self.held = commands;
        goes_on
    }
}

fn is_made(asset: &Asset) -> bool {
    matches!(asset, Asset::File(file) if crate::graph::is_made(file))
}

/// What a file has in it that makes sounds of recordings.
pub enum Read {
    Graph(Arc<Graph>),
    Music(Arc<Score>),
}

/// What is known of a file.
pub enum Loading<T> {
    Yet,
    Failed,
    Done(T),
}

impl Act {
    fn parts<'a>(&'a self, into: &mut Vec<&'a Part>) {
        match self {
            Self::Part(part) => into.push(part),
            Self::Layers(acts) => acts.iter().for_each(|act| act.parts(into)),
            Self::Tuned(_, act) => act.parts(into),
            Self::Series(series) => series.acts.iter().for_each(|act| act.parts(into)),
        }
    }

    /// Whether any of it was heard, or would have been.
    fn has_begun(&self) -> bool {
        let mut parts = Vec::new();
        self.parts(&mut parts);
        parts.iter().any(|part| part.control.has_begun())
    }

    fn end(&self, stage: &Stage<'_, '_>) -> End {
        match self {
            Self::Part(part) => part.end(stage.playing.engine),
            Self::Layers(acts) => {
                let mut last = End::Over;
                for act in acts {
                    last = match (act.end(stage), last) {
                        (End::Unknown, _) => return End::Unknown,
                        (End::Over, last) => last,
                        (End::With(_, _, left), End::With(control, at, most)) if left <= most => {
                            End::With(control, at, most)
                        }
                        (end, _) => end,
                    };
                }
                last
            }
            Self::Tuned(_, act) => act.end(stage),
            Self::Series(series) => match (series.acts.len(), stage.has_next(series)) {
                (0, false) => End::Over,
                (1, false) => series.acts[0].end(stage),
                _ => End::Unknown,
            },
        }
    }
}

/// Of a new voice. It is placed before it plays.
fn control(playing: &Playing<'_>, pitch: f32, channel: u32) -> Arc<VoiceControl> {
    let control = VoiceControl::new(Placed::default(), pitch, playing.priority);
    control.set_bus(playing.bus);
    control.set_channel(channel);
    control
}

impl Part {
    /// A recording in a piece of music, which goes along with that's clock.
    pub(crate) fn of_music(playing: &Playing<'_>, asset: Asset, tune: Tune) -> Self {
        Self {
            control: control(playing, playing.pitch, 0),
            channel: 0,
            ..Self::new(playing, asset, false, Tune::PLAIN, tune)
        }
    }

    fn new(playing: &Playing<'_>, asset: Asset, looping: bool, own: Tune, tune: Tune) -> Self {
        let tune = tune.with(own);
        let pitch = tune.pitch * playing.pitch;
        Self {
            control: control(playing, pitch, playing.channel),
            asset,
            gain: tune.gain,
            own,
            looping,
            pitch,
            channel: playing.channel,
            step: None,
        }
    }

    fn command(&self, playing: &Playing<'_>, from: f64, fade_in: f32) -> PlayCommand {
        PlayCommand {
            asset: self.asset.clone(),
            control: Arc::clone(&self.control),
            start: Start {
                looping: self.looping,
                mono: playing.mono,
                fade_in,
                from,
                ..Start::default()
            },
            after: None,
        }
    }

    fn end(&self, engine: &AudioEngine) -> End {
        if self.control.is_finished() {
            return End::Over;
        }
        let long = engine.seconds(&self.asset);
        match long.filter(|_| !self.looping && self.control.has_begun()) {
            Some(long) => {
                let left = (long - self.control.seconds()) / f64::from(self.control.pitch());
                End::With(Arc::clone(&self.control), long, left)
            }
            None => End::Unknown,
        }
    }

    /// Be as loud and as high as `tune` says. A voice may not be able to take
    /// another channel or pitch: one with a reading of its own plays all of
    /// the sound, and those that share one have one pitch. It then goes on
    /// from where it is with another reading.
    fn go_on(
        &mut self,
        playing: &mut Playing<'_>,
        commands: &mut Vec<PlayCommand>,
        tune: Tune,
    ) -> bool {
        let tune = tune.with(self.own);
        self.gain = tune.gain;
        self.control.set_priority(playing.priority);
        self.control.set_bus(playing.bus);
        // Voices that share a reading of a file have one pitch.
        let moving = if self.control.company() > 1 {
            1.0
        } else {
            playing.doppler
        };
        let (pitch, channel) = (tune.pitch * playing.pitch * moving, playing.channel);
        if (pitch, channel) != (self.pitch, self.channel) {
            (self.pitch, self.channel) = (pitch, channel);
            self.control.set_channel(channel);
            // One that is still being read takes the channel when it starts:
            // this is asked for after the channel is set.
            let is_new = commands
                .iter()
                .any(|command| Arc::ptr_eq(&command.control, &self.control));
            let must_restart = !is_new
                && !playing.engine.is_loading(&self.asset)
                && match self.control.company() {
                    0 => channel != 0,
                    1 => false,
                    _ => self.control.pitch() != pitch,
                };
            if !must_restart {
                self.control.set_pitch(pitch);
            } else if !self.control.is_stopping() && !self.control.is_finished() {
                let from = self.control.seconds();
                self.control.stop(0.0);
                self.control = control(playing, pitch, channel);
                commands.push(self.command(playing, from, 0.0));
            }
        }
        !self.control.is_finished()
    }
}

impl Stage<'_, '_> {
    fn number(&self, by: usize) -> f32 {
        match self.values.get(by) {
            Some(Value::Number(number)) => *number,
            _ => 0.0,
        }
    }

    fn text(&self, by: usize) -> String {
        match self.values.get(by) {
            Some(Value::Text(text)) => key(text),
            _ => String::new(),
        }
    }

    fn part(
        &mut self,
        step: usize,
        asset: Asset,
        looping: bool,
        due: Due,
        own: Tune,
        tune: Tune,
    ) -> Act {
        let mut part = Part::new(self.playing, asset, looping, own, tune);
        part.step = Some(step);
        // The way to the start is counted in seconds of the recording too.
        let from = f64::from(-due.wait * part.control.pitch());
        let mut command = part.command(self.playing, from, self.fade_in);
        command.after = due.after;
        self.commands.push(command);
        Act::Part(part)
    }

    /// Start `step`, as loud and as high as `tune` says. `None` if there is
    /// nothing to hear of it.
    fn begin(&mut self, step: Of, due: Due, tune: Tune) -> Option<Act> {
        let at = step?;
        self.left = self.left.checked_sub(1)?;
        let graph = self.graph;
        let step = &graph.steps[at];
        match &step.does {
            Does::Play {
                asset,
                tune: own,
                looping,
            } => Some(self.part(at, asset.clone(), *looping, due, *own, tune)),
            Does::Recording { bank, tune: own } => {
                let last = step.last.load(Ordering::Relaxed) as usize;
                let last: Option<Recording> = last.checked_sub(1).and_then(|n| bank.takes().nth(n));
                let take = bank.take(last, roll(self.playing.dice));
                let place = bank.takes().position(|other| other == take);
                step.last
                    .store(place.unwrap_or(0) as u32 + 1, Ordering::Relaxed);
                Some(self.part(at, Asset::Own(take), false, due, *own, tune))
            }
            Does::Random { branches, repeats } => {
                let last = (step.last.load(Ordering::Relaxed) as usize).checked_sub(1);
                let can = |at: usize| *repeats || branches.len() < 2 || Some(at) != last;
                let weights = branches.iter().enumerate();
                let weights = weights.map(|(at, b)| if can(at) { b.1 } else { 0.0 });
                let whole: f32 = weights.clone().sum();
                let mut left = between(self.playing.dice, [0.0, whole]);
                let mut chosen = None;
                for (at, weight) in weights.enumerate().filter(|(_, weight)| *weight > 0.0) {
                    chosen = Some(at);
                    left -= weight;
                    if left < 0.0 {
                        break;
                    }
                }
                let chosen = chosen?;
                step.last.store(chosen as u32 + 1, Ordering::Relaxed);
                self.begin(branches[chosen].0, due, tune)
            }
            Does::Turns(branches) => {
                let turn = step.last.fetch_add(1, Ordering::Relaxed) as usize;
                let of = *branches.get(turn % branches.len().max(1))?;
                self.begin(of, due, tune)
            }
            Does::Layers(branches) => {
                let acts = branches.iter().filter_map(|(of, own)| {
                    let act = self.begin(*of, due.clone(), tune.with(*own))?;
                    Some(Act::Tuned(Tuning::Fixed(*own), Box::new(act)))
                });
                let acts: Vec<Act> = acts.collect();
                (!acts.is_empty()).then_some(Act::Layers(acts))
            }
            Does::Switch {
                by,
                branches,
                otherwise,
            } => {
                let text = self.text(*by);
                let case = branches.iter().find(|(is, _)| *is == text);
                self.begin(case.map_or(*otherwise, |(_, of)| *of), due, tune)
            }
            Does::Blend { by, branches } => {
                let number = self.number(*by);
                let mut acts = Vec::new();
                for (branch, (of, range, fade)) in branches.iter().enumerate() {
                    let own = Tune {
                        gain: within(*range, *fade, number),
                        pitch: 1.0,
                    };
                    if let Some(act) = self.begin(*of, due.clone(), tune.with(own)) {
                        acts.push(Act::Tuned(Tuning::Blend(at, branch), Box::new(act)));
                    }
                }
                (!acts.is_empty()).then_some(Act::Layers(acts))
            }
            Does::Vary { of, volume, pitch } => {
                let own = Tune::of(
                    between(self.playing.dice, [-volume, 0.0]),
                    between(self.playing.dice, [-pitch, *pitch]),
                );
                let act = self.begin(*of, due, tune.with(own))?;
                Some(Act::Tuned(Tuning::Fixed(own), Box::new(act)))
            }
            Does::Follow { of, by, points } => {
                let own = along(points, self.number(*by));
                let act = self.begin(*of, due, tune.with(own))?;
                Some(Act::Tuned(Tuning::Follow(at), Box::new(act)))
            }
            Does::Delay { of, seconds } => {
                let wait = due.wait + between(self.playing.dice, *seconds);
                self.begin(*of, Due { wait, ..due }, tune)
            }
            Does::Row(_) | Does::Repeat { .. } => {
                let mut series = Series {
                    step: at,
                    begun: 0,
                    acts: VecDeque::new(),
                    pause: 0.0,
                };
                self.next(&mut series, due, tune);
                (!series.acts.is_empty() || self.has_next(&series)).then_some(Act::Series(series))
            }
        }
    }

    fn has_next(&self, series: &Series) -> bool {
        match &self.graph.steps[series.step].does {
            Does::Row(branches) => {
                let rest = branches.get(series.begun..).unwrap_or_default();
                rest.iter().any(Option::is_some)
            }
            Does::Repeat { of, times, .. } => {
                of.is_some() && (*times == 0 || series.begun < *times as usize)
            }
            _ => false,
        }
    }

    /// Start the next of `series`, if there is one.
    fn next(&mut self, series: &mut Series, due: Due, tune: Tune) {
        let graph = self.graph;
        match &graph.steps[series.step].does {
            Does::Row(branches) => {
                while let Some(of) = branches.get(series.begun) {
                    series.begun += 1;
                    if let Some(act) = self.begin(*of, due.clone(), tune) {
                        series.acts.push_back(act);
                        return;
                    }
                }
            }
            Does::Repeat { of, .. } if self.has_next(series) => {
                // After one that plays: else the gap has passed.
                let wait = due.wait + due.after.as_ref().map_or(0.0, |_| self.gap(series));
                series.begun += 1;
                match self.begin(*of, Due { wait, ..due }, tune) {
                    Some(act) => series.acts.push_back(act),
                    // It chose silence.
                    None => series.pause = self.gap(series),
                }
            }
            _ => {}
        }
    }

    fn is_repeat(&self, series: &Series) -> bool {
        matches!(self.graph.steps[series.step].does, Does::Repeat { .. })
    }

    /// Seconds before the next of a repeat: the first has none.
    fn gap(&mut self, series: &Series) -> f32 {
        match &self.graph.steps[series.step].does {
            Does::Repeat { gap, .. } if series.begun > 0 => between(self.playing.dice, *gap),
            _ => 0.0,
        }
    }

    /// False once `act` is over.
    #[expect(
        clippy::unnecessary_fold,
        reason = "every item must be visited, `any` stops early"
    )]
    fn go_on(&mut self, act: &mut Act, tune: Tune) -> bool {
        match act {
            Act::Part(part) => part.go_on(self.playing, self.commands, tune),
            Act::Layers(acts) => acts
                .iter_mut()
                .fold(false, |any, act| self.go_on(act, tune) || any),
            Act::Tuned(tuning, act) => {
                let own = match tuning {
                    Tuning::Fixed(own) => *own,
                    Tuning::Blend(step, branch) => match &self.graph.steps[*step].does {
                        Does::Blend { by, branches } => {
                            let (_, range, fade) = branches[*branch];
                            Tune {
                                gain: within(range, fade, self.number(*by)),
                                pitch: 1.0,
                            }
                        }
                        _ => Tune::PLAIN,
                    },
                    Tuning::Follow(step) => match &self.graph.steps[*step].does {
                        Does::Follow { by, points, .. } => along(points, self.number(*by)),
                        _ => Tune::PLAIN,
                    },
                };
                self.go_on(act, tune.with(own))
            }
            Act::Series(series) => self.go_on_series(series, tune),
        }
    }

    fn go_on_series(&mut self, series: &mut Series, tune: Tune) -> bool {
        for act in &mut series.acts {
            self.go_on(act, tune);
        }
        while let Some(first) = series.acts.front()
            && matches!(first.end(self), End::Over)
        {
            let was_heard = first.has_begun();
            series.acts.pop_front();
            series.pause = self.gap(series);
            // What could not be played, as with too many sounds, is not tried
            // again at once.
            if !was_heard && self.is_repeat(series) {
                series.pause = series.pause.max(AGAIN);
            }
        }
        if self.stops || !self.has_next(series) {
            return !series.acts.is_empty();
        }
        match series.acts.len() {
            0 => {
                series.pause -= self.playing.seconds;
                if series.pause <= 0.0 {
                    self.next(series, Due::default(), tune);
                }
            }
            1 => {
                if let End::With(control, at, left) = series.acts[0].end(self)
                    && left < AHEAD
                {
                    let after = Some(After {
                        leader: control,
                        at,
                        stays: false,
                    });
                    self.next(series, Due { after, wait: 0.0 }, tune);
                }
            }
            _ => {}
        }
        true
    }
}

/// What to say of a graph's faults where nobody edits it.
pub fn warn(file: &str, graph: &SoundGraph) {
    for problem in check(graph) {
        let node = problem.node.as_deref().unwrap_or("its output");
        tracing::warn!("audio: '{file}', {node}: {:?}", problem.what);
    }
}

/// The game's parameters, those of the sound first.
pub fn parameter(name: &str, own: &Parameters, all: &Parameters) -> Option<Value> {
    own.get(name).or_else(|| all.get(name)).cloned()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;

    use quasar_audio::{BLOCK, RATE};
    use serde_json::{Value as Json, json};

    use super::*;
    use crate::engine::Listening;
    use crate::engine::tests::{file, until};

    /// Frames of a tick.
    pub(crate) const TICK: usize = 3 * BLOCK;

    /// Someone who plays cues and hears them.
    pub(crate) struct Player {
        pub(crate) engine: AudioEngine,
        pub(crate) parameters: Parameters,
        /// Where the music's next beat is.
        pub(crate) beat: Option<(Arc<VoiceControl>, f64)>,
        dice: u64,
        starting: Vec<PlayCommand>,
        pub(crate) heard: Vec<f32>,
        pub(crate) dir: tempfile::TempDir,
    }

    /// Recordings of a steady level, by their names.
    fn level(name: &str) -> f32 {
        match name {
            "a" => 0.1,
            "b" => 0.2,
            "c" => 0.4,
            _ => panic!("{name}"),
        }
    }

    fn steady(dir: &Path, name: &str, seconds: f32) -> String {
        file(dir, &format!("{name}.wav"), seconds, 1, |_, _| level(name))
    }

    impl Player {
        pub(crate) fn new() -> Self {
            Self {
                engine: AudioEngine::start(Listening::Caller),
                parameters: Parameters::new(),
                beat: None,
                dice: 7,
                starting: Vec::new(),
                heard: Vec::new(),
                dir: tempfile::tempdir().unwrap(),
            }
        }

        /// A graph whose nodes `a`, `b` and `c` are recordings that take so
        /// many seconds.
        fn graph(&self, seconds: f32, mut graph: Json) -> Arc<Graph> {
            for name in ["a", "b", "c"] {
                let file = steady(self.dir.path(), name, seconds);
                graph["nodes"][name] = json!({"kind": "file", "file": file});
            }
            let graph = SoundGraph::parse(&graph.to_string()).unwrap();
            let graph = Graph::new(&graph);
            until("its files are read", || {
                graph.files().iter().all(|file| self.engine.is_ready(file))
            });
            Arc::new(graph)
        }

        pub(crate) fn tick(&mut self, cue: &mut Cue) -> bool {
            let goes_on = self.tell(cue);
            self.listen(TICK);
            goes_on
        }

        /// What a tick asks of the mixer.
        pub(crate) fn tell(&mut self, cue: &mut Cue) -> bool {
            let beat = self.beat.clone();
            let parameters = self.parameters.clone();
            let goes_on = cue.tick(&mut Playing {
                engine: &self.engine,
                dice: &mut self.dice,
                starting: &mut self.starting,
                seconds: TICK as f32 / RATE as f32,
                parameter: &|name| parameters.get(name).cloned(),
                pitch: 1.0,
                doppler: 1.0,
                priority: 1.0,
                bus: 0,
                channel: 0,
                mono: true,
                beat: &|_| beat.clone(),
            });
            for part in cue.parts() {
                part.control.place(Placed::centred(part.gain));
            }
            self.engine
                .play_together(std::mem::take(&mut self.starting));
            goes_on
        }

        /// Hear so many frames.
        pub(crate) fn listen(&mut self, frames: usize) {
            let mut heard = vec![[0.0; 2]; frames];
            self.engine.render(&mut heard);
            self.heard.extend(heard.iter().map(|[left, _]| left));
        }

        /// All of a cue of `graph`.
        fn hear(&mut self, graph: &Arc<Graph>) -> Vec<f32> {
            let mut cue = Cue::of(Arc::clone(graph));
            while self.tick(&mut cue) {
                assert!(self.heard.len() < 20 * RATE as usize);
            }
            std::mem::take(&mut self.heard)
        }
    }

    /// The recordings that are heard, one after the other, each with the
    /// frames it takes. What is silent is `None`.
    fn told(heard: &[f32]) -> Vec<(Option<&'static str>, usize)> {
        let mut told: Vec<(Option<&'static str>, usize)> = Vec::new();
        for sample in heard {
            let is = |name: &&&str| (sample / level(name) - 1.0).abs() < 0.02;
            let name = ["a", "b", "c"].iter().find(is).copied();
            match told.last_mut() {
                Some((last, frames)) if *last == name => *frames += 1,
                _ => told.push((name, 1)),
            }
        }
        // A level is not reached at once.
        told.retain(|(_, frames)| *frames > 8);
        told
    }

    fn names(heard: &[f32]) -> String {
        told(heard)
            .into_iter()
            .filter_map(|(name, _)| name)
            .collect()
    }

    fn branches(of: &[&str]) -> Json {
        of.iter().map(|from| json!({"from": from})).collect()
    }

    #[test]
    fn chance_picks_another_one_each_time_and_as_often_as_it_weighs() {
        let mut player = Player::new();
        let of = |player: &Player, repeats: bool| {
            let branches = json!([{"from": "a"}, {"from": "b", "weight": 6.0}, {"weight": 0.0}]);
            player.graph(
                0.02,
                json!({"output": {"from": "pick"}, "nodes": {"pick": {
                    "kind": "random", "repeats": repeats, "branches": branches,
                }}}),
            )
        };
        let graph = of(&player, false);
        let turns: String = (0..8).map(|_| names(&player.hear(&graph))).collect();
        assert!(turns == "abababab" || turns == "babababa", "{turns}");
        let graph = of(&player, true);
        let picked: String = (0..70).map(|_| names(&player.hear(&graph))).collect();
        let often = picked.chars().filter(|name| *name == 'a').count();
        assert_eq!(picked.len(), 70);
        assert!((3..20).contains(&often), "{picked}");
    }

    #[test]
    fn turns_go_round_whoever_plays_them() {
        let mut player = Player::new();
        let graph = json!({"output": {"from": "t"}, "nodes": {
            "t": {"kind": "turns", "branches": branches(&["c", "a", "b"])},
        }});
        let graph = player.graph(0.02, graph);
        let turns: String = (0..5).map(|_| names(&player.hear(&graph))).collect();
        assert_eq!(turns, "cabca");
    }

    #[test]
    fn a_row_has_no_gaps_and_a_repeat_the_ones_that_were_asked_for() {
        let mut player = Player::new();
        let graph = json!({"output": {"from": "again"}, "nodes": {
            "row": {"kind": "row", "branches": branches(&["a", "gone", "b", "c"])},
            "again": {"kind": "repeat", "from": "row", "times": 2, "gap": [0.1, 0.1]},
        }});
        // Not whole blocks, nor whole ticks.
        let graph = player.graph(0.0777, graph);
        let frames = |seconds: f32| (seconds * RATE as f32) as usize;
        let heard = player.hear(&graph);
        let told: Vec<_> = told(&heard)
            .into_iter()
            .skip_while(|(name, _)| name.is_none())
            .collect();
        let long = frames(0.0777);
        let want = [
            (Some("a"), long),
            (Some("b"), long),
            (Some("c"), long),
            (None, frames(0.1)),
            (Some("a"), long),
            (Some("b"), long),
            (Some("c"), long),
        ];
        assert_eq!(told.len(), 8, "{told:?}");
        for (told, want) in told.iter().zip(want) {
            assert_eq!(told.0, want.0, "{told:?}");
            assert!(told.1.abs_diff(want.1) < 80, "{told:?}, want {want:?}");
        }
    }

    #[test]
    fn a_switch_goes_by_what_the_game_says_as_it_starts() {
        let mut player = Player::new();
        let graph = json!({
            "parameters": [{"name": "Ground", "value": "wood"}],
            "output": {"from": "by"},
            "nodes": {"by": {
                "kind": "switch", "by": "ground", "otherwise": "c",
                "branches": [{"from": "a", "is": "Wood"}, {"from": "b", "is": "grass"}],
            }},
        });
        let graph = player.graph(0.05, graph);
        assert_eq!(names(&player.hear(&graph)), "a");
        for (ground, name) in [("Grass", "b"), ("moon", "c")] {
            let ground = Value::Text(ground.to_owned());
            player.parameters.insert("ground".to_owned(), ground);
            assert_eq!(names(&player.hear(&graph)), name);
        }
    }

    fn last(player: &Player) -> f32 {
        *player.heard.last().unwrap()
    }

    #[test]
    fn what_follows_a_number_does_so_while_it_plays() {
        let mut player = Player::new();
        let speed = |player: &mut Player, speed: f32| {
            let speed = Value::Number(speed);
            player.parameters.insert("speed".to_owned(), speed);
        };
        let of = |player: &Player, node: Json| {
            let parameters = json!([{"name": "speed", "value": 0.0}]);
            let nodes = json!({"by": node});
            let output = json!({"from": "by"});
            let graph = json!({"parameters": parameters, "output": output, "nodes": nodes});
            player.graph(1.0, graph)
        };
        let blend = json!({"kind": "blend", "by": "speed", "branches": [
            {"from": "a", "within": [0.0, 10.0], "fade": 10.0},
            {"from": "c", "within": [20.0, 30.0], "fade": 10.0},
        ]});
        let graph = of(&player, blend);
        let mut cue = Cue::of(graph);
        let half = 0.5f32.sqrt() * (level("a") + level("c"));
        for (at, want) in [(5.0, level("a")), (15.0, half), (25.0, level("c"))] {
            speed(&mut player, at);
            (0..3).for_each(|_| assert!(player.tick(&mut cue)));
            let heard = last(&player);
            assert!(
                (heard / want - 1.0).abs() < 0.02,
                "{at}: {heard}, not {want}"
            );
        }

        let follow = json!({"kind": "follow", "by": "speed", "from": "b", "points": [
            {"at": 10.0, "volume": 0.0, "pitch": 12.0}, {"at": 0.0, "volume": -12.04},
        ]});
        let graph = of(&player, follow);
        let mut cue = Cue::of(graph);
        for (at, gain, pitch) in [(0.0, 0.25, 1.0), (5.0, 0.5, 1.414), (99.0, 1.0, 2.0)] {
            speed(&mut player, at);
            player.tick(&mut cue);
            let part = cue.parts()[0];
            assert!((part.gain - gain).abs() < 0.01, "{at}: {}", part.gain);
            assert!((part.control.pitch() - pitch).abs() < 0.01);
        }
    }

    #[test]
    fn a_number_that_is_none_is_not_taken() {
        let mut player = Player::new();
        let graph = json!({
            "parameters": [{"name": "near", "value": 1.0, "smooth": 0.1}],
            "output": {"from": "by"},
            "nodes": {"by": {"kind": "follow", "by": "near", "from": "b", "points": [
                {"at": 0.0, "volume": -60.0}, {"at": 1.0, "volume": 0.0},
            ]}},
        });
        let mut cue = Cue::of(player.graph(2.0, graph));
        player.tick(&mut cue);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            player.parameters.insert("near".into(), Value::Number(bad));
            player.tick(&mut cue);
            assert!(cue.parts()[0].gain > 0.95, "{bad}");
        }
        player.parameters.insert("near".into(), Value::Number(0.0));
        (0..60).for_each(|_| _ = player.tick(&mut cue));
        assert!(cue.parts()[0].gain < 0.01);
    }

    #[test]
    fn a_number_can_take_its_time() {
        let mut player = Player::new();
        let graph = json!({
            "parameters": [{"name": "near", "value": 0.0, "smooth": 0.1}],
            "output": {"from": "by"},
            "nodes": {"by": {"kind": "follow", "by": "near", "from": "b", "points": [
                {"at": 0.0, "volume": -60.0}, {"at": 1.0, "volume": 0.0},
            ]}},
        });
        let mut cue = Cue::of(player.graph(2.0, graph));
        player.tick(&mut cue);
        player.parameters.insert("near".into(), Value::Number(1.0));
        player.tick(&mut cue);
        let gain = cue.parts()[0].gain;
        assert!((0.001..0.1).contains(&gain), "{gain}");
        (0..60).for_each(|_| _ = player.tick(&mut cue));
        assert!(cue.parts()[0].gain > 0.95);
    }

    #[test]
    fn layers_start_on_the_same_sample_once_all_are_read() {
        let mut player = Player::new();
        let graph = json!({"output": {"from": "all", "volume": -6.02}, "nodes": {
            "all": {"kind": "layers", "branches": [
                {"from": "a"}, {"from": "late"}, {"from": "c", "volume": -6.02},
            ]},
            "late": {"kind": "delay", "from": "b", "seconds": [0.05, 0.05]},
        }});
        let graph = player.graph(0.1, graph);
        // Read again: nothing is there when it is to start.
        player.engine = AudioEngine::start(Listening::Caller);
        let mut cue = Cue::of(graph);
        until("it is heard", || {
            player.tick(&mut cue);
            !cue.is_loading(&player.engine)
        });
        while player.tick(&mut cue) {}
        let levels = [
            0.5 * 0.1 + 0.25 * 0.4,
            0.5 * 0.1 + 0.5 * 0.2 + 0.25 * 0.4,
            0.5 * 0.2,
        ];
        for level in levels {
            let is = |s: &&f32| (**s / level - 1.0).abs() < 0.02;
            let frames = player.heard.iter().filter(is).count();
            let long = RATE as usize / 20;
            assert!(frames.abs_diff(long) < 80, "{level}: {frames}");
        }
    }

    #[test]
    fn a_looping_source_picks_anew_each_round_until_it_is_stopped() {
        let mut player = Player::new();
        let graph = json!({"output": {"from": "t"}, "nodes": {
            "t": {"kind": "turns", "branches": branches(&["a", "b", "c"])},
        }});
        let mut cue = Cue {
            looping: true,
            ..Cue::of(player.graph(0.05, graph))
        };
        for _ in 0..40 {
            assert!(player.tick(&mut cue));
        }
        let told = told(&player.heard);
        assert!(names(&player.heard).starts_with("abcabcabc"), "{told:?}");
        assert!(told[1..].iter().all(|(name, _)| name.is_some()), "{told:?}");
        cue.stop(0.0);
        until("it ends", || !player.tick(&mut cue));
        assert_eq!(last(&player), 0.0);
    }

    /// An empty file, or a full mixer: the threads have other things to do.
    #[test]
    fn a_graph_that_doubles_at_every_node_starts_a_bounded_number_of_sounds() {
        let mut player = Player::new();
        let mut nodes = serde_json::Map::new();
        for at in 0..60 {
            let next = json!({"from": format!("n{}", at + 1)});
            let node = json!({"kind": "layers", "branches": [next, next]});
            nodes.insert(format!("n{at}"), node);
        }
        let file = steady(player.dir.path(), "a", 1.0);
        nodes.insert("n60".into(), json!({"kind": "file", "file": file}));
        let graph = json!({"output": {"from": "n0"}, "nodes": nodes});
        let graph = Graph::new(&SoundGraph::parse(&graph.to_string()).unwrap());
        until("its file is read", || {
            graph
                .files()
                .iter()
                .all(|file| player.engine.is_ready(file))
        });
        let mut cue = Cue::of(Arc::new(graph));
        player.tell(&mut cue);
        assert!(player.starting.len() <= MOST_STEPS_AT_ONCE);
    }

    #[test]
    fn a_chain_of_any_length_does_not_use_up_the_stack() {
        let mut nodes = serde_json::Map::new();
        for at in 0..100_000 {
            let from = format!("n{}", at + 1);
            let node = json!({"kind": "delay", "from": from, "seconds": [0.0, 0.0]});
            nodes.insert(format!("n{at}"), node);
        }
        let graph = json!({"output": {"from": "n0"}, "nodes": nodes});
        Graph::new(&SoundGraph::parse(&graph.to_string()).unwrap());
    }

    #[test]
    fn what_cannot_be_played_is_not_tried_again_all_the_time() {
        let mut player = Player::new();
        let graph = SoundGraph::parse(
            &json!({"output": {"from": "again"}, "nodes": {
                "again": {"kind": "repeat", "from": "gone"},
                "gone": {"kind": "file", "file": "/there/is/none.wav"},
            }})
            .to_string(),
        );
        let graph = Graph::new(&graph.unwrap());
        // The ticks below take no time, so a file still being looked for would
        // be one long try.
        until("its file is looked for", || {
            graph
                .files()
                .iter()
                .all(|file| player.engine.is_ready(file))
        });
        let mut cue = Cue::of(Arc::new(graph));
        let mut tries = Vec::new();
        for _ in 0..3 * RATE as usize / TICK {
            assert!(player.tick(&mut cue));
            for part in cue.parts() {
                if !tries.iter().any(|tried| Arc::ptr_eq(tried, &part.control)) {
                    tries.push(Arc::clone(&part.control));
                }
            }
        }
        assert!((2..5).contains(&tries.len()), "{}", tries.len());
    }

    /// Every step sounds a little different.
    #[test]
    fn a_recording_varies() {
        let mut player = Player::new();
        let graph = SoundGraph::parse(
            &json!({"output": {"from": "vary"}, "nodes": {
                "vary": {"kind": "vary", "from": "step", "volume": 6.0, "pitch": 2.0},
                "step": {"kind": "recording", "recording": "step_grass"},
            }})
            .to_string(),
        );
        let graph = Arc::new(Graph::new(&graph.unwrap()));
        let mut heard: Vec<(Asset, f32, f32)> = Vec::new();
        for _ in 0..6 {
            let mut cue = Cue::of(Arc::clone(&graph));
            player.tick(&mut cue);
            let part = cue.parts()[0];
            heard.push((part.asset.clone(), part.gain, part.control.pitch()));
        }
        for pair in heard.windows(2) {
            assert!(pair[0].0 != pair[1].0 && pair[0].1 != pair[1].1 && pair[0].2 != pair[1].2);
        }
        let is_near = |(_, gain, pitch): &(Asset, f32, f32)| {
            (0.5..=1.0).contains(gain) && (0.89..=1.13).contains(pitch)
        };
        assert!(heard.iter().all(is_near), "{heard:?}");
    }
}
