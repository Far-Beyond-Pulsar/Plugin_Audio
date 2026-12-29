use std::sync::Arc;
use std::time::{Duration, Instant};

use pulsar_scenedb::World;
use pulsar_timeline::{ClipKey, ClipSample, EvalMode, Peak, TimelineDriver};
use quasar_audio::{RATE, VoiceControl};

use super::*;
use crate::engine::tests::{file, tone, until};

const KEY: ClipKey = ClipKey { player: 1, clip: 1 };

/// A world whose clips the test hears, with a clock of its own.
struct Editor {
    world: World,
    now: Instant,
    asset: String,
    /// Kept for the file.
    _dir: tempfile::TempDir,
}

impl Editor {
    fn new(seconds: f32) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "clip.wav", seconds);
        Self {
            world: World::new(),
            now: Instant::now(),
            asset,
            _dir: dir,
        }
    }

    fn sample(&mut self, local_time: f64, rate: f32, mode: EvalMode) {
        let sample = ClipSample {
            key: KEY,
            object: None,
            asset: &self.asset,
            local_time,
            weight: 1.0,
            rate,
            mode,
        };
        AudioTimeline::evaluate_at(&self.world, &[sample], self.now, Listening::Caller);
    }

    fn play(&mut self, local_time: f64) {
        self.sample(local_time, 1.0, EvalMode::Playing);
    }

    fn scrub(&mut self, local_time: f64) {
        self.sample(local_time, 1.0, EvalMode::Scrubbing);
    }

    fn voice(&self) -> Option<Arc<VoiceControl>> {
        let clips = self.world.extension::<Clips>();
        let state = lock(&clips);
        state.preview.as_ref()?.voices.control(KEY)
    }

    /// Mix `seconds` and let as much time pass.
    fn hear(&mut self, seconds: f64) -> f32 {
        let clips = self.world.extension::<Clips>();
        let state = lock(&clips);
        let mut out = vec![[0.0; 2]; (seconds * f64::from(RATE)) as usize];
        if let Some(preview) = &state.preview {
            preview.engine.render(&mut out);
        }
        self.now += Duration::from_secs_f64(seconds);
        out.iter()
            .fold(0.0, |loudest, frame| frame[0].abs().max(loudest))
    }

    /// Sample at `local_time` until the file is read and a voice plays it.
    fn begin(&mut self, local_time: f64) -> Arc<VoiceControl> {
        until("the clip has a voice", || {
            self.play(local_time);
            self.voice().is_some()
        });
        self.voice().unwrap()
    }
}

#[test]
fn a_clip_starts_where_it_is_sampled() {
    let mut editor = Editor::new(3.0);
    let voice = editor.begin(1.5);
    assert!(editor.hear(0.1) > 0.1);
    assert!((voice.seconds() - 1.6).abs() < 0.02, "{}", voice.seconds());
}

#[test]
fn a_voice_that_is_a_little_off_is_bent_not_restarted() {
    let mut editor = Editor::new(3.0);
    let voice = editor.begin(0.0);
    editor.hear(0.5);
    // The timeline is 40 ms behind what was heard: the voice slows.
    editor.play(0.46);
    assert!(Arc::ptr_eq(&voice, &editor.voice().unwrap()));
    assert!((voice.pitch() - 0.98).abs() < 1e-4, "{}", voice.pitch());
    editor.hear(0.1);
    editor.play(voice.seconds());
    assert_eq!(voice.pitch(), 1.0);
}

#[test]
fn a_seek_or_a_large_difference_starts_again_from_there() {
    let mut editor = Editor::new(3.0);
    let first = editor.begin(0.0);
    editor.hear(0.2);
    editor.play(2.0);
    let second = editor.voice().unwrap();
    assert!(first.is_stopping() && !Arc::ptr_eq(&first, &second));
    editor.hear(0.05);
    assert!((second.seconds() - 2.05).abs() < 0.02);
    // Backwards too.
    editor.play(0.5);
    let third = editor.voice().unwrap();
    assert!(second.is_stopping() && !Arc::ptr_eq(&second, &third));
    // The timeline stands a while the voice goes on: nothing at first, then a
    // new voice.
    for _ in 0..3 {
        editor.hear(0.1);
        editor.play(0.5);
    }
    assert!(Arc::ptr_eq(&third, &editor.voice().unwrap()));
    for _ in 0..3 {
        editor.hear(0.1);
        editor.play(0.5);
    }
    assert!(third.is_stopping() && !Arc::ptr_eq(&third, &editor.voice().unwrap()));
}

#[test]
fn a_held_clip_is_silent_and_goes_on_where_it_is_held() {
    let mut editor = Editor::new(3.0);
    let voice = editor.begin(1.0);
    editor.hear(0.1);
    editor.sample(1.1, 0.0, EvalMode::Playing);
    assert!(voice.is_stopping() && editor.voice().is_none());
    editor.hear(0.1);
    assert!(editor.hear(0.1) < 1e-3);
    editor.play(1.1);
    let again = editor.voice().unwrap();
    editor.hear(0.05);
    assert!((again.seconds() - 1.15).abs() < 0.02);
}

#[test]
fn scrubbing_is_heard_as_short_grains() {
    let mut editor = Editor::new(3.0);
    until("a grain", || {
        editor.scrub(1.0);
        editor.voice().is_some()
    });
    let grain = editor.voice().unwrap();
    assert!(editor.hear(0.05) > 0.1);
    editor.hear(0.1);
    assert!(grain.is_finished(), "it ends by itself");
    assert!(
        (grain.seconds() - 1.0 - 0.07).abs() < 0.02,
        "{}",
        grain.seconds()
    );
    // The hand is still: no more. It moves back: the next one.
    editor.scrub(1.0);
    assert!(Arc::ptr_eq(&grain, &editor.voice().unwrap()));
    editor.scrub(0.5);
    let next = editor.voice().unwrap();
    assert!(!Arc::ptr_eq(&grain, &next));
    // Not faster than grains can be told apart.
    editor.scrub(0.6);
    assert!(Arc::ptr_eq(&next, &editor.voice().unwrap()));
    // Backwards in real time is grains too.
    editor.hear(0.1);
    editor.sample(0.4, -1.0, EvalMode::Playing);
    assert!(!Arc::ptr_eq(&next, &editor.voice().unwrap()));
}

#[test]
fn baking_and_what_was_released_are_silent() {
    let mut editor = Editor::new(3.0);
    editor.sample(0.5, 1.0, EvalMode::Baking);
    assert!(lock(&editor.world.extension::<Clips>()).preview.is_none());
    let voice = editor.begin(0.0);
    editor.hear(0.1);
    AudioTimeline::release_at(&editor.world, &[KEY], editor.now, Listening::Caller);
    assert!(voice.is_stopping() && editor.voice().is_none());
    // Past its end a clip has nothing to play.
    editor.play(3.5);
    assert!(editor.voice().is_none());
}

#[test]
fn a_played_world_hands_its_clips_to_its_session() {
    let mut editor = Editor::new(3.0);
    editor.begin(0.0);
    assert!(host(&editor.world), "there is a clip");
    assert!(editor.voice().is_none(), "the preview is gone");
    let engine = AudioEngine::start(Listening::Caller);
    let (mut voices, mut mixing) = (Voices::default(), Mixing::new());
    let config = AudioConfig::default();
    until("the session plays it", || {
        editor.play(0.0);
        play(
            &editor.world,
            &mut voices,
            &engine,
            None,
            &config,
            &mut mixing,
            Instant::now(),
        );
        voices.control(KEY).is_some()
    });
    level_ended(&editor.world);
    play(
        &editor.world,
        &mut voices,
        &engine,
        None,
        &config,
        &mut mixing,
        Instant::now(),
    );
    assert!(voices.control(KEY).is_none());
    // The session stopped ticking: the world is the editor's again.
    editor.now = Instant::now() + HOSTED;
    editor.begin(0.0);
}

#[test]
fn a_clip_has_a_length_and_a_shape_once_read() {
    let dir = tempfile::tempdir().unwrap();
    // Silent for its first half.
    let asset = file(dir.path(), "half.wav", 2.0, 1, |_, frame| {
        if frame < RATE { 0.0 } else { 0.5 }
    });
    let mut peaks = vec![Peak::default()];
    until("its shape", || DRIVER.peaks(&asset, 4, &mut peaks));
    assert_eq!(DRIVER.length(&asset), Some(2.0));
    assert!(DRIVER.ready(&asset));
    let highest: Vec<f32> = peaks.iter().map(|peak| peak.max).collect();
    assert_eq!(peaks.len(), 4);
    assert!(highest[0] == 0.0 && highest[3] > 0.4, "{highest:?}");
    assert!(file_changed(std::path::Path::new(&asset)));
    let missing = dir
        .path()
        .join("missing.wav")
        .to_string_lossy()
        .into_owned();
    assert!(!DRIVER.peaks(&missing, 4, &mut peaks));
    assert!(peaks.is_empty() && !DRIVER.ready(&missing));
}
