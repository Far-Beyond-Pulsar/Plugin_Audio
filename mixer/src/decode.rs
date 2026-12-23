//! Sound files as frames at the mixer's rate: a whole short sound at once,
//! or a long one piece by piece from any place in it.

use std::io::{Read, Seek, SeekFrom};
use std::sync::Mutex;

use quasar_audio::resampler::PolyphaseResampler;
use quasar_dsp::{SpeakerLayout, downmix_gains};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, Decoder, DecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::{Clip, Loudness, RATE, Reading};

/// A file to read a sound from.
pub trait SoundFile: Read + Seek + Send + 'static {}
impl<T: Read + Seek + Send + 'static> SoundFile for T {}

/// The reader asks for `Sync`; the mutex gives it and is never locked, as
/// every read has the file to itself.
struct File {
    file: Mutex<Box<dyn SoundFile>>,
    len: Option<u64>,
}

impl File {
    fn get(&mut self) -> &mut dyn SoundFile {
        self.file
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Read for File {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.get().read(buf)
    }
}

impl Seek for File {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.get().seek(to)
    }
}

impl MediaSource for File {
    fn is_seekable(&self) -> bool {
        self.len.is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.len
    }
}

/// What a sound file says about itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SoundInfo {
    /// Channels after mixing down to at most two.
    pub channels: usize,
    /// The file's own rate.
    pub file_rate: u32,
    /// Length in frames at [`RATE`], when the file tells.
    pub frames: Option<u64>,
}

impl SoundInfo {
    pub fn seconds(&self) -> Option<f64> {
        self.frames.map(|frames| frames as f64 / f64::from(RATE))
    }
}

/// A whole sound at a glance ([`SoundReader::overview`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overview {
    /// The lowest and highest sample of each stretch, all of one length
    /// (the last may be shorter).
    pub levels: Vec<[f32; 2]>,
    pub seconds: f64,
    /// How loud it is to people. `None` for a file at a rate the standard
    /// does not cover.
    pub loudness: Option<Reading>,
}

impl Overview {
    /// The levels as `count` columns of a drawing.
    pub fn columns(&self, count: usize) -> impl Iterator<Item = [f32; 2]> {
        let len = self.levels.len();
        (0..count).map(move |column| {
            let from = column * len / count;
            let to = ((column + 1) * len / count).max(from + 1).min(len);
            self.levels[from.min(to)..to]
                .iter()
                .fold([0.0f32; 2], |[low, high], level| {
                    [low.min(level[0]), high.max(level[1])]
                })
        })
    }
}

/// An open sound file, decoded as it is asked for. What it gives is at the
/// file's rate; [`Playback`] and [`SoundReader::read_all`] bring it to the
/// mixer's.
pub struct SoundReader {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    info: SoundInfo,
    /// Length in the file's own frames.
    file_frames: Option<u64>,
    file_channels: usize,
    /// `2 x file_channels` gains when the file has more than two channels.
    downmix: Option<Vec<f32>>,
    buffer: Option<SampleBuffer<f32>>,
    /// Frames still to drop after a seek landed before its target.
    skip: u64,
}

impl SoundReader {
    /// Open `file`; `extension` is a hint of its format.
    pub fn open(file: impl SoundFile, extension: Option<&str>) -> Result<Self, String> {
        let mut file: Box<dyn SoundFile> = Box::new(file);
        let len = file
            .seek(SeekFrom::End(0))
            .and_then(|len| file.seek(SeekFrom::Start(0)).map(|_| len))
            .ok();
        let source = File {
            file: Mutex::new(file),
            len,
        };
        let mut hint = Hint::new();
        if let Some(extension) = extension {
            hint.with_extension(extension);
        }
        let format = symphonia::default::get_probe()
            .format(
                &hint,
                MediaSourceStream::new(Box::new(source), Default::default()),
                &FormatOptions {
                    // Encoder padding is cut, so an MP3 loop has no gap.
                    enable_gapless: true,
                    ..FormatOptions::default()
                },
                &MetadataOptions::default(),
            )
            .map_err(|error| error.to_string())?
            .format;
        let track = format
            .tracks()
            .iter()
            .find(|track| track.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or("the file holds no sound")?;
        let params = track.codec_params.clone();
        let file_rate = params.sample_rate.ok_or("the file names no sample rate")?;
        let mut reader = Self {
            decoder: symphonia::default::get_codecs()
                .make(&params, &DecoderOptions::default())
                .map_err(|error| error.to_string())?,
            track: track.id,
            info: SoundInfo {
                channels: 0,
                file_rate,
                frames: params.n_frames.map(|n| at_mixer_rate(n, file_rate)),
            },
            file_frames: params.n_frames,
            file_channels: 0,
            downmix: None,
            buffer: None,
            skip: 0,
            format,
        };
        if let Some(channels) = params.channels {
            reader.set_channels(channels.count());
        }
        Ok(reader)
    }

    pub fn info(&self) -> SoundInfo {
        self.info
    }

    fn set_channels(&mut self, channels: usize) {
        self.file_channels = channels;
        self.info.channels = channels.clamp(1, 2);
        let layout = match channels {
            4 => Some(SpeakerLayout::Quad),
            6 => Some(SpeakerLayout::Surround51),
            8 => Some(SpeakerLayout::Surround714),
            _ => None,
        };
        // Other counts have no standard layout: the first two are kept.
        self.downmix =
            layout.and_then(|layout| downmix_gains(&layout, &SpeakerLayout::Stereo).ok());
    }

    /// Append the next frames to `out`, one list per channel. `false` at the
    /// end of the file.
    fn read(&mut self, out: &mut [Vec<f32>; 2]) -> bool {
        loop {
            // A file cut short, or one whose format says no more, ends here.
            let Ok(packet) = self.format.next_packet() else {
                return false;
            };
            if packet.track_id() != self.track {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(decoded) => decoded,
                // A damaged packet is passed over; the next one may be whole.
                Err(Error::DecodeError(_) | Error::IoError(_)) => continue,
                Err(_) => return false,
            };
            if decoded.frames() == 0 {
                continue;
            }
            let spec = *decoded.spec();
            let capacity = decoded.capacity() as u64;
            let needed = decoded.capacity() * spec.channels.count();
            if self.buffer.as_ref().is_none_or(|b| b.capacity() < needed) {
                self.buffer = Some(SampleBuffer::new(capacity, spec));
            }
            let Some(buffer) = self.buffer.as_mut() else {
                return false;
            };
            buffer.copy_interleaved_ref(decoded);
            if self.file_channels == 0 {
                self.set_channels(spec.channels.count());
            }
            let channels = spec.channels.count();
            let samples = self.buffer.as_ref().map_or(&[][..], |b| b.samples());
            let frames = samples.len() / channels;
            let dropped = self.skip.min(frames as u64);
            self.skip -= dropped;
            let samples = &samples[dropped as usize * channels..];
            if samples.is_empty() {
                continue;
            }
            match &self.downmix {
                Some(gains) => {
                    for (channel, out) in out.iter_mut().enumerate() {
                        let gains = &gains[channel * channels..][..channels];
                        out.extend(
                            samples.chunks_exact(channels).map(|frame| {
                                frame.iter().zip(gains).map(|(s, g)| s * g).sum::<f32>()
                            }),
                        );
                    }
                }
                None => {
                    for (channel, out) in out.iter_mut().take(self.info.channels).enumerate() {
                        out.extend(samples.iter().skip(channel).step_by(channels));
                    }
                }
            }
            return true;
        }
    }

    /// Continue from frame `frame` of the file (at the file's rate).
    fn seek(&mut self, frame: u64) -> Result<(), String> {
        let sought = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::TimeStamp {
                    ts: frame,
                    track_id: self.track,
                },
            )
            .map_err(|error| error.to_string())?;
        self.decoder.reset();
        self.skip = sought.required_ts.saturating_sub(sought.actual_ts);
        Ok(())
    }

    /// How loud the sound is over its length, for drawing it.
    pub fn overview(mut self) -> Overview {
        const FRAMES: usize = 512;
        let mut levels: Vec<[f32; 2]> = Vec::new();
        let (mut level, mut frames) = ([0.0f32; 2], 0u64);
        let mut wave: [Vec<f32>; 2] = Default::default();
        let mut loudness = Loudness::new(self.info.file_rate, self.info.channels).ok();
        while self.read(&mut wave) {
            let [left, right] = &wave;
            if let Some(loudness) = &mut loudness {
                match self.info.channels {
                    1 => loudness.add(left.iter().copied()),
                    _ => loudness.add(left.iter().zip(right).flat_map(|(l, r)| [*l, *r])),
                }
            }
            for (i, sample) in left.iter().enumerate() {
                for sample in [Some(sample), right.get(i)].into_iter().flatten() {
                    level = [level[0].min(*sample), level[1].max(*sample)];
                }
                frames += 1;
                if frames.is_multiple_of(FRAMES as u64) {
                    levels.push(std::mem::take(&mut level));
                }
            }
            wave.iter_mut().for_each(Vec::clear);
        }
        if !frames.is_multiple_of(FRAMES as u64) {
            levels.push(level);
        }
        Overview {
            levels,
            seconds: frames as f64 / f64::from(self.info.file_rate.max(1)),
            loudness: loudness.map(|loudness| loudness.read()),
        }
    }

    /// Decode the whole file. `looping` resamples it as the endless wave it
    /// will be played as, so its seam is as smooth as the file's.
    pub fn read_all(mut self, looping: bool) -> Result<Clip, String> {
        let mut wave: [Vec<f32>; 2] = Default::default();
        while self.read(&mut wave) {}
        let channels = self.info.channels.max(1);
        let frames = wave[0].len();
        if frames == 0 {
            return Err("the file holds no samples".to_owned());
        }
        if self.info.file_rate != RATE {
            let whole = at_mixer_rate(frames as u64, self.info.file_rate).max(1) as usize;
            for channel in &mut wave[..channels] {
                *channel = resample(channel, whole, self.info.file_rate, looping);
            }
        }
        let slices: Vec<&[f32]> = wave[..channels].iter().map(Vec::as_slice).collect();
        Ok(Clip::new(&slices))
    }
}

fn at_mixer_rate(frames: u64, file_rate: u32) -> u64 {
    (frames as f64 * f64::from(RATE) / f64::from(file_rate.max(1))).round() as u64
}

/// `wave` as `whole` frames. A loop's rate is bent by less than a frame so
/// that it is exactly `whole` frames round, and it is resampled with its own
/// end before it and its own start after it.
fn resample(wave: &[f32], whole: usize, file_rate: u32, looping: bool) -> Vec<f32> {
    let in_rate = if looping {
        f64::from(RATE) * wave.len() as f64 / whole as f64
    } else {
        f64::from(file_rate)
    };
    let mut resampler = PolyphaseResampler::new(1, in_rate, f64::from(RATE));
    let margin = resampler.taps();
    // Whole turns of the loop before it, so the first frame kept is its start.
    let turns = if looping {
        margin.div_ceil(wave.len())
    } else {
        0
    };
    let input: Vec<f32> = if looping {
        let count = (turns + 1) * wave.len() + margin;
        wave.iter().copied().cycle().take(count).collect()
    } else {
        let silence = std::iter::repeat_n(0.0, margin);
        wave.iter().copied().chain(silence).collect()
    };
    let mut out = vec![0.0; (turns + 1) * whole];
    resampler.process(&[&input], &mut [&mut out]);
    out.split_off(turns * whole)
}

/// A sound file played from any frame on and, when it loops, without end, at
/// the mixer's rate.
pub(crate) struct Playback {
    reader: SoundReader,
    looping: bool,
    resampler: Option<PolyphaseResampler>,
    /// Decoded frames not yet given out, from `used` on.
    wave: [Vec<f32>; 2],
    used: usize,
    ended: bool,
    /// File frames read since the loop's start or the seek, and where that
    /// was: the file's length, found when it does not say.
    read: u64,
}

impl Playback {
    pub(crate) fn new(reader: SoundReader, looping: bool) -> Self {
        Self {
            resampler: None,
            reader,
            looping,
            wave: Default::default(),
            used: 0,
            ended: false,
            read: 0,
        }
    }

    pub(crate) fn channels(&self) -> usize {
        self.reader.info.channels.max(1)
    }

    /// Continue from frame `frame` of the playback; a loop's later turns
    /// count on from its first.
    pub(crate) fn seek(&mut self, frame: u64) -> Result<(), String> {
        let rate = f64::from(self.reader.info.file_rate) / f64::from(RATE);
        let mut at = (frame as f64 * rate) as u64;
        match self.reader.file_frames {
            Some(length) if self.looping && length > 0 => at %= length,
            Some(length) if at >= length => {
                self.ended = true;
                return Ok(());
            }
            _ => {}
        }
        self.reader.seek(at)?;
        self.resampler = None;
        for channel in &mut self.wave {
            channel.clear();
        }
        self.used = 0;
        self.ended = false;
        self.read = at;
        Ok(())
    }

    /// Fill `out` (one slice per channel, of equal length) with the next
    /// frames and return how many there were: fewer only at the end.
    pub(crate) fn fill(&mut self, out: &mut [&mut [f32]]) -> usize {
        let count = out.iter().map(|o| o.len()).min().unwrap_or(0);
        let mut done = 0;
        while done < count {
            let channels = self.channels().min(out.len());
            let mut parts: Vec<&mut [f32]> = out.iter_mut().map(|o| &mut o[done..]).collect();
            if self.reader.info.file_rate == RATE {
                let run = (self.wave[0].len() - self.used).min(count - done);
                for (part, wave) in parts.iter_mut().zip(&self.wave[..channels]) {
                    part[..run].copy_from_slice(&wave[self.used..self.used + run]);
                }
                self.used += run;
                done += run;
            } else {
                let resampler = self.resampler.get_or_insert_with(|| {
                    let rate = f64::from(self.reader.info.file_rate);
                    PolyphaseResampler::new(channels, rate, f64::from(RATE))
                });
                let input: Vec<&[f32]> = self.wave[..channels]
                    .iter()
                    .map(|wave| &wave[self.used..])
                    .collect();
                let step = resampler.process(&input, &mut parts);
                self.used += step.consumed;
                done += step.produced;
            }
            if done < count && !self.more() {
                break;
            }
        }
        done
    }

    /// Decode a piece more. `false` when nothing is left.
    fn more(&mut self) -> bool {
        if self.ended {
            return false;
        }
        for channel in &mut self.wave {
            channel.drain(..self.used.min(channel.len()));
        }
        self.used = 0;
        let before = self.wave[0].len();
        if self.reader.read(&mut self.wave) {
            self.read += (self.wave[0].len() - before) as u64;
            return true;
        }
        self.reader.file_frames = self.reader.file_frames.or(Some(self.read));
        // An empty file would loop here for ever.
        if self.looping && self.read > 0 && self.reader.seek(0).is_ok() {
            self.read = 0;
            return true;
        }
        self.ended = true;
        // What the resampler still looks ahead for.
        if let Some(resampler) = &self.resampler {
            let tail = resampler.lookahead_frames() + 1;
            let channels = self.channels();
            for channel in &mut self.wave[..channels] {
                channel.resize(channel.len() + tail, 0.0);
            }
            return true;
        }
        false
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Cursor;

    use super::*;

    /// A 16-bit WAV file.
    pub(crate) fn wav(rate: u32, channels: u16, samples: &[f32]) -> Vec<u8> {
        let bytes = samples.len() as u32 * 2;
        let mut file = Vec::new();
        file.extend(b"RIFF");
        file.extend((36 + bytes).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16u32.to_le_bytes());
        file.extend(1u16.to_le_bytes());
        file.extend(channels.to_le_bytes());
        file.extend(rate.to_le_bytes());
        file.extend((rate * u32::from(channels) * 2).to_le_bytes());
        file.extend((channels * 2).to_le_bytes());
        file.extend(16u16.to_le_bytes());
        file.extend(b"data");
        file.extend(bytes.to_le_bytes());
        for sample in samples {
            file.extend(((sample * 32768.0).round() as i16).to_le_bytes());
        }
        file
    }

    pub(crate) fn tone(rate: u32, hertz: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| {
                0.5 * (std::f64::consts::TAU * f64::from(hertz) * i as f64 / f64::from(rate)).sin()
                    as f32
            })
            .collect()
    }

    fn open(file: Vec<u8>) -> SoundReader {
        SoundReader::open(Cursor::new(file), Some("wav")).unwrap()
    }

    fn samples(clip: &Clip) -> Vec<f32> {
        let (mut left, mut right) = (vec![0.0; clip.frames()], vec![0.0; clip.frames()]);
        clip.read(0, false, &mut left, &mut right);
        left
    }

    fn worst(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b).fold(0.0, |w, (a, b)| w.max((a - b).abs()))
    }

    #[test]
    fn a_file_at_another_rate_keeps_its_length_and_pitch() {
        let clip = open(wav(44_100, 1, &tone(44_100, 1000.0, 44_100)))
            .read_all(true)
            .unwrap();
        assert_eq!(clip.frames(), 48_000);
        // 1 kHz fits the second exactly, so the loop has no seam either.
        assert!(worst(&samples(&clip), &tone(48_000, 1000.0, 48_000)) < 2.0e-4);
    }

    #[test]
    fn a_loop_played_in_pieces_is_the_whole_loop_again_and_again() {
        for rate in [44_100, 48_000] {
            let mut playback = Playback::new(
                open(wav(rate, 1, &tone(rate, 1000.0, rate as usize / 10))),
                true,
            );
            let mut heard = Vec::new();
            for size in [100, 5000, 1, 7000, 3000].into_iter().cycle().take(20) {
                let mut piece = vec![0.0; size];
                assert_eq!(playback.fill(&mut [&mut piece]), size);
                heard.extend(piece);
            }
            // The first frames of a resampled stream have silence before them.
            let want = tone(48_000, 1000.0, heard.len());
            assert!(worst(&heard[200..], &want[200..]) < 3.0e-4, "{rate}");
        }
    }

    #[test]
    fn a_seek_continues_where_the_playback_would_have_been() {
        for (rate, looping) in [(44_100, true), (48_000, true), (48_000, false)] {
            let file = wav(rate, 1, &tone(rate, 1000.0, rate as usize));
            let mut playback = Playback::new(open(file), looping);
            let at = if looping { 48_000 * 3 + 12_000 } else { 12_000 };
            playback.seek(at).unwrap();
            let mut piece = vec![0.0; 1000];
            playback.fill(&mut [&mut piece]);
            let want = tone(48_000, 1000.0, 1000);
            assert!(worst(&piece[200..], &want[200..]) < 0.02, "{rate}");
        }
    }

    #[test]
    fn a_one_shot_ends_after_its_last_frame() {
        for rate in [24_000, 48_000] {
            let mut playback =
                Playback::new(open(wav(rate, 2, &vec![0.25; rate as usize / 5])), false);
            assert_eq!(playback.channels(), 2);
            let (mut left, mut right) = (vec![0.0; 10_000], vec![0.0; 10_000]);
            let frames = playback.fill(&mut [&mut left, &mut right]);
            assert!((4800..=4802).contains(&frames), "{rate}: {frames}");
            assert_eq!(playback.fill(&mut [&mut left, &mut right]), 0);
        }
    }

    #[test]
    fn six_channels_are_mixed_down_to_two() {
        // Front left, front right, centre, bass, back left, back right.
        let frame = [0.1, 0.2, 0.1, 0.9, 0.0, 0.0];
        let clip = open(wav(48_000, 6, &frame.repeat(100)))
            .read_all(false)
            .unwrap();
        assert_eq!(clip.channels(), 2);
        let (mut left, mut right) = ([0.0], [0.0]);
        clip.read(50, false, &mut left, &mut right);
        let centre = 0.1 * std::f32::consts::FRAC_1_SQRT_2;
        assert!((left[0] - 0.1 - centre).abs() < 1e-3, "{left:?}");
        assert!((right[0] - 0.2 - centre).abs() < 1e-3, "{right:?}");
    }

    #[test]
    fn an_overview_shows_where_a_sound_is_loud() {
        let mut wave = vec![0.0; 24_000];
        wave[12_000..18_000].fill(0.5);
        wave[18_000..].fill(-0.25);
        let file = wav(24_000, 1, &wave);
        let overview = SoundReader::open(Cursor::new(file), Some("wav"))
            .unwrap()
            .overview();
        assert_eq!(overview.seconds, 1.0);
        let columns: Vec<_> = overview.columns(8).collect();
        assert_eq!(columns[1], [0.0, 0.0]);
        assert!((columns[5][1] - 0.5).abs() < 1e-3 && columns[5][0] == 0.0);
        assert!((columns[7][0] + 0.25).abs() < 1e-3);
        // More columns than there are levels, and none at all.
        assert_eq!(overview.columns(1000).count(), 1000);
        assert_eq!(Overview::default().columns(3).last(), Some([0.0, 0.0]));
    }

    #[test]
    fn what_is_no_sound_file_is_an_error() {
        assert!(SoundReader::open(Cursor::new(b"not a sound".to_vec()), None).is_err());
        assert!(open(wav(48_000, 1, &[])).read_all(false).is_err());
    }
}
