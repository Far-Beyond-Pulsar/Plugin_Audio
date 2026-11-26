//! One playing sound as the mixer pulls it: a decoded clip, a pitch, and the
//! gains the game updates while it plays.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

use crate::spatial::StereoGain;

/// A decoded sound, shared by every voice that plays it.
pub struct Clip {
    /// Interleaved samples.
    pub samples: Vec<f32>,
    pub channels: u16,
    pub sample_rate: u32,
}

impl Clip {
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels.max(1))
    }

    pub fn bytes(&self) -> usize {
        self.samples.len() * std::mem::size_of::<f32>()
    }

    /// Channel `channel` of frame `frame`; a mono clip serves both ears.
    fn sample(&self, frame: usize, channel: usize) -> f32 {
        let channels = usize::from(self.channels.max(1));
        self.samples[frame * channels + channel.min(channels - 1)]
    }
}

/// What the game thread changes about a playing voice, and what it reads back.
/// Lock-free: the audio callback reads it for every sample frame.
#[derive(Default)]
pub struct VoiceControl {
    left: AtomicU32,
    right: AtomicU32,
    stopping: AtomicBool,
    finished: AtomicBool,
}

impl VoiceControl {
    pub fn new(gain: StereoGain) -> Arc<Self> {
        let control = Arc::new(Self::default());
        control.set_gain(gain);
        control
    }

    pub fn set_gain(&self, gain: StereoGain) {
        self.left.store(gain.left.to_bits(), Ordering::Relaxed);
        self.right.store(gain.right.to_bits(), Ordering::Relaxed);
    }

    pub fn gain(&self) -> StereoGain {
        StereoGain {
            left: f32::from_bits(self.left.load(Ordering::Relaxed)),
            right: f32::from_bits(self.right.load(Ordering::Relaxed)),
        }
    }

    /// Fade out and end.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::Relaxed);
    }

    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::Relaxed)
    }

    /// Whether the voice has ended (or could never start).
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    pub fn finish(&self) {
        self.finished.store(true, Ordering::Relaxed);
    }
}

/// Seconds a gain change takes when no fade is asked for: long enough not to
/// click, short enough to follow a turning head.
const DEFAULT_RAMP: f32 = 0.012;

/// A [`Clip`] resampled by its pitch into stereo frames. Gains ramp toward
/// what the control asks, over `fade` seconds.
pub struct Voice {
    clip: Arc<Clip>,
    control: Arc<VoiceControl>,
    /// Shared by every voice: set while the game is not ticking (paused).
    held: Arc<AtomicBool>,
    looping: bool,
    /// Source frames advanced per output frame.
    step: f64,
    position: f64,
    gain: StereoGain,
    /// Largest gain change per output frame.
    ramp: f32,
    /// The right sample of the frame whose left one was just returned.
    pending_right: Option<f32>,
}

impl Voice {
    pub fn new(
        clip: Arc<Clip>,
        control: Arc<VoiceControl>,
        held: Arc<AtomicBool>,
        looping: bool,
        pitch: f32,
        fade_seconds: f32,
    ) -> Self {
        let fade = fade_seconds.max(DEFAULT_RAMP);
        let rate = clip.sample_rate.max(1) as f32;
        // A fade-in starts silent; a plain start begins at its level.
        let gain = if fade_seconds > DEFAULT_RAMP {
            StereoGain::default()
        } else {
            control.gain()
        };
        Self {
            ramp: 1.0 / (fade * rate),
            step: f64::from(pitch.clamp(0.05, 4.0)),
            position: 0.0,
            gain,
            pending_right: None,
            clip,
            control,
            held,
            looping,
        }
    }

    /// The next stereo frame, or `None` when the voice has ended.
    fn next_frame(&mut self) -> Option<[f32; 2]> {
        if self.held.load(Ordering::Relaxed) {
            return Some([0.0, 0.0]);
        }
        let frames = self.clip.frames();
        if frames == 0 {
            return None;
        }
        if self.position >= frames as f64 {
            if !self.looping {
                return None;
            }
            self.position %= frames as f64;
        }
        let stopping = self.control.is_stopping();
        let target = if stopping {
            StereoGain::default()
        } else {
            self.control.gain()
        };
        self.gain.left = approach(self.gain.left, target.left, self.ramp);
        self.gain.right = approach(self.gain.right, target.right, self.ramp);
        if stopping && self.gain.peak() <= 0.0 {
            return None;
        }
        let index = self.position as usize;
        let blend = (self.position - index as f64) as f32;
        let next = match index + 1 {
            n if n < frames => n,
            _ if self.looping => 0,
            _ => index,
        };
        let read = |channel| {
            let a = self.clip.sample(index, channel);
            a + (self.clip.sample(next, channel) - a) * blend
        };
        let frame = [read(0) * self.gain.left, read(1) * self.gain.right];
        self.position += self.step;
        Some(frame)
    }
}

fn approach(current: f32, target: f32, step: f32) -> f32 {
    if (target - current).abs() <= step {
        target
    } else {
        current + step.copysign(target - current)
    }
}

impl Iterator for Voice {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if let Some(right) = self.pending_right.take() {
            return Some(right);
        }
        match self.next_frame() {
            Some([left, right]) => {
                self.pending_right = Some(right);
                Some(left)
            }
            None => {
                self.control.finish();
                None
            }
        }
    }
}

impl rodio::Source for Voice {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        2
    }

    fn sample_rate(&self) -> u32 {
        self.clip.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(samples: &[f32]) -> Arc<Clip> {
        Arc::new(Clip {
            samples: samples.to_vec(),
            channels: 1,
            sample_rate: 1000,
        })
    }

    fn voice(samples: &[f32], looping: bool, pitch: f32) -> (Voice, Arc<VoiceControl>) {
        let control = VoiceControl::new(StereoGain {
            left: 1.0,
            right: 0.5,
        });
        let held = Arc::new(AtomicBool::new(false));
        let voice = Voice::new(
            clip(samples),
            Arc::clone(&control),
            held,
            looping,
            pitch,
            0.0,
        );
        (voice, control)
    }

    #[test]
    fn a_one_shot_plays_each_frame_once_at_its_gains_and_ends() {
        let (voice, control) = voice(&[1.0, 0.5], false, 1.0);
        assert!(!control.is_finished());
        assert_eq!(voice.collect::<Vec<_>>(), [1.0, 0.5, 0.5, 0.25]);
        assert!(control.is_finished());
    }

    #[test]
    fn pitch_two_plays_in_half_the_frames() {
        let (voice, _) = voice(&[0.1, 0.2, 0.3, 0.4], false, 2.0);
        assert_eq!(voice.count(), 4);
    }

    #[test]
    fn a_loop_runs_until_stopped_and_then_fades_out() {
        let (mut voice, control) = voice(&[1.0, 1.0], true, 1.0);
        assert!((0..100).all(|_| voice.next().is_some()));
        control.stop();
        // The ramp is 12 ms at 1 kHz: a dozen frames or so, then the end.
        let tail = voice.by_ref().take(200).count();
        assert!((2..60).contains(&tail), "{tail}");
        assert!(control.is_finished());
    }

    #[test]
    fn a_held_voice_is_silent_and_keeps_its_place() {
        let control = VoiceControl::new(StereoGain::centred(1.0));
        let held = Arc::new(AtomicBool::new(true));
        let mut voice = Voice::new(clip(&[0.7]), control, Arc::clone(&held), false, 1.0, 0.0);
        assert!((0..20).all(|_| voice.next() == Some(0.0)));
        held.store(false, Ordering::Relaxed);
        assert_eq!(voice.next(), Some(0.7));
    }

    #[test]
    fn a_fade_in_starts_silent() {
        let control = VoiceControl::new(StereoGain::centred(1.0));
        let held = Arc::new(AtomicBool::new(false));
        let mut voice = Voice::new(clip(&[1.0; 64]), control, held, true, 1.0, 1.0);
        let first = voice.next().unwrap();
        assert!(first < 0.01, "{first}");
    }
}
