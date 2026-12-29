//! The sound of a movie (`pulsar_movie::sound`): the session mixes through an
//! engine that opens no device, up to the time the render process says, and
//! the mix waits here to be taken.
//!
//! Each tick first mixes what is playing up to the movie's time and then
//! takes the tick's requests and clips, so a sound starts at the sample of
//! the moment it was asked at. Nothing is read from a wall clock: the session
//! is told how much time was mixed, and every sound is read before it is
//! mixed.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use pulsar_movie::sound::{frame_at, Listener, MovieSound, SAMPLE_RATE};
use pulsar_scenedb::World;
use pulsar_world_registry::ViewPose;

use crate::engine::AudioEngine;

/// How long the reading of one sound may hold a render up.
const LOAD_WAIT: Duration = Duration::from_secs(120);

#[derive(Default)]
struct State {
    on: bool,
    /// Frames asked for, and mixed.
    target: u64,
    mixed: u64,
    out: Vec<[f32; 2]>,
    listener: Option<ViewPose>,
    /// What the movie's time 0 stands for, for what counts in instants.
    epoch: Option<Instant>,
}

/// Kept with the world ([`World::extension`]).
#[derive(Default)]
pub(crate) struct Capture(Mutex<State>);

impl Capture {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What one tick of a captured world is to mix.
#[derive(Clone, Copy)]
pub(crate) struct Step {
    pub frames: u64,
    pub listener: Option<ViewPose>,
    /// The movie's time as an instant.
    pub now: Instant,
}

impl Step {
    pub fn seconds(&self) -> f32 {
        self.frames as f32 / SAMPLE_RATE as f32
    }
}

/// This tick's step, when `world`'s sound is captured.
pub(crate) fn step(world: &World) -> Option<Step> {
    let capture = world.extension::<Capture>();
    let state = capture.lock();
    state.on.then(|| Step {
        frames: state.target.saturating_sub(state.mixed),
        listener: state.listener,
        now: *state.epoch.as_ref().unwrap_or(&Instant::now())
            + Duration::from_secs_f64(state.target as f64 / f64::from(SAMPLE_RATE)),
    })
}

/// Mix `step` through `engine` and keep it.
pub(crate) fn mix(world: &World, engine: &AudioEngine, step: Step) {
    if let Err(error) = engine.wait_loaded(LOAD_WAIT) {
        tracing::warn!("audio: the movie's mix goes on without: {error}");
    }
    let mut frames = vec![[0.0; 2]; step.frames as usize];
    // After the wait: an engine that was not ticked for a while holds.
    engine.tick();
    engine.render(&mut frames);
    let capture = world.extension::<Capture>();
    let mut state = capture.lock();
    state.mixed += step.frames;
    state.out.append(&mut frames);
}

/// The plugin's [`MovieSound`].
#[derive(Default)]
pub struct MovieAudio;

impl MovieAudio {
    pub fn create() -> Box<dyn MovieSound> {
        Box::new(Self)
    }
}

impl MovieSound for MovieAudio {
    fn prepare(&mut self, world: &mut World) {
        crate::timeline::capture(world);
        let capture = world.extension::<Capture>();
        let mut state = capture.lock();
        *state = State {
            on: true,
            epoch: Some(Instant::now()),
            ..State::default()
        };
    }

    fn advance_to(&mut self, world: &mut World, time: f64, listener: Option<Listener>) {
        let capture = world.extension::<Capture>();
        let mut state = capture.lock();
        state.target = state.target.max(frame_at(time));
        state.listener = listener.map(|listener| ViewPose {
            position: listener.position,
            forward: listener.forward,
            up: listener.up,
        });
    }

    fn take(&mut self, world: &mut World, out: &mut Vec<[f32; 2]>) {
        let capture = world.extension::<Capture>();
        let mut state = capture.lock();
        // A level with nothing to hear runs no audio session: silence.
        let silent = state.target.saturating_sub(state.mixed);
        let mixed = state.out.len() + silent as usize;
        state.mixed += silent;
        state.out.resize(mixed, [0.0; 2]);
        out.append(&mut state.out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mix_is_as_long_as_the_movie_s_time() {
        let mut world = World::new();
        let mut sound = MovieAudio;
        sound.prepare(&mut world);
        sound.advance_to(&mut world, 0.5, None);
        let first = step(&world).expect("captured");
        assert_eq!(first.frames, u64::from(SAMPLE_RATE) / 2);
        let engine = AudioEngine::offline();
        mix(&world, &engine, first);
        let mut out = Vec::new();
        sound.take(&mut world, &mut out);
        assert_eq!(out.len(), 24_000);
        assert_eq!(step(&world).map(|step| step.frames), Some(0));
        // No session ran: the time passes silently.
        sound.advance_to(&mut world, 1.0, None);
        sound.take(&mut world, &mut out);
        assert_eq!(out.len(), 48_000);
    }
}
