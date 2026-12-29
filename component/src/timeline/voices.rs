//! The voices of the live clips, kept in step with what was sampled.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pulsar_timeline::{ClipKey, EvalMode};
use quasar_audio::voice::PITCH;
use quasar_audio::{Fade, Placed, Start, VoiceControl};

use super::Clip;
use crate::asset::Asset;
use crate::engine::{AudioEngine, PlayCommand};

/// Seconds a voice may be off the timeline before it starts again.
const SEEK: f64 = 0.1;
/// Seconds it may be off without anything being done.
const SETTLED: f64 = 0.01;
/// How much of the pitch is bent to take up a small difference.
const BEND: f64 = 0.02;
/// Seconds the timeline may run ahead of its own rate before that is a seek:
/// more than a long frame.
const JUMP: f64 = 0.25;
/// Seconds it may go back and not be one.
const BACK: f64 = 0.05;
/// A voice is not started again for being off within this long: a long file
/// takes a moment to be read from a new place.
const AGAIN: Duration = Duration::from_millis(500);
/// The most a voice is started ahead of the timeline to make up for that.
const MOST_LEAD: f64 = 0.5;
/// Seconds before the file begins that its voice may be asked for, so that it
/// starts on the sample.
const EARLY: f64 = 0.2;
/// Seconds of a scrub grain.
const GRAIN: f64 = 0.07;
/// The shortest time between two grains.
const GRAIN_EVERY: Duration = Duration::from_millis(40);
/// Seconds a voice that is cut off or starts inside a sound fades.
const CUT: f32 = 0.02;
/// How many times as loud as it is a sequence's sound counts when more are
/// audible than are mixed.
const PRIORITY: f32 = 2.0;

/// What a sample asks for.
#[derive(Debug, PartialEq)]
pub(super) enum Manner {
    Silent,
    Grains,
    Runs(f32),
}

pub(super) fn manner(clip: &Clip) -> Manner {
    // Per second of the clock: the timeline's seconds are game time.
    let rate = clip.rate * clip.pace;
    match clip.mode {
        EvalMode::Baking => Manner::Silent,
        _ if !rate.is_finite() || !clip.local_time.is_finite() => Manner::Silent,
        EvalMode::Scrubbing => Manner::Grains,
        // It stands, or creeps slower than a voice goes.
        EvalMode::Playing if rate.abs() < *PITCH.start() => Manner::Silent,
        EvalMode::Playing if PITCH.contains(&rate) => Manner::Runs(rate),
        EvalMode::Playing => Manner::Grains,
    }
}

struct Voice {
    control: Arc<VoiceControl>,
    is_grain: bool,
    started: Instant,
}

/// What is kept for one live clip.
pub(crate) struct Track {
    asset: Asset,
    voice: Option<Voice>,
    /// The sample that was last acted on, and when it was.
    seen: Option<(u64, f64, Instant)>,
    /// Seconds a voice is started ahead.
    lead: f64,
    /// Where the last grain was.
    grain_at: Option<f64>,
}

impl Track {
    fn new(asset: Asset) -> Self {
        Self {
            asset,
            voice: None,
            seen: None,
            lead: 0.0,
            grain_at: None,
        }
    }

    fn stop(&mut self) {
        if let Some(voice) = self.voice.take() {
            voice.control.stop(CUT);
        }
    }

    /// The voice to start for `clip` `from` seconds into its file.
    fn start(
        &mut self,
        clip: &Clip,
        from: f64,
        pitch: f32,
        is_grain: bool,
        now: Instant,
    ) -> PlayCommand {
        self.stop();
        let control = VoiceControl::new(Placed::centred(0.0), pitch, PRIORITY);
        self.voice = Some(Voice {
            control: Arc::clone(&control),
            is_grain,
            started: now,
        });
        PlayCommand {
            asset: self.asset.clone(),
            control,
            start: Start {
                // A sound with a place has no left and right of its own.
                mono: clip.object.is_some(),
                fade_in: if from > 0.0 { CUT } else { 0.0 },
                from,
                ..Start::default()
            },
            after: None,
        }
    }

    /// Act on a new sample.
    fn step(&mut self, engine: &AudioEngine, clip: &Clip, now: Instant) -> Option<PlayCommand> {
        let time = clip.local_time;
        let previous = self.seen.replace((clip.stamp, time, now));
        let past_end = engine
            .seconds(&self.asset)
            .is_some_and(|length| time >= length);
        match manner(clip) {
            Manner::Silent => {
                self.stop();
                self.grain_at = None;
                None
            }
            Manner::Grains => {
                if past_end || time < 0.0 {
                    self.stop();
                    return None;
                }
                let moved = self.grain_at.is_none_or(|at| (time - at).abs() > 0.002);
                let is_due = self.voice.as_ref().is_none_or(|voice| {
                    !voice.is_grain || now.duration_since(voice.started) >= GRAIN_EVERY
                });
                if !(moved && is_due && engine.is_ready(&self.asset)) {
                    return None;
                }
                self.grain_at = Some(time);
                let command = self.start(clip, time, 1.0, true, now);
                command.control.fade(Fade {
                    to: 0.0,
                    seconds: CUT,
                    at: Some(time + GRAIN - f64::from(CUT)),
                    ends: true,
                });
                Some(command)
            }
            Manner::Runs(rate) => {
                self.grain_at = None;
                if past_end {
                    self.stop();
                    return None;
                }
                let jumped = previous.is_some_and(|(_, before, at)| {
                    let passed = now.duration_since(at).as_secs_f64();
                    time < before - BACK || time > before + f64::from(rate) * passed + JUMP
                });
                if jumped {
                    self.lead = 0.0;
                }
                if let Some(voice) = &self.voice {
                    let control = Arc::clone(&voice.control);
                    if voice.is_grain || jumped {
                        self.stop();
                    } else if control.is_finished() {
                        // It ended early or could not be played: only going
                        // back asks for it again.
                        if previous.is_none_or(|(_, before, _)| time >= before) {
                            return None;
                        }
                        self.voice = None;
                    } else if control.has_begun() {
                        let off = control.seconds() - time;
                        if off.abs() > SEEK && now.duration_since(voice.started) >= AGAIN {
                            self.lead = (self.lead - off).clamp(0.0, MOST_LEAD);
                            self.stop();
                        } else {
                            let bend = if off.abs() > SETTLED {
                                (off * 0.5).clamp(-BEND, BEND)
                            } else {
                                0.0
                            };
                            control.set_pitch(rate * (1.0 - bend as f32));
                        }
                    } else {
                        control.set_pitch(rate);
                    }
                }
                let is_wanted = self.voice.is_none() && time >= -EARLY;
                if !(is_wanted && engine.is_ready(&self.asset)) {
                    return None;
                }
                let from = if time > 0.0 { time + self.lead } else { time };
                Some(self.start(clip, from, rate, false, now))
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Voices(HashMap<ClipKey, Track>);

impl Voices {
    /// Bring the voices to what `clips` say: those of clips that are gone
    /// stop. `place` says how a clip is heard and on which bus.
    pub(super) fn sync(
        &mut self,
        engine: &AudioEngine,
        clips: &HashMap<ClipKey, Clip>,
        now: Instant,
        mut place: impl FnMut(&Clip) -> (Placed, u32),
    ) {
        self.0.retain(|key, track| {
            let is_live = clips.contains_key(key);
            if !is_live {
                track.stop();
            }
            is_live
        });
        for (key, clip) in clips {
            let track = self
                .0
                .entry(*key)
                .or_insert_with(|| Track::new(clip.asset.clone()));
            if track.asset != clip.asset {
                track.stop();
                *track = Track::new(clip.asset.clone());
            }
            let is_new = track.seen.is_none_or(|(stamp, ..)| stamp != clip.stamp);
            let command = is_new.then(|| track.step(engine, clip, now)).flatten();
            if let Some(voice) = &track.voice {
                let (placed, bus) = place(clip);
                voice.control.place(placed);
                voice.control.set_bus(bus);
            }
            if let Some(command) = command {
                // One at a time: voices that start together share a reading,
                // and each of these bends its own pitch.
                engine.play(command);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn control(&self, key: ClipKey) -> Option<Arc<VoiceControl>> {
        let voice = self.0.get(&key)?.voice.as_ref()?;
        Some(Arc::clone(&voice.control))
    }
}
