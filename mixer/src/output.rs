//! The mix as a device takes it: at its rate, for its channels, in pieces of
//! any size.

use quasar_audio::resampler::PolyphaseResampler;
use quasar_dsp::set_flush_to_zero;

use crate::{BLOCK, Mixer, RATE};

/// One opened device's end of the mixer. It is made anew for each device;
/// the mixer, with every playing sound, stays.
pub struct Output {
    channels: usize,
    resampler: Option<PolyphaseResampler>,
    /// Mixed frames not yet given out, from `used` on.
    block: [[f32; BLOCK]; 2],
    used: usize,
    begun: bool,
}

impl Output {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self {
            channels: channels.max(1),
            resampler: (rate != RATE)
                .then(|| PolyphaseResampler::new(2, f64::from(RATE), f64::from(rate))),
            block: [[0.0; BLOCK]; 2],
            used: BLOCK,
            begun: false,
        }
    }

    /// Fill `out` (the device's interleaved channels) with the next frames.
    /// The front left and right get the mix, a single channel both; other
    /// channels are silent.
    pub fn fill(&mut self, mixer: &mut Mixer, out: &mut [f32]) {
        if !self.begun {
            // This is the device's thread: numbers too small to hear are
            // zero, or a fading sound would cost many times as much.
            set_flush_to_zero();
            self.begun = true;
        }
        for piece in out.chunks_mut(BLOCK * self.channels) {
            let count = piece.len() / self.channels;
            let mut frames = [[0.0; BLOCK]; 2];
            let [left, right] = &mut frames;
            self.next(mixer, &mut left[..count], &mut right[..count]);
            for (i, frame) in piece.chunks_mut(self.channels).enumerate() {
                let (l, r) = (left.get(i), right.get(i));
                let (l, r) = (*l.unwrap_or(&0.0), *r.unwrap_or(&0.0));
                match frame {
                    [one] => *one = 0.5 * (l + r),
                    [first, second, rest @ ..] => {
                        *first = l;
                        *second = r;
                        rest.fill(0.0);
                    }
                    [] => {}
                }
            }
        }
    }

    fn next(&mut self, mixer: &mut Mixer, left: &mut [f32], right: &mut [f32]) {
        let mut done = 0;
        while done < left.len() {
            if self.used == BLOCK {
                let [l, r] = mixer.block();
                self.block[0].copy_from_slice(l);
                self.block[1].copy_from_slice(r);
                self.used = 0;
            }
            let from = [&self.block[0][self.used..], &self.block[1][self.used..]];
            match &mut self.resampler {
                Some(resampler) => {
                    let step =
                        resampler.process(&from, &mut [&mut left[done..], &mut right[done..]]);
                    self.used += step.consumed;
                    done += step.produced;
                }
                None => {
                    let run = from[0].len().min(left.len() - done);
                    left[done..done + run].copy_from_slice(&from[0][..run]);
                    right[done..done + run].copy_from_slice(&from[1][..run]);
                    self.used += run;
                    done += run;
                }
            }
        }
    }
}
