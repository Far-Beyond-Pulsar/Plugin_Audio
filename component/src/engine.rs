//! The audio thread: a registered engine service that owns the output device,
//! reads and decodes sound files, and hands voices to the mixer.
//!
//! The game thread only sends commands and writes each voice's atomics, so a
//! slow disk or a long decode never stalls a tick. The mixing itself runs on
//! the device's own callback thread (`rodio`), which pulls [`Voice`]s.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use editor_task_queue::{ServiceDescription, ServiceHandle, TaskContext, ThreadRole};
use rodio::Source;

use crate::voice::{Clip, Voice, VoiceControl};

/// A sound to start.
pub struct PlayCommand {
    /// The authored reference: project-relative, or absolute.
    pub asset: String,
    pub control: Arc<VoiceControl>,
    pub looping: bool,
    pub pitch: f32,
    pub fade_seconds: f32,
}

enum Command {
    Play(PlayCommand),
    Shutdown,
}

/// How long the game may go without a tick before every voice is held: a
/// paused or stalled game must not keep playing.
const HOLD_AFTER: Duration = Duration::from_millis(500);

#[derive(Default)]
struct Shared {
    /// Voices output silence and keep their place while set.
    held: Arc<AtomicBool>,
    /// Milliseconds since the engine started at the game's last tick.
    last_tick: AtomicU64,
    /// Decoded sounds are kept up to this many bytes (`set_clip_budget`).
    clip_budget: AtomicUsize,
}

/// A handle to the audio thread. Dropping it stops every sound and joins.
pub struct AudioEngine {
    commands: Sender<Command>,
    shared: Arc<Shared>,
    started: Instant,
    thread: Option<ServiceHandle<()>>,
}

impl AudioEngine {
    /// Start the audio thread. With `audible` false (a headless run) no
    /// device is opened: sounds are still loaded, and end at once.
    pub fn start(audible: bool) -> Self {
        let (commands, inbox) = channel();
        let shared = Arc::new(Shared::default());
        shared.clip_budget.store(
            crate::settings::AudioConfig::default().clip_cache_bytes,
            Ordering::Relaxed,
        );
        let worker = Arc::clone(&shared);
        let started = Instant::now();
        let thread = editor_task_queue::spawn_service(
            ServiceDescription::new("Audio", "audio", "Pulsar-Audio", ThreadRole::Service)
                .owner("audio_plugin")
                .heartbeat(Duration::from_secs(5)),
            move |ctx| audio_thread(inbox, worker, started, audible, ctx),
        )
        .map_err(|error| tracing::error!("could not start the audio thread: {error}"))
        .ok();
        Self {
            commands,
            shared,
            started,
            thread,
        }
    }

    pub fn play(&self, command: PlayCommand) {
        let control = Arc::clone(&command.control);
        if self.thread.is_none() || self.commands.send(Command::Play(command)).is_err() {
            control.finish();
        }
    }

    /// Keep decoded sounds up to `bytes`; sounds no voice plays are dropped
    /// first.
    pub fn set_clip_budget(&self, bytes: usize) {
        self.shared.clip_budget.store(bytes, Ordering::Relaxed);
    }

    /// The game ticked: voices keep playing.
    pub fn tick(&self) {
        let now = self.started.elapsed().as_millis() as u64;
        self.shared.last_tick.store(now, Ordering::Relaxed);
        self.shared.held.store(false, Ordering::Relaxed);
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn audio_thread(
    inbox: Receiver<Command>,
    shared: Arc<Shared>,
    started: Instant,
    audible: bool,
    ctx: &TaskContext,
) {
    profiling::set_thread_name("Pulsar-Audio");
    ctx.set_phase("Playing");
    // The stream is created and dropped on this thread: it is not `Send`
    // everywhere.
    let stream = audible
        .then(rodio::OutputStreamBuilder::open_default_stream)
        .and_then(|opened| match opened {
            Ok(mut stream) => {
                stream.log_on_drop(false);
                tracing::info!("audio: output device open");
                Some(stream)
            }
            Err(error) => {
                tracing::warn!("audio: no output device, sounds are silent: {error}");
                None
            }
        });
    let mut clips: HashMap<String, Option<Arc<Clip>>> = HashMap::new();
    loop {
        ctx.set_idle(true);
        let command = inbox.recv_timeout(Duration::from_millis(100));
        ctx.set_idle(false);
        ctx.heartbeat();
        let silence = started.elapsed().saturating_sub(Duration::from_millis(
            shared.last_tick.load(Ordering::Relaxed),
        ));
        if silence > HOLD_AFTER {
            shared.held.store(true, Ordering::Relaxed);
        }
        match command {
            Ok(Command::Play(play)) => {
                profiling::profile_scope!("Audio::Play");
                let clip = clips
                    .entry(play.asset.clone())
                    .or_insert_with(|| load(&play.asset).map(Arc::new))
                    .clone();
                match (clip, stream.as_ref()) {
                    (Some(clip), Some(stream)) => {
                        tracing::info!(
                            "audio: playing {} ({:.1} s{})",
                            play.asset,
                            clip.frames() as f32 / clip.sample_rate.max(1) as f32,
                            if play.looping { ", looping" } else { "" }
                        );
                        stream.mixer().add(Voice::new(
                            clip,
                            play.control,
                            Arc::clone(&shared.held),
                            play.looping,
                            play.pitch,
                            play.fade_seconds,
                        ));
                    }
                    _ => play.control.finish(),
                }
                trim(&mut clips, shared.clip_budget.load(Ordering::Relaxed));
            }
            Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if ctx.is_cancelled() {
            break;
        }
    }
}

/// Drop decoded sounds nothing is playing while the cache is over `budget`.
fn trim(clips: &mut HashMap<String, Option<Arc<Clip>>>, budget: usize) {
    let mut held: usize = clips.values().flatten().map(|clip| clip.bytes()).sum();
    if held <= budget {
        return;
    }
    clips.retain(|_, clip| match clip {
        Some(clip) if held > budget && Arc::strong_count(clip) == 1 => {
            held -= clip.bytes();
            false
        }
        _ => true,
    });
}

/// The file an authored reference names.
fn resolve(asset: &str) -> PathBuf {
    let path = Path::new(asset);
    if path.is_absolute() {
        return path.to_path_buf();
    }
    match engine_state::get_project_path() {
        Some(project) => Path::new(&project).join(path),
        None => path.to_path_buf(),
    }
}

/// Read and decode a whole sound. A failure is logged once (the cache keeps
/// the miss).
fn load(asset: &str) -> Option<Clip> {
    profiling::profile_scope!("Audio::Decode");
    let path = resolve(asset);
    let bytes = match engine_fs::virtual_fs::read_file(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!("audio: cannot read '{}': {error}", path.display());
            return None;
        }
    };
    decode(bytes)
        .map_err(|error| tracing::warn!("audio: cannot decode '{}': {error}", path.display()))
        .ok()
}

/// Decode a WAV, Ogg Vorbis, MP3 or FLAC file held in memory.
pub fn decode(bytes: Vec<u8>) -> Result<Clip, String> {
    let decoder =
        rodio::Decoder::try_from(Cursor::new(bytes)).map_err(|error| error.to_string())?;
    let channels = decoder.channels();
    let sample_rate = decoder.sample_rate();
    let samples: Vec<f32> = decoder.collect();
    if samples.is_empty() {
        return Err("the file holds no samples".to_owned());
    }
    Ok(Clip {
        samples,
        channels,
        sample_rate,
    })
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[test]
    fn the_cache_drops_idle_sounds_over_its_budget_and_keeps_playing_ones() {
        let clip = || {
            Some(Arc::new(Clip {
                samples: vec![0.0; 1000],
                channels: 1,
                sample_rate: 48_000,
            }))
        };
        let playing = clip();
        let mut clips = HashMap::from([
            ("idle".to_owned(), clip()),
            ("playing".to_owned(), playing.clone()),
        ]);
        trim(&mut clips, usize::MAX);
        assert_eq!(clips.len(), 2);
        trim(&mut clips, 0);
        assert_eq!(clips.keys().collect::<Vec<_>>(), ["playing"]);
    }
}
