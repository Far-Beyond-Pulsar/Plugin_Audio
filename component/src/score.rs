//! Music that plays.
//!
//! A [`Score`] is a [`Music`] ready to be played, shared by all that play it.
//! A [`Performance`] is one of those. It has a clock in the mixer that nobody
//! hears, and all its recordings go along with that, to the sample. Each time
//! a section is played is a [`Round`], started a little ahead of its bar. What
//! the game does until shortly before then is still taken in: a round that has
//! yet to begin is taken back for another one.

use std::sync::Arc;

use quasar_audio::{Fade, Placed, Sound, Start, Voice, VoiceControl};

use crate::asset::Asset;
use crate::cue::{Held, Part, Playing, Tune, roll, within};
use crate::engine::{After, AudioEngine, PlayCommand};
use crate::graph::{Value, key};
use crate::music::{self, Case, Change, Music, SECTION, Then, Time, check};

/// Seconds ahead that a round is started: its files have to be opened.
const AHEAD: f64 = 1.0;
/// Seconds that what is asked of the mixer takes to get there at most.
const MARGIN: f64 = 0.1;
/// Seconds after its time that a fade has surely begun.
const TAKEN: f64 = 0.02;
/// Seconds in which what rings on for too long is faded out.
const HUSH: f32 = 0.5;
/// Two times closer than this are the same, in seconds: a third of a sample.
const SAME: f64 = 1.0e-5;

// ── A piece that can be played ──────────────────────────────────────────────

/// See the module.
pub struct Score {
    pub(crate) held: Vec<Held>,
    sections: Vec<Section>,
    start: Option<usize>,
    layers: music::Blend,
    change: Shift,
    rules: Vec<(Option<usize>, Option<usize>, Shift)>,
    files: Vec<Asset>,
}

struct Section {
    name: Arc<str>,
    /// Seconds.
    beat: f64,
    beats: u32,
    bars: u32,
    pickup: f64,
    tail: f64,
    when: Option<Test>,
    times: u32,
    then: Next,
    layers: Vec<Layer>,
}

#[derive(Clone, Copy, PartialEq)]
enum Next {
    Called,
    Stop,
    Section(usize),
}

/// A [`Case`] of a parameter by its place.
struct Test {
    by: usize,
    case: Case,
}

struct Layer {
    files: Vec<Asset>,
    tune: Tune,
    when: Option<Test>,
    beyond: f32,
}

#[derive(Clone, Copy, PartialEq)]
struct Shift {
    on: Time,
    every: u32,
    fade_out: f32,
    fade_in: f32,
    through: Option<usize>,
    same_place: bool,
}

/// Seconds of a file that people write.
fn seconds(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 600.0)
    } else {
        0.0
    }
}

impl Test {
    /// `None` when there is no such parameter: it always holds then.
    fn of(music: &Music, case: Option<&Case>) -> Option<Self> {
        let case = case?;
        Some(Self {
            by: music.parameter(&case.by)?,
            case: case.clone(),
        })
    }

    fn holds(&self, values: &[Value]) -> bool {
        values.get(self.by).is_some_and(|v| self.case.holds(v))
    }
}

impl Layer {
    /// How loud it is within its section.
    fn level(&self, values: &[Value]) -> f32 {
        let Some(test) = &self.when else {
            return 1.0;
        };
        match values.get(test.by) {
            Some(Value::Number(number)) => {
                within(test.case.within.unwrap_or_default(), self.beyond, *number)
            }
            _ if test.holds(values) => 1.0,
            _ => 0.0,
        }
    }
}

impl Section {
    fn bar(&self) -> f64 {
        self.beat * f64::from(self.beats)
    }

    /// Seconds from its first bar to what follows its last. Its files are
    /// read.
    fn length(&self, engine: &AudioEngine) -> f64 {
        let first = self.layers.iter().filter_map(|layer| layer.files.first());
        let recorded = first.filter_map(|file| engine.seconds(file));
        music::length(self.beat, self.beats, self.bars, self.pickup, recorded)
    }

    /// Asks for all of its files.
    #[expect(
        clippy::unnecessary_fold,
        reason = "every item must be visited, `all` stops early"
    )]
    fn is_ready(&self, engine: &AudioEngine) -> bool {
        let files = self.layers.iter().flat_map(|layer| &layer.files);
        files.fold(true, |ready, file| engine.is_ready(file) && ready)
    }
}

impl Score {
    /// What is wrong with it ([`check`]) is left out.
    pub fn new(music: &Music) -> Self {
        let place = |name: &Option<String>| music.section(name.as_deref()?);
        let shift = |change: &Change| Shift {
            on: change.on,
            every: change.every.max(1),
            fade_out: seconds(change.fade_out),
            fade_in: seconds(change.fade_in),
            through: place(&change.through),
            same_place: change.same_place,
        };
        let layer = |layer: &music::Layer| Layer {
            files: layer
                .files
                .iter()
                .filter(|file| !file.trim().is_empty() && !crate::graph::is_made(file))
                .map(|file| Asset::from(file.as_str()))
                .collect(),
            tune: Tune::of(music.volume, 0.0).with(Tune::of(layer.volume, 0.0)),
            when: Test::of(music, layer.when.as_ref()),
            beyond: if layer.beyond.is_finite() {
                layer.beyond.max(0.0)
            } else {
                0.0
            },
        };
        let sections = music.sections.iter().enumerate().map(|(at, section)| {
            let (tempo, beats) = music.meter(at);
            Section {
                name: section.name.as_str().into(),
                beat: 60.0 / f64::from(tempo),
                beats,
                bars: section.bars,
                pickup: seconds(section.pickup).into(),
                tail: seconds(section.tail).into(),
                when: Test::of(music, section.when.as_ref()),
                times: section.times,
                then: match &section.then {
                    Then::Called => Next::Called,
                    Then::Stop => Next::Stop,
                    Then::Section(name) => music.section(name).map_or(Next::Called, Next::Section),
                },
                layers: section.layers.iter().map(layer).collect(),
            }
        });
        let is_known = |name: &Option<String>| name.is_none() || place(name).is_some();
        let rules = music.rules.iter();
        let rules = rules.filter(|rule| is_known(&rule.from) && is_known(&rule.to));
        Self {
            held: Held::all(&music.parameters),
            sections: sections.collect(),
            start: place(&music.start),
            layers: music::Blend {
                fade: seconds(music.layers.fade),
                ..music.layers
            },
            change: shift(&music.change),
            rules: rules
                .map(|rule| (place(&rule.from), place(&rule.to), shift(&rule.change)))
                .collect(),
            files: music.files().into_iter().map(Asset::from).collect(),
        }
    }

    /// The files it may play.
    pub fn files(&self) -> &[Asset] {
        &self.files
    }

    fn named(&self, name: &str) -> Option<usize> {
        let name = key(name);
        self.sections.iter().position(|s| key(&s.name) == name)
    }

    /// The section that `values` call for: `now` as long as they still do,
    /// else the first that is not `but`.
    fn called(&self, values: &[Value], now: Option<usize>, but: Option<usize>) -> Option<usize> {
        let is_called = |at: &usize| {
            let when = self.sections[*at].when.as_ref();
            Some(*at) != but && when.is_some_and(|test| test.holds(values))
        };
        now.filter(is_called)
            .or_else(|| (0..self.sections.len()).find(is_called))
    }
}

// ── One that plays ──────────────────────────────────────────────────────────

/// See the module. All times are seconds of its clock.
pub struct Performance {
    clock: Arc<VoiceControl>,
    /// The last may have yet to begin.
    rounds: Vec<Round>,
    /// What the game calls for.
    called: Option<usize>,
    /// Where it is to go since that changed, until it is there.
    wish: Option<usize>,
    /// Of each section's layers: the file it played last, from 1 on.
    picked: Vec<Vec<usize>>,
    fade_in: f32,
    beats: Vec<Beat>,
}

/// A beat of the music.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Beat {
    /// From 1 on in its bar.
    pub beat: u32,
    /// From 1 on in its section.
    pub bar: u32,
    pub section: Arc<str>,
    /// It is the first of a section after another one.
    pub is_new: bool,
}

/// Where a piece is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Whereabouts {
    pub section: usize,
    /// Seconds into it, and of all of it.
    pub at: f64,
    pub long: f64,
    /// The one that is about to follow.
    pub next: Option<usize>,
}

/// A layer that sounds, for whoever shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sounding {
    pub section: usize,
    pub layer: usize,
    /// As loud as it is to be in its section.
    pub level: f32,
}

/// Why a round begins when it does.
#[derive(Clone, Copy, PartialEq)]
struct Goal {
    section: usize,
    /// How often its section was played in a row then.
    times: u32,
    /// The change that leads there, unless one simply follows the other.
    shift: Option<Shift>,
    /// It only leads to another one.
    bridge: bool,
}

/// A section, played once.
struct Round {
    goal: Goal,
    /// When its first bar began, or would have.
    zero: f64,
    /// When it takes over from the round before.
    begins: f64,
    /// When the first of it is heard.
    enters: f64,
    /// When its last bar ends, and when the next round takes over.
    whole: f64,
    ends: f64,
    /// The next round is known.
    is_released: bool,
    layers: Vec<Heard>,
    /// Beats that were told, those before it began included.
    told: u64,
    /// The round before was another section.
    is_new: bool,
}

struct Heard {
    layer: usize,
    part: Part,
    level: f32,
    /// When a change of its level begins that it was told of.
    changes: f64,
    /// Where its recording is at 0 of the clock.
    zero: f64,
    /// When it is to fade out for good, and over how many seconds.
    leaves: Option<(f64, f32)>,
    /// It was told of that, and of nothing after it.
    is_leaving: bool,
}

impl Round {
    /// The first beat, bar or other time from `after` on, at its end at the
    /// latest.
    fn next(&self, section: &Section, on: Time, every: u32, after: f64) -> f64 {
        let long = match on {
            Time::Now => return after.min(self.ends),
            Time::End => return self.ends,
            Time::Beat => section.beat,
            Time::Bar => section.bar(),
        } * f64::from(every);
        let count = ((after - self.zero - SAME) / long).ceil().max(0.0);
        (self.zero + count * long).min(self.ends)
    }

    /// The next round takes over at `at`.
    fn release(&mut self, section: &Section, at: f64, fade_out: f32) {
        let leaves = if at < self.whole - SAME {
            self.ends = at;
            (at, fade_out)
        } else {
            (at + section.tail, HUSH)
        };
        self.is_released = true;
        for heard in &mut self.layers {
            heard.leaves = Some(leaves);
            heard.leave();
        }
    }

    /// It does not, after all.
    fn hold(&mut self, now: f64) {
        self.is_released = false;
        self.ends = self.whole;
        for heard in &mut self.layers {
            heard.leaves = None;
            heard.fade(
                heard.level,
                0.0,
                (heard.changes > now).then_some(heard.changes),
            );
        }
    }
}

impl Heard {
    /// Its recording waits for one fade at a time: this one is instead of the
    /// one it waits for.
    fn fade(&mut self, to: f32, seconds: f32, at: Option<f64>) {
        self.is_leaving = false;
        self.part.control.fade(Fade {
            to,
            seconds,
            at: at.map(|at| at + self.zero),
            ends: false,
        });
    }

    fn leave(&mut self) {
        let Some((at, seconds)) = self.leaves else {
            return;
        };
        self.is_leaving = true;
        self.part.control.fade(Fade {
            to: 0.0,
            seconds,
            at: Some(at + self.zero),
            ends: true,
        });
    }
}

impl Performance {
    pub fn new(score: &Score, playing: &Playing<'_>, fade_in: f32) -> Self {
        let clock = VoiceControl::new(Placed::default(), playing.pitch, 0.0);
        clock.set_bus(playing.bus);
        let voice = Voice::new(
            Arc::clone(&clock),
            Sound::Silence(u64::MAX),
            Start::default(),
        );
        playing.engine.mixer().play(voice);
        let sections = score.sections.iter();
        Self {
            clock,
            rounds: Vec::new(),
            called: None,
            wish: None,
            picked: sections.map(|s| vec![0; s.layers.len()]).collect(),
            fade_in,
            beats: Vec::new(),
        }
    }

    /// Go on in `new`, what became of `old`: false when the sections that are
    /// heard are not in it any more. A change of a section is heard when it is
    /// played next.
    pub fn change(&mut self, old: &Score, new: &Score) -> bool {
        let is_there = |round: &Round| {
            let at = round.goal.section;
            new.sections.get(at).is_some_and(|section| {
                let layers = section.layers.len();
                section.name == old.sections[at].name
                    && round.layers.iter().all(|heard| heard.layer < layers)
            })
        };
        if !self.rounds.iter().all(is_there) {
            return false;
        }
        (self.called, self.wish) = (None, None);
        self.picked.resize_with(new.sections.len(), Vec::new);
        for (picked, section) in self.picked.iter_mut().zip(&new.sections) {
            picked.resize(section.layers.len(), 0);
        }
        true
    }

    pub fn parts(&self) -> impl Iterator<Item = &Part> {
        let layers = self.rounds.iter().flat_map(|round| &round.layers);
        layers.map(|heard| &heard.part)
    }

    /// The beats since they were last taken.
    pub fn take_beats(&mut self) -> Vec<Beat> {
        std::mem::take(&mut self.beats)
    }

    fn round_at(&self, time: f64) -> Option<&Round> {
        let mut rounds = self.rounds.iter().rev();
        rounds.find(|round| round.begins <= time + SAME)
    }

    pub fn whereabouts(&self) -> Option<Whereabouts> {
        let now = self.clock.seconds();
        let round = self.round_at(now).or(self.rounds.first())?;
        let next = self.rounds.iter().find(|other| other.begins > now + SAME);
        Some(Whereabouts {
            section: round.goal.section,
            at: (now - round.zero).max(0.0),
            long: round.whole - round.zero,
            next: next
                .filter(|_| now >= round.begins)
                .map(|next| next.goal.section),
        })
    }

    pub fn sounding(&self) -> impl Iterator<Item = Sounding> {
        self.rounds.iter().flat_map(|round| {
            let is_heard = |heard: &&Heard| {
                let control = &heard.part.control;
                control.has_begun() && !control.is_finished()
            };
            round.layers.iter().filter(is_heard).map(|heard| Sounding {
                section: round.goal.section,
                layer: heard.layer,
                level: heard.level,
            })
        })
    }

    /// Its clock, and the time of the next beat, bar or end of a section on
    /// that, for a sound that is to play in time with it.
    pub fn next(&self, score: &Score, on: Time) -> Option<(Arc<VoiceControl>, f64)> {
        let after = self.clock.seconds() + self.margin();
        let round = self.round_at(after)?;
        let at = round.next(&score.sections[round.goal.section], on, 1, after);
        Some((Arc::clone(&self.clock), at))
    }

    fn margin(&self) -> f64 {
        MARGIN * f64::from(self.clock.pitch()).max(1.0)
    }

    /// Go on for a tick: false once it is over. When it `stops`, its parts were
    /// told to.
    pub fn tick(
        &mut self,
        score: &Score,
        values: &[Value],
        playing: &mut Playing<'_>,
        stops: bool,
    ) -> bool {
        self.clock.set_pitch(playing.pitch);
        self.clock.set_bus(playing.bus);
        for round in &mut self.rounds {
            round.layers.retain(|heard| {
                heard.part.control.set_priority(playing.priority);
                heard.part.control.set_bus(playing.bus);
                !heard.part.control.is_finished()
            });
        }
        let now = self.clock.seconds();
        self.count(score, now);
        // The last one says what follows.
        let last = self.rounds.last().map_or(0.0, |round| round.zero);
        let is_over = |round: &Round| round.ends <= now && round.layers.is_empty();
        self.rounds
            .retain(|round| round.zero == last || !is_over(round));
        let goes_on = !self.clock.is_finished()
            && if stops {
                self.parts().next().is_some()
            } else {
                self.listen(score, values, playing);
                let goes_on = self.plan(score, values, playing, now);
                self.blend(score, values, now);
                goes_on
            };
        if !goes_on {
            self.clock.stop(0.0);
        }
        goes_on
    }

    /// Tell the beats until `now`.
    fn count(&mut self, score: &Score, now: f64) {
        for round in &mut self.rounds {
            let section = &score.sections[round.goal.section];
            loop {
                let time = round.zero + round.told as f64 * section.beat;
                if time > now || time > round.ends - SAME {
                    break;
                }
                let beats = u64::from(section.beats);
                self.beats.push(Beat {
                    beat: (round.told % beats) as u32 + 1,
                    bar: (round.told / beats) as u32 + 1,
                    section: Arc::clone(&section.name),
                    is_new: std::mem::take(&mut round.is_new),
                });
                round.told += 1;
            }
        }
    }

    /// Take in what the game calls for.
    fn listen(&mut self, score: &Score, values: &[Value], playing: &Playing<'_>) {
        let named = match (playing.parameter)(SECTION) {
            Some(Value::Text(name)) => score.named(&name),
            _ => None,
        };
        let called = named.or_else(|| score.called(values, self.called, None));
        if called != self.called {
            self.called = called;
            self.wish = called.or(self.wish);
        }
    }

    /// What is to follow `round`. `None` is nothing.
    fn follows(&self, score: &Score, values: &[Value], round: &Round) -> Option<Goal> {
        let Goal {
            section: from,
            times,
            bridge,
            ..
        } = round.goal;
        let section = &score.sections[from];
        let plain = |section, times| Goal {
            section,
            times,
            shift: None,
            bridge: false,
        };
        let called = || {
            let named = self.called.filter(|to| *to != from);
            named
                .or_else(|| score.called(values, None, Some(from)))
                .unwrap_or(from)
        };
        if bridge {
            return Some(plain(self.wish.unwrap_or_else(called), 1));
        }
        let is_last = section.times > 0 && times >= section.times;
        let next = match section.then {
            _ if !is_last => Some(plain(from, times + 1)),
            Next::Called => Some(plain(called(), 1)),
            Next::Section(to) => Some(plain(to, 1)),
            Next::Stop => None,
        };
        let Some(to) = self.wish else {
            return next;
        };
        let fits = |one: Option<usize>, is: usize| one.is_none_or(|one| one == is);
        let rule = score.rules.iter();
        let rule = rule
            .clone()
            .find(|(a, b, _)| fits(*a, from) && fits(*b, to));
        // It is led there without a change.
        let is_led = section.times > 0
            && match section.then {
                Next::Called => true,
                then => then == Next::Section(to),
            };
        if rule.is_none() && is_led {
            return next;
        }
        let shift = rule.map_or(score.change, |(_, _, shift)| *shift);
        let through = shift.through.filter(|by| ![from, to].contains(by));
        Some(Goal {
            section: through.unwrap_or(to),
            times: 1,
            shift: Some(shift),
            bridge: through.is_some(),
        })
    }

    /// Start the next round when it is time to: false when there is none, and
    /// nothing sounds any more.
    fn plan(
        &mut self,
        score: &Score,
        values: &[Value],
        playing: &mut Playing<'_>,
        now: f64,
    ) -> bool {
        let margin = self.margin();
        let ahead = AHEAD * f64::from(self.clock.pitch()).max(1.0);
        // The last round counts once nothing can be changed about it any more.
        let waits = self.rounds.last().is_some_and(|r| r.enters > now + margin);
        let count = self.rounds.len() - usize::from(waits);
        let queued = waits.then(|| self.rounds[count].goal);
        let Some(from) = count.checked_sub(1) else {
            if queued.is_none() {
                let start = score.start.or(self.called).unwrap_or(0);
                let Some(section) = score.sections.get(start) else {
                    return false;
                };
                // What the game calls for is where it begins, or what follows
                // an opening that ends. One that does not is left for it.
                if score.start.is_none() || section.times > 0 {
                    self.wish = None;
                }
                if section.is_ready(playing.engine) {
                    let goal = Goal {
                        section: start,
                        times: 1,
                        shift: None,
                        bridge: false,
                    };
                    let at = now + 1.5 * margin + section.pickup;
                    self.start(score, values, playing, goal, at);
                }
            }
            return true;
        };
        if self.wish == Some(self.rounds[from].goal.section) {
            self.wish = None;
        }
        let is_ready = |goal: &Goal| score.sections[goal.section].is_ready(playing.engine);
        let mut goal = self.follows(score, values, &self.rounds[from]);
        if goal.is_some_and(|goal| goal.shift.is_some() && !is_ready(&goal)) {
            // It goes on as it is while the files are read.
            let wish = self.wish.take();
            goal = self.follows(score, values, &self.rounds[from]);
            self.wish = wish;
        }
        if queued.is_some() && queued == goal {
            return true;
        }
        if queued.is_some() {
            for heard in self.rounds.pop().iter().flat_map(|round| &round.layers) {
                heard.part.control.stop(0.0);
            }
            self.rounds[from].hold(now);
        }
        let round = &self.rounds[from];
        let whole = round.whole;
        let Some(goal) = goal else {
            // What there is rings out.
            if !round.is_released && whole < now + ahead {
                let section = &score.sections[round.goal.section];
                self.rounds[from].release(section, whole, 0.0);
            }
            return now < whole || self.parts().next().is_some();
        };
        let next = &score.sections[goal.section];
        // It is a moment until it is started: it is planned for later.
        let soon = now + 1.5 * margin + next.pickup;
        let at = match goal.shift {
            Some(shift) => {
                let section = &score.sections[round.goal.section];
                let after = soon.max(round.begins + SAME);
                round.next(section, shift.on, shift.every, after).max(soon)
            }
            None => whole.max(soon),
        };
        if at - next.pickup < now + ahead && is_ready(&goal) {
            self.start(score, values, playing, goal, at);
        }
        true
    }

    /// Start the round that takes over at `at`.
    fn start(
        &mut self,
        score: &Score,
        values: &[Value],
        playing: &mut Playing<'_>,
        goal: Goal,
        at: f64,
    ) {
        let section = &score.sections[goal.section];
        let long = section.length(playing.engine);
        let before = self.rounds.last();
        let into = match (before, goal.shift) {
            // The same bar and beat, whatever the tempo is.
            (Some(before), Some(shift)) if shift.same_place => {
                let beats = (at - before.zero) / score.sections[before.goal.section].beat;
                let into = (beats * section.beat).rem_euclid(long);
                if long - into < SAME { 0.0 } else { into }
            }
            _ => 0.0,
        };
        let is_cut = before.is_some_and(|before| at < before.whole - SAME);
        let fade_in = match (before, goal.shift) {
            (None, _) => self.fade_in,
            (Some(_), Some(shift)) if is_cut => shift.fade_in,
            _ => 0.0,
        };
        let is_new = before.is_none_or(|before| before.goal.section != goal.section);
        if let Some(before) = self.rounds.last_mut() {
            let fade_out = goal.shift.map_or(0.0, |shift| shift.fade_out);
            before.release(&score.sections[before.goal.section], at, fade_out);
        }
        // Where its recordings begin, and when.
        let (from, enters) = if into > 0.0 {
            (section.pickup + into, at)
        } else {
            (0.0, at - section.pickup)
        };
        let mut layers = Vec::new();
        for (place, layer) in section.layers.iter().enumerate() {
            let last = &mut self.picked[goal.section][place];
            let Some(file) = pick(&layer.files, last, playing.dice) else {
                continue;
            };
            let part = Part::of_music(playing, file.clone(), layer.tune);
            let level = layer.level(values);
            playing.starting.push(PlayCommand {
                asset: file.clone(),
                control: Arc::clone(&part.control),
                start: Start {
                    mono: playing.mono,
                    level,
                    fade_in,
                    from,
                    ..Start::default()
                },
                after: Some(After {
                    leader: Arc::clone(&self.clock),
                    at: enters,
                    stays: true,
                }),
            });
            layers.push(Heard {
                layer: place,
                part,
                level,
                changes: f64::NEG_INFINITY,
                zero: from - enters,
                leaves: None,
                is_leaving: false,
            });
        }
        let zero = at - into;
        self.rounds.push(Round {
            goal,
            zero,
            begins: at,
            enters,
            whole: zero + long,
            ends: zero + long,
            is_released: false,
            layers,
            told: ((into - SAME) / section.beat).ceil().max(0.0) as u64,
            is_new,
        });
    }

    /// Bring the layers to what the game wants of them, each at its time.
    fn blend(&mut self, score: &Score, values: &[Value], now: f64) {
        let margin = self.margin();
        for round in &mut self.rounds {
            let section = &score.sections[round.goal.section];
            let after = (now + margin).max(round.begins);
            let at = round.next(section, score.layers.on, 1, after);
            let is_over = round.is_released && at > round.ends - SAME;
            for heard in &mut round.layers {
                // One that is about to begin is not to be lost to another.
                let is_due = heard.changes > now && heard.changes < now + margin;
                let level = section.layers[heard.layer].level(values);
                let is_new = (level - heard.level).abs() >= 0.001;
                if is_new && !is_due && !is_over {
                    let is_now = !heard.part.control.has_begun() || score.layers.on == Time::Now;
                    heard.level = level;
                    heard.changes = if is_now { now } else { at };
                    heard.fade(level, score.layers.fade, (!is_now).then_some(at));
                }
                // It is told of its end again, once that is not lost either.
                if let Some((end, _)) = heard.leaves
                    && !heard.is_leaving
                    && (now > heard.changes + TAKEN || now + 2.0 * margin > end)
                {
                    heard.leave();
                }
            }
        }
    }
}

/// One of `files`, not the `last` one again if there are more.
fn pick<'a>(files: &'a [Asset], last: &mut usize, dice: &mut u64) -> Option<&'a Asset> {
    let others = match (files.len(), *last) {
        (0, _) => return None,
        (1, _) | (_, 0) => files.len(),
        (count, _) => count - 1,
    };
    let mut at = (roll(dice) % others as u64) as usize;
    if others < files.len() && at + 1 >= *last {
        at += 1;
    }
    *last = at + 1;
    Some(&files[at])
}

/// What to say of a piece's faults where nobody edits it.
pub fn warn(file: &str, music: &Music) {
    for problem in check(music) {
        tracing::warn!("audio: '{file}', {:?}: {:?}", problem.at, problem.what);
    }
}

#[cfg(test)]
mod tests {
    use quasar_audio::RATE;
    use serde_json::{Value as Json, json};

    use super::*;
    use crate::cue::Cue;
    use crate::cue::tests::{Player, TICK};
    use crate::engine::tests::{file, until};

    /// Frames of a beat, and of a bar of four, at the tests' tempo.
    const BEAT: usize = RATE as usize / 4;
    const BAR: usize = 4 * BEAT;
    /// Frames that something may begin too early: the last of a recording that
    /// ends is faded.
    const NEAR: usize = 100;
    /// Frames in which one that comes or goes at once has done so.
    const FADED: usize = 1_100;
    /// How loud a recording called `1` is: all that sound at once add up.
    const ONE: f32 = 0.01;

    /// Someone who plays a piece and hears it.
    struct Band {
        player: Player,
        cue: Cue,
        beats: Vec<(usize, Beat)>,
    }

    /// Its files are called as loud as they are, then how many beats they
    /// take: `4 for 8`, or how loud each beat of them is: `1,2,4,8`.
    fn write(player: &Player, name: &str) -> String {
        let (levels, beats): (Vec<f32>, usize) = match name.split_once(" for ") {
            Some((level, beats)) => (vec![level.parse().unwrap()], beats.parse().unwrap()),
            None => {
                let levels: Vec<_> = name.split(',').map(|l| l.parse().unwrap()).collect();
                (levels.clone(), levels.len())
            }
        };
        let seconds = (beats * BEAT) as f32 / RATE as f32;
        let level = |frame: u32| levels[(frame as usize / BEAT).min(levels.len() - 1)] * ONE;
        let named = format!("{name}.wav");
        file(player.dir.path(), &named, seconds, 1, |_, frame| {
            level(frame)
        })
    }

    /// A piece of 240 beats a minute that changes and blends without fades
    /// where it does not say otherwise. A layer can be only its file.
    fn band(mut piece: Json) -> Band {
        let player = Player::new();
        piece["tempo"] = json!(240.0);
        for section in piece["sections"].as_array_mut().unwrap() {
            for layer in section["layers"].as_array_mut().unwrap() {
                if layer.is_string() {
                    *layer = json!({"files": [layer.clone()]});
                }
                for name in layer["files"].as_array_mut().unwrap() {
                    *name = write(&player, name.as_str().unwrap()).into();
                }
            }
        }
        for (what, fades) in [("change", "fade_out"), ("layers", "fade")] {
            if piece[what][fades].is_null() {
                piece[what][fades] = json!(0.0);
            }
        }
        let music = Music::parse(&piece.to_string()).unwrap();
        assert_eq!(check(&music), []);
        let score = Arc::new(Score::new(&music));
        until("its files are read", || {
            score.files().iter().all(|f| player.engine.is_ready(f))
        });
        Band {
            player,
            cue: Cue::of_music(score),
            beats: Vec::new(),
        }
    }

    impl Band {
        fn tell(&mut self, name: &str, value: impl Into<Json>) {
            let value = match value.into() {
                Json::String(text) => Value::Text(text),
                number => Value::Number(number.as_f64().unwrap() as f32),
            };
            self.player.parameters.insert(name.to_owned(), value);
        }

        fn tick(&mut self) -> bool {
            let goes_on = self.player.tick(&mut self.cue);
            let now = self.player.heard.len();
            let beats = self.cue.take_beats().into_iter();
            self.beats.extend(beats.map(|beat| (now, beat)));
            goes_on
        }

        /// Hear so many beats more.
        fn hear(&mut self, beats: f32) {
            let until = self.player.heard.len() + (beats * BEAT as f32) as usize;
            while self.player.heard.len() < until {
                assert!(self.tick(), "it is over");
            }
        }

        fn hear_all(&mut self) {
            while self.tick() {
                assert!(self.player.heard.len() < 40 * BAR, "it does not end");
            }
        }

        /// How loud it was, in [`ONE`]s, from which beat on, the first being
        /// 0. What does not change on a quarter of a beat, to a few samples,
        /// or takes longer than not to click, fails.
        fn told(&self) -> Vec<(u32, f32)> {
            const QUARTER: usize = BEAT / 4;
            let heard = &self.player.heard;
            let start = heard.iter().position(|sample| *sample > ONE / 2.0);
            let mut told: Vec<(u32, f32)> = Vec::new();
            for (at, heard) in heard[start.unwrap()..].chunks_exact(QUARTER).enumerate() {
                let beat = at as f32 / 4.0;
                let level = (heard[QUARTER / 2] / ONE).round();
                let is = |sample: &f32| (sample / ONE - level).abs() < 0.05;
                let steady = &heard[FADED..QUARTER - NEAR];
                assert!(steady.iter().all(is), "beat {beat} changes after it began");
                if told.last().is_none_or(|(last, _)| *last != level as u32) {
                    assert!(!is(&told.last().map_or(0.0, |last| last.0 as f32 * ONE)));
                    told.push((level as u32, beat));
                } else {
                    assert!(heard[..FADED].iter().all(is), "beat {beat} is not steady");
                }
            }
            told
        }
    }

    fn danger(from: f32) -> Json {
        json!({"by": "danger", "within": [from, 10.0]})
    }

    /// Calm music, and a fight's from danger 1 on.
    fn calm_and_fight(mut with: Json) -> Json {
        with["parameters"] = json!([{"name": "danger"}]);
        with["sections"] = json!([
            {"name": "fight", "bars": 2, "when": danger(1.0), "layers": ["2 for 8"], "tail": 0.0},
            {"name": "calm", "bars": 2, "layers": ["1 for 8"], "tail": 0.0,
             "when": {"by": "danger", "within": [0.0, 0.5]}},
        ]);
        with
    }

    #[test]
    fn a_section_begins_on_the_bar_after_the_game_calls_for_it() {
        let mut band = band(calm_and_fight(json!({})));
        band.hear(9.0);
        band.tell("danger", 3.0);
        band.hear(6.0);
        // Not a call for another one: it stays in the fight.
        band.tell("danger", 0.7);
        band.hear(9.0);
        band.tell("danger", 0.0);
        band.hear(6.0);
        assert_eq!(band.told(), [(1, 0.0), (2, 12.0), (1, 28.0)]);
        let sections = band.beats.iter().filter(|(_, beat)| beat.is_new);
        let sections: Vec<_> = sections.map(|(_, beat)| beat.section.to_string()).collect();
        assert_eq!(sections, ["calm", "fight", "calm"]);
    }

    #[test]
    fn beats_are_told_as_they_are_heard() {
        let mut band = band(calm_and_fight(json!({})));
        band.hear(6.0);
        band.tell("danger", 3.0);
        band.hear(7.0);
        let start = band.player.heard.iter().position(|s| *s > 0.5 * ONE);
        let start = start.unwrap();
        let mut told = Vec::new();
        for (at, (heard, beat)) in band.beats.iter().enumerate() {
            let late = heard - start - at * BEAT;
            assert!(late <= 2 * TICK, "beat {at} is {late} frames late");
            told.push((beat.bar, beat.beat));
        }
        let bars = |bars: &[u32]| -> Vec<_> {
            let beats = bars.iter().flat_map(|bar| (1..=4).map(|beat| (*bar, beat)));
            beats.take(told.len()).collect()
        };
        assert!(told.len() > 12);
        assert_eq!(told, bars(&[1, 2, 1, 2]));
    }

    #[test]
    fn a_change_that_is_called_off_before_its_bar_is_not_heard() {
        let mut band = band(calm_and_fight(json!({})));
        band.hear(8.5);
        // Its next section is started by then.
        band.tell("danger", 3.0);
        band.hear(2.0);
        band.tell("danger", 0.0);
        band.hear(8.0);
        assert_eq!(band.told(), [(1, 0.0)]);
    }

    #[test]
    fn a_rule_says_when_and_how_two_sections_change() {
        let mut piece = calm_and_fight(json!({"rules": [
            {"from": "calm", "to": "fight", "on": "beat", "through": "hit", "fade_out": 0.0},
            {"to": "calm", "on": "end"},
        ]}));
        let hit = json!({"name": "hit", "bars": 1, "beats": 3, "layers": ["4 for 3"], "tail": 0.0});
        piece["sections"].as_array_mut().unwrap().push(hit);
        let mut band = band(piece);
        band.hear(4.5);
        band.tell("danger", 3.0);
        band.hear(7.0);
        band.tell("danger", 0.0);
        band.hear(10.0);
        let told = band.told();
        let hit = told[1].1;
        assert!([5.0, 6.0].contains(&hit), "{told:?}");
        assert_eq!(told, [(1, 0.0), (4, hit), (2, hit + 3.0), (1, hit + 11.0)]);
    }

    #[test]
    fn layers_come_and_go_on_the_beat_and_stay_in_time() {
        let mut band = band(json!({
            "parameters": [{"name": "danger"}, {"name": "place", "value": "town"}],
            "sections": [{"name": "all", "tail": 0.0, "layers": [
                "1,2,3,1,2,3,1,2",
                {"files": ["10,20,30,10,20,30,10,20"], "when": danger(1.0)},
                {"files": ["40 for 8"], "when": {"by": "place", "is": "Cave"}},
            ]}],
        }));
        band.hear(3.5);
        band.tell("danger", 1.0);
        band.hear(2.0);
        band.tell("place", "cave");
        band.hear(2.0);
        band.tell("danger", 0.0);
        band.hear(2.0);
        let told = band.told();
        let mut want = Vec::new();
        for beat in 0..told.last().unwrap().1 as usize + 1 {
            let level = [1, 2, 3, 1, 2, 3, 1, 2][beat % 8];
            let tens = if (4..8).contains(&beat) {
                10 * level
            } else {
                0
            };
            let cave = if beat >= 6 { 40 } else { 0 };
            want.push((level + tens + cave, beat as f32));
        }
        assert_eq!(told, want);
    }

    #[test]
    fn what_plays_so_often_leads_on_and_music_can_end() {
        let mut band = band(json!({"start": "intro", "sections": [
            {"name": "intro", "bars": 1, "times": 1, "then": {"section": "twice"},
             "tail": 0.0, "layers": ["1 for 4"]},
            {"name": "twice", "bars": 1, "times": 2, "then": "stop", "tail": 0.5,
             "layers": [{"files": ["2 for 5", "4 for 5"]}]},
        ]}));
        band.hear_all();
        band.player.listen(BEAT / TICK * TICK);
        let told = band.told();
        // One rings on for a beat into the next, and at last by itself.
        let (first, second) = (told[1].0, told[3].0);
        assert_eq!(first + second, 6, "the same twice: {told:?}");
        let want = [(1, 0.0), (first, 4.0), (6, 8.0), (second, 9.0), (0, 13.0)];
        assert_eq!(told, want);
    }

    #[test]
    fn a_pickup_is_heard_before_its_bar_and_a_tail_after_it() {
        let mut piece = calm_and_fight(json!({}));
        // A beat before the first bar, and one after the last.
        piece["sections"][0]["layers"] = json!(["8,2,2,2,2,2,2,2,2,4"]);
        piece["sections"][0]["pickup"] = json!(0.25);
        piece["sections"][0]["tail"] = json!(1.0);
        let mut band = band(piece);
        band.hear(4.5);
        band.tell("danger", 3.0);
        band.hear(16.0);
        let told = band.told();
        // The next round's pickup sounds with the last beat, its first with
        // the tail.
        let want = [
            (1, 0.0),
            (9, 7.0),
            (2, 8.0),
            (10, 15.0),
            (6, 16.0),
            (2, 17.0),
        ];
        assert_eq!(told, want);
    }

    #[test]
    fn a_section_can_go_on_where_the_other_was() {
        let mut piece = calm_and_fight(json!({"change": {"same_place": true, "on": "beat"}}));
        piece["sections"][0]["layers"] = json!(["11,12,13,14,15,16,17,18"]);
        let mut band = band(piece);
        band.hear(2.5);
        band.tell("danger", 3.0);
        band.hear(8.0);
        let told = band.told();
        assert_eq!(told[0], (1, 0.0));
        let begins = told[1].1;
        assert!((2.0..5.0).contains(&begins), "{told:?}");
        for (at, (level, beat)) in told[1..].iter().enumerate() {
            assert_eq!(*beat, begins + at as f32, "{told:?}");
            assert_eq!(*level, 11 + *beat as u32 % 8, "{told:?}");
        }
    }

    #[test]
    fn a_script_names_a_section_and_lets_go_of_it() {
        let mut band = band(calm_and_fight(json!({})));
        band.hear(1.0);
        band.tell("section", "Fight");
        band.hear(5.0);
        band.tell("section", "");
        band.hear(6.0);
        assert_eq!(band.told(), [(1, 0.0), (2, 4.0), (1, 8.0)]);
    }

    #[test]
    fn a_game_that_hangs_for_a_while_does_not_move_a_beat() {
        let mut band = band(calm_and_fight(json!({})));
        band.hear(5.0);
        band.tell("danger", 3.0);
        band.tick();
        // Three beats without a tick, over the change.
        band.player.listen(3 * BEAT / TICK * TICK);
        band.hear(6.0);
        assert_eq!(band.told(), [(1, 0.0), (2, 8.0)]);
    }

    #[test]
    fn another_sound_begins_on_a_beat_of_the_music() {
        let mut band = band(calm_and_fight(json!({})));
        let sound = write(&band.player, "40 for 1");
        until("it is read", || {
            band.player.engine.is_ready(&sound.as_str().into())
        });
        for (on, beats) in [(Time::Beat, 2.3), (Time::Bar, 4.0), (Time::End, 6.0)] {
            band.hear(beats);
            band.player.beat = band.cue.beat(on);
            let mut cue = Cue::new(sound.as_str().into(), false, 0.0, on);
            while band.player.tell(&mut cue) {
                assert!(band.tick());
            }
        }
        let told = band.told();
        let begin = told.iter().filter(|(level, _)| *level == 41);
        let begin: Vec<_> = begin.map(|(_, beat)| *beat).collect();
        assert_eq!(begin[0] % 1.0, 0.0, "{told:?}");
        assert_eq!(begin[1] % 4.0, 0.0, "{told:?}");
        assert_eq!(begin[2] % 8.0, 0.0, "{told:?}");
    }
}
