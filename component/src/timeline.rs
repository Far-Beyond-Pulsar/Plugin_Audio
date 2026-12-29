//! Sound on a sequence's audio tracks: the plugin's `pulsar_timeline` driver.
//!
//! A sample says where in a file a clip is. The driver keeps what every live
//! clip was last sampled with beside the world, and one of two hosts makes it
//! heard (`voices`):
//!
//! - In a **played** world the session's audio does, once a tick: the clips
//!   go through the project's mixer, pause with the game, and one on an
//!   object comes from where that object is (with the bus and the distances of
//!   its Audio Source component, if it has one). What is between it and the
//!   listener is not heard of it.
//! - In a world that is **not played** (the editor, scrubbing a sequence) the
//!   driver has an engine of its own, centred and at full volume. It holds
//!   every sound by itself once the samples stop coming.
//!
//! The mixer can not move a playing voice or play it backwards. A seek is a
//! new voice from there; dragging the playhead, going backwards and faster
//! than [`quasar_audio::voice::PITCH`] are heard as short grains. While a
//! clip only runs, its voice is compared with the timeline on every sample:
//! a small difference is taken up by bending the pitch a little, a large one
//! by starting again.

mod shapes;
#[cfg(test)]
mod tests;
mod voices;

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use pulsar_scenedb::{Entity, World};
use pulsar_timeline::{ClipKey, ClipSample, EvalMode, Peak, TimelineDriver};
use pulsar_world_registry::ViewPose;

use crate::asset::Asset;
use crate::component::{AudioSourceComponent, position_of};
use crate::engine::{AudioEngine, Listening};
use crate::mixer;
use crate::mixing::Mixing;
use crate::settings::AudioConfig;
use crate::spatial::placed;
use crate::system::sane;

pub use shapes::file_changed;
pub(crate) use voices::Voices;
use voices::{Manner, manner};

/// How long after its last tick a session is still taken to play a world. A
/// world outlives its session where the editor plays the level it edits.
const HOSTED: Duration = Duration::from_secs(2);

/// What a saved sequence calls an audio track's driver.
pub const NAME: &str = "audio";
/// The files a clip can be: those that can be played from any place in them.
pub const EXTENSIONS: &[&str] = &["wav", "ogg", "mp3", "flac"];

/// The driver the plugin's root registers.
pub static DRIVER: AudioTimeline = AudioTimeline;

pub struct AudioTimeline;

/// A live clip, as it was last sampled.
struct Clip {
    asset: Asset,
    object: Option<Entity>,
    local_time: f64,
    weight: f32,
    rate: f32,
    /// The factor game time runs at, which `rate` is in seconds of.
    pace: f32,
    mode: EvalMode,
    /// Which update it was: a voice is compared with the timeline once a
    /// sample.
    stamp: u64,
}

/// The engine of a world that no session plays.
struct Preview {
    engine: AudioEngine,
    voices: Voices,
}

#[derive(Default)]
struct State {
    clips: HashMap<ClipKey, Clip>,
    stamp: u64,
    /// When a session that plays this world, and so its clips, last ticked.
    hosted: Option<Instant>,
    preview: Option<Preview>,
    /// A movie captures the sound: the session hosts the clips however long a
    /// frame takes, and baked clips are heard (into the file).
    captured: bool,
}

impl State {
    fn is_hosted(&self, now: Instant) -> bool {
        self.captured
            || self
                .hosted
                .is_some_and(|at| now.saturating_duration_since(at) < HOSTED)
    }

    /// Make the clips heard by the driver's own engine.
    fn preview(&mut self, world: &World, now: Instant, listening: Listening) {
        let audible = self
            .clips
            .values()
            .any(|clip| manner(clip) != Manner::Silent);
        if self.preview.is_none() && !audible {
            return;
        }
        let preview = self.preview.get_or_insert_with(|| Preview {
            engine: AudioEngine::start(listening),
            voices: Voices::default(),
        });
        preview.engine.tick();
        let config = AudioConfig::default();
        preview
            .voices
            .sync(&preview.engine, &self.clips, now, |clip| {
                (heard(world, clip, None, &config).0, 0)
            });
    }
}

/// Kept with the world ([`World::extension`]).
#[derive(Default)]
struct Clips(Mutex<State>);

fn lock(clips: &Clips) -> MutexGuard<'_, State> {
    clips.0.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How a clip is heard, and on which bus.
fn heard(
    world: &World,
    clip: &Clip,
    listener: Option<&ViewPose>,
    config: &AudioConfig,
) -> (quasar_audio::Placed, String) {
    let weight = if clip.weight.is_finite() {
        clip.weight.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let Some(object) = clip.object.filter(|object| world.is_alive(*object)) else {
        let centred = quasar_audio::Placed::centred(weight);
        return (centred, mixer::EFFECTS.to_owned());
    };
    let sources = pulsar_scene_model::attachments::enabled_components_of::<AudioSourceComponent>(
        world, object,
    );
    let fallback;
    let source = match sources.first() {
        Some((_, source)) => *source,
        None => {
            fallback = AudioSourceComponent::default();
            &fallback
        }
    };
    let (min, max) = (source.min_distance, source.max_distance);
    let at = position_of(world, object);
    let placed = placed(listener, at, weight, min, max, config);
    (sane(placed), source.bus.0.clone())
}

/// A session plays `world`: its clips are heard through it ([`play`]), for as
/// long as it says so each tick. Whether there are any.
pub(crate) fn host(world: &World) -> bool {
    let clips = world.extension::<Clips>();
    let mut state = lock(&clips);
    state.hosted = Some(Instant::now());
    state.preview = None;
    !state.clips.is_empty()
}

/// A movie captures the sound of `world` ([`crate::capture`]).
pub(crate) fn capture(world: &World) {
    lock(&world.extension::<Clips>()).captured = true;
}

/// Make the clips of `world` heard through a session's engine, once a tick.
pub(crate) fn play(
    world: &World,
    voices: &mut Voices,
    engine: &AudioEngine,
    listener: Option<&ViewPose>,
    config: &AudioConfig,
    mixing: &mut Mixing,
    now: Instant,
) {
    let clips = world.extension::<Clips>();
    let mut state = lock(&clips);
    let pace = crate::pace::time_scale(world);
    state.clips.values_mut().for_each(|clip| clip.pace = pace);
    voices.sync(engine, &state.clips, now, |clip| {
        let (placed, bus) = heard(world, clip, listener, config);
        (placed, mixing.id(&bus))
    });
}

/// The level ended: its clips are over. A sequence that goes on samples them
/// again.
pub(crate) fn level_ended(world: &World) {
    lock(&world.extension::<Clips>()).clips.clear();
}

impl AudioTimeline {
    fn evaluate_at(world: &World, samples: &[ClipSample<'_>], now: Instant, listening: Listening) {
        let clips = world.extension::<Clips>();
        let mut state = lock(&clips);
        state.stamp += 1;
        let stamp = state.stamp;
        for sample in samples {
            let clip = Clip {
                asset: Asset::File(sample.asset.to_owned()),
                object: sample.object,
                local_time: sample.local_time,
                weight: sample.weight,
                rate: sample.rate,
                pace: 1.0,
                mode: match sample.mode {
                    EvalMode::Baking if state.captured => EvalMode::Playing,
                    mode => mode,
                },
                stamp,
            };
            state.clips.insert(sample.key, clip);
        }
        if !state.is_hosted(now) {
            state.preview(world, now, listening);
        }
    }

    fn release_at(world: &World, keys: &[ClipKey], now: Instant, listening: Listening) {
        let clips = world.extension::<Clips>();
        let mut state = lock(&clips);
        for key in keys {
            state.clips.remove(key);
        }
        if state.preview.is_some() {
            state.preview(world, now, listening);
        }
    }
}

impl TimelineDriver for AudioTimeline {
    fn evaluate(&self, world: &mut World, samples: &[ClipSample<'_>]) {
        Self::evaluate_at(world, samples, Instant::now(), Listening::Device);
    }

    fn release(&self, world: &mut World, keys: &[ClipKey]) {
        Self::release_at(world, keys, Instant::now(), Listening::Device);
    }

    fn length(&self, asset: &str) -> Option<f64> {
        shapes::length(asset)
    }

    /// Once the file is known to be readable. A short sound is then read by
    /// the engine that plays it in a few milliseconds more.
    fn ready(&self, asset: &str) -> bool {
        shapes::length(asset).is_some()
    }

    fn peaks(&self, asset: &str, columns: usize, out: &mut Vec<Peak>) -> bool {
        shapes::peaks(asset, columns, out)
    }
}
