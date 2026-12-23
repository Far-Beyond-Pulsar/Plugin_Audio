//! A short sound, decoded and kept in memory.

/// A decoded sound at [`RATE`](crate::RATE), shared by every voice that plays
/// it.
///
/// Samples are 16-bit, scaled by the sound's own peak: half the memory of
/// `f32`, and a quiet recording keeps the full 16 bits.
pub struct Clip {
    samples: Vec<i16>,
    channels: usize,
    /// What a sample is multiplied by to be linear amplitude.
    scale: f32,
}

impl Clip {
    /// One slice per channel (one or two, of equal length).
    pub fn new(channels: &[&[f32]]) -> Self {
        let count = channels.len().clamp(1, 2);
        let frames = channels.iter().map(|c| c.len()).min().unwrap_or(0);
        let peak = channels
            .iter()
            .flat_map(|c| c.iter())
            .filter(|s| s.is_finite())
            .fold(0.0f32, |peak, s| peak.max(s.abs()));
        let scale = if peak > 0.0 {
            peak / f32::from(i16::MAX)
        } else {
            1.0
        };
        let samples = (0..frames)
            .flat_map(|frame| channels[..count].iter().map(move |c| c[frame]))
            // `as` maps NaN to zero.
            .map(|sample| (sample / scale).round() as i16)
            .collect();
        Self {
            samples,
            channels: count,
            scale,
        }
    }

    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn bytes(&self) -> usize {
        self.samples.len() * size_of::<i16>()
    }

    /// Copy frames from `start` into `left` and, for a stereo sound, `right`.
    /// A looping read runs round the clip; otherwise frames outside it are
    /// silence.
    pub(crate) fn read(&self, start: i64, looping: bool, left: &mut [f32], right: &mut [f32]) {
        let frames = self.frames() as i64;
        let count = left.len();
        if frames == 0 {
            left.fill(0.0);
            right.fill(0.0);
            return;
        }
        let mut done = 0;
        while done < count {
            let mut at = start + done as i64;
            if looping {
                at = at.rem_euclid(frames);
            }
            let rest = count - done;
            let run = if at < 0 {
                let run = rest.min(at.unsigned_abs() as usize);
                left[done..done + run].fill(0.0);
                right[done..done + run].fill(0.0);
                run
            } else if at >= frames {
                left[done..].fill(0.0);
                right[done..].fill(0.0);
                rest
            } else {
                let run = rest.min((frames - at) as usize);
                let from = at as usize * self.channels;
                let source = &self.samples[from..from + run * self.channels];
                if self.channels == 1 {
                    for (out, sample) in left[done..done + run].iter_mut().zip(source) {
                        *out = f32::from(*sample) * self.scale;
                    }
                } else {
                    let out = left[done..done + run]
                        .iter_mut()
                        .zip(&mut right[done..done + run]);
                    for ((l, r), frame) in out.zip(source.as_chunks::<2>().0) {
                        *l = f32::from(frame[0]) * self.scale;
                        *r = f32::from(frame[1]) * self.scale;
                    }
                }
                run
            };
            done += run;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(clip: &Clip, start: i64, looping: bool, count: usize) -> Vec<f32> {
        let (mut left, mut right) = (vec![9.0; count], vec![9.0; count]);
        clip.read(start, looping, &mut left, &mut right);
        left.iter().map(|s| (s * 100.0).round() / 100.0).collect()
    }

    #[test]
    fn a_read_is_silent_outside_the_clip_and_wraps_when_looping() {
        let clip = Clip::new(&[&[0.1, 0.2, 0.3]]);
        assert_eq!(read(&clip, -1, false, 5), [0.0, 0.1, 0.2, 0.3, 0.0]);
        assert_eq!(read(&clip, -1, true, 5), [0.3, 0.1, 0.2, 0.3, 0.1]);
        assert_eq!(read(&clip, 7, true, 2), [0.2, 0.3]);
        assert_eq!(read(&clip, 7, false, 2), [0.0, 0.0]);
    }

    #[test]
    fn a_quiet_sound_keeps_its_detail_and_a_loud_one_its_peak() {
        for peak in [1.0e-4f32, 1.7] {
            let wave: Vec<f32> = (0..100).map(|i| (i as f32 * 0.3).sin() * peak).collect();
            let clip = Clip::new(&[&wave]);
            let (mut left, mut right) = (vec![0.0; 100], vec![0.0; 100]);
            clip.read(0, false, &mut left, &mut right);
            let error = wave
                .iter()
                .zip(&left)
                .fold(0.0f32, |worst, (a, b)| worst.max((a - b).abs()));
            assert!(error < peak * 2.0e-5, "{peak}: {error}");
        }
    }
}
