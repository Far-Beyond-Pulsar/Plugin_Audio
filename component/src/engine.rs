//! The engine's end of the mixer: the output device, and the threads that
//! read and decode sound files.
//!
//! - The game's thread asks for sounds and changes them through their
//!   [`VoiceControl`]. It never waits for a disk, a decoder or a device.
//! - Loader threads read short sounds whole ([`Asset`]), several at once,
//!   and keep them for the next time ([`Sounds`]): a file once, with
//!   all its channels, whatever plays it.
//! - Feeder threads decode long sounds while they play, so a slow read holds
//!   up only its own file. Those that start together from the same place
//!   share one reading ([`Feed`]).
//! - The device thread owns the output. A device that fails or is no longer
//!   the system's default is replaced under the playing sounds; while there
//!   is none, time passes for them all the same.
//!
//! Every thread is a service in the engine's thread registry. Dropping the
//! [`AudioEngine`] silences everything and joins them, except the feeders,
//! which a read that hangs would hold.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, TryLockError, Weak};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use editor_task_queue::{ServiceDescription, ServiceHandle, TaskContext, ThreadRole};
use quasar_audio::{
    BLOCK, Batch, Clip, Desk, Feed, Mixer, MixerHandle, MixerStats, Output, RATE, Sound,
    SoundReader, Stage, Start, StreamFeeder, StreamStep, Voice, VoiceControl, stream,
};
use quasar_dsp::{ChannelOrderSource, ChannelRemap, DeviceChannelOrder, MAX_AUDIO_CHANNELS};
use quasar_dsp::{Speaker, SpeakerId};

use crate::asset::Asset;
use crate::channel_map;
use crate::component::SoundAssetPath;
use crate::cue::{self, Graph, Loading, Read};
use crate::graph::{self, SoundGraph};
use crate::mixer;
use crate::music::{self, Music};
use crate::score::{self, Score};
use crate::settings::{HeardOn, SpeakerSetup};
use crate::worn;

/// Sounds that can play at once, heard or not. Each costs a few hundred
/// bytes and tens of nanoseconds a block while it is not heard.
pub(crate) const MOST_PLAYING: usize = 4096;
/// A sound up to this long is decoded whole; a longer one while it plays.
const WHOLE_SECONDS: f64 = 10.0;
/// How long the game may go without a tick before every sound is held: a
/// stalled game must not keep playing.
const HOLD_AFTER: Duration = Duration::from_millis(500);
/// How often the system's default device is looked at.
const DEVICE_CHECK: Duration = Duration::from_secs(2);
/// The longest wait before trying again to open a device, and so before the
/// first one that is plugged in is heard.
const DEVICE_RETRY: Duration = Duration::from_secs(10);
/// A stream that played this long before failing is opened again at once.
const DEVICE_STEADY: Duration = Duration::from_secs(10);
/// How often streams are looked at: well under what they decode ahead.
const STREAM_CHECK: Duration = Duration::from_millis(15);
/// A service with nothing to do still shows that it is alive.
const IDLE: Duration = Duration::from_secs(1);

/// Who hears the sounds of an [`AudioEngine`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listening {
    /// The system's default output.
    Device,
    /// Whoever calls [`AudioEngine::render`], as fast as they like.
    Caller,
    /// Nobody (a headless run): nothing is decoded, but every sound still
    /// takes its time.
    Nobody,
}

/// A sound to start.
pub struct PlayCommand {
    pub asset: Asset,
    pub control: Arc<VoiceControl>,
    pub start: Start,
    pub after: Option<After>,
}

/// When another voice is somewhere in its sound.
#[derive(Clone)]
pub struct After {
    pub leader: Arc<VoiceControl>,
    /// Seconds into that.
    pub at: f64,
    /// Go on in time with it ([`Voice::along`]), and do not only start there
    /// ([`Voice::after`]).
    pub stays: bool,
}

impl PlayCommand {
    /// Whether both go through the same file alike, so that started together
    /// they can share a reading of it.
    fn is_like(&self, other: &Self) -> bool {
        let same_after = match (&self.after, &other.after) {
            (None, None) => true,
            (Some(one), Some(other)) => {
                Arc::ptr_eq(&one.leader, &other.leader)
                    && (one.at, one.stays) == (other.at, other.stays)
            }
            _ => false,
        };
        self.asset == other.asset
            && same_after
            && self.start.looping == other.start.looping
            && self.start.from == other.start.from
            && self.control.pitch() == other.control.pitch()
    }
}

/// `commands` in groups that are alike.
fn alike(commands: Vec<PlayCommand>) -> Vec<Vec<PlayCommand>> {
    let mut groups: Vec<Vec<PlayCommand>> = Vec::new();
    // By their files: a level may start hundreds at once.
    let mut of_asset: HashMap<Asset, Vec<usize>> = HashMap::new();
    for command in commands {
        let known = of_asset.entry(command.asset.clone()).or_default();
        match known.iter().find(|at| groups[**at][0].is_like(&command)) {
            Some(at) => groups[*at].push(command),
            None => {
                known.push(groups.len());
                groups.push(vec![command]);
            }
        }
    }
    groups
}

/// The threads that decode long files as they play. A read of a slow drive or
/// a share blocks its thread, so there are several.
const FEEDERS: usize = 4;

/// A file being decoded as it plays, and when to look at it next.
struct Feeding {
    due: Instant,
    asset: Asset,
    feeder: StreamFeeder,
}

/// The files to decode, taken in turn by the feeder threads. One whose read
/// is slow holds only the thread that reads it; the others go on.
#[derive(Default)]
struct Feeders {
    queue: Mutex<VecDeque<Feeding>>,
    woken: Condvar,
    closed: AtomicBool,
}

impl Feeders {
    fn add(&self, asset: Asset, feeder: StreamFeeder) {
        self.put(Feeding {
            due: Instant::now(),
            asset,
            feeder,
        });
    }

    fn put(&self, feeding: Feeding) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        lock(&self.queue).push_back(feeding);
        self.woken.notify_one();
    }

    /// The next one due, waiting for it. `None` once closed.
    fn next(&self, ctx: &TaskContext) -> Option<Feeding> {
        let mut queue = lock(&self.queue);
        loop {
            if self.closed.load(Ordering::Acquire) {
                return None;
            }
            ctx.heartbeat();
            let now = Instant::now();
            if let Some(at) = queue.iter().position(|feeding| feeding.due <= now) {
                return queue.remove(at);
            }
            let soonest = queue.iter().map(|feeding| feeding.due - now).min();
            ctx.set_idle(soonest.is_none());
            queue = self
                .woken
                .wait_timeout(queue, soonest.unwrap_or(IDLE))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            ctx.set_idle(false);
        }
    }

    /// Drop the files and let the threads end. One stuck in a read ends when
    /// the read returns.
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        lock(&self.queue).clear();
        self.woken.notify_all();
    }
}

type Streams = Arc<Feeders>;

/// What is known of a sound file.
enum Loaded {
    /// A loader has it; these play once it is done.
    Loading(Vec<PlayCommand>),
    Whole(Arc<Clip>),
    /// Too long to keep: decoded while it plays. It has this many channels,
    /// and frames, when its header says so.
    Long(usize, Option<u64>),
    Graph(Arc<Graph>),
    Music(Arc<Score>),
    /// Not heard (there is no output): only its length in frames matters.
    Unheard(u64),
    /// It cannot be read or decoded. That was logged, once.
    Failed,
}

struct Entry {
    loaded: Loaded,
    /// The file was written while a loader read it: it is read once more.
    stale: bool,
    /// When it was last asked for, for dropping the oldest.
    used: u64,
}

/// The sounds of a session that were read.
#[derive(Default)]
struct Sounds {
    entries: HashMap<Asset, Entry>,
    clock: u64,
    bytes: usize,
}

impl Sounds {
    fn get(&mut self, asset: &Asset) -> Option<&mut Loaded> {
        self.clock += 1;
        let clock = self.clock;
        self.entries.get_mut(asset).map(|entry| {
            entry.used = clock;
            &mut entry.loaded
        })
    }

    fn insert(&mut self, asset: Asset, loaded: Loaded) {
        self.clock += 1;
        if let Loaded::Whole(clip) = &loaded {
            self.bytes += clip.bytes();
        }
        let used = self.clock;
        let stale = false;
        let entry = Entry {
            loaded,
            stale,
            used,
        };
        self.entries.insert(asset, entry);
    }

    /// Forget what was read of the file at `path`. What plays keeps the sound
    /// it has.
    fn forget(&mut self, path: &Path) {
        let bytes = &mut self.bytes;
        self.entries.retain(|asset, entry| {
            let Asset::File(file) = asset else {
                return true;
            };
            // As authored it is relative to the project or to its `assets`.
            if !path.ends_with(file.trim()) {
                return true;
            }
            match &entry.loaded {
                Loaded::Loading(_) => {
                    entry.stale = true;
                    true
                }
                Loaded::Whole(clip) => {
                    *bytes -= clip.bytes();
                    false
                }
                _ => false,
            }
        });
    }

    /// Whether what a loader just read is out of date already.
    fn take_stale(&mut self, asset: &Asset) -> bool {
        let entry = self.entries.get_mut(asset);
        entry.is_some_and(|entry| std::mem::take(&mut entry.stale))
    }

    /// Drop whole sounds nothing is playing, the longest unused first, while
    /// they take more than `budget` bytes.
    fn trim(&mut self, budget: usize) {
        if self.bytes <= budget {
            return;
        }
        let mut idle: Vec<(u64, Asset, usize)> = self
            .entries
            .iter()
            .filter_map(|(asset, entry)| match &entry.loaded {
                Loaded::Whole(clip) if Arc::strong_count(clip) == 1 => {
                    Some((entry.used, asset.clone(), clip.bytes()))
                }
                _ => None,
            })
            .collect();
        idle.sort_unstable_by_key(|(used, ..)| *used);
        for (_, asset, bytes) in idle {
            if self.bytes <= budget {
                break;
            }
            self.entries.remove(&asset);
            self.bytes -= bytes;
        }
    }
}

/// How long after it is started a sound is heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Latency {
    /// What is mixed and not yet given to the device ([`Output::latency`]).
    pub mix: Duration,
    /// From then until the device plays it, as its stream's timestamps say.
    /// `None` where the output does not say.
    pub device: Option<Duration>,
}

impl Latency {
    pub fn total(&self) -> Duration {
        self.mix + self.device.unwrap_or_default()
    }
}

/// What an open output takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputFormat {
    pub channels: usize,
    /// Frames a second.
    pub rate: u32,
    /// The device's samples, as `cpal` names them (`f32`, `i16`).
    pub sample: String,
}

/// What the output tells of itself and is told, shared with its thread.
pub struct OutputMonitor {
    /// Microseconds; `NEVER` while not known.
    mix: AtomicU64,
    device: AtomicU64,
    speaker_test: AtomicBool,
    underruns: AtomicU64,
    format: Mutex<Option<OutputFormat>>,
}

impl Default for OutputMonitor {
    fn default() -> Self {
        Self {
            mix: AtomicU64::new(NEVER),
            device: AtomicU64::new(NEVER),
            speaker_test: AtomicBool::new(false),
            underruns: AtomicU64::new(0),
            format: Mutex::new(None),
        }
    }
}

impl OutputMonitor {
    /// The latency of the output as it was last asked for sound. `None` while
    /// there is none.
    pub fn latency(&self) -> Option<Latency> {
        let read = |micros: &AtomicU64| {
            let micros = micros.load(Ordering::Relaxed);
            (micros != NEVER).then(|| Duration::from_micros(micros))
        };
        Some(Latency {
            mix: read(&self.mix)?,
            device: read(&self.device),
        })
    }

    /// Play a tone on one speaker after another, in place of the mix, to hear
    /// whether each channel is where it belongs ([`SpeakerId`]).
    pub fn set_speaker_test(&self, on: bool) {
        self.speaker_test.store(on, Ordering::Relaxed);
    }

    pub fn is_speaker_test(&self) -> bool {
        self.speaker_test.load(Ordering::Relaxed)
    }

    fn measured(&self, mix: Duration, device: Option<Duration>) {
        let micros = |time: Duration| time.as_micros() as u64;
        self.device
            .store(device.map_or(NEVER, micros), Ordering::Relaxed);
        self.mix.store(micros(mix), Ordering::Relaxed);
    }

    /// Times since the output was first opened that it was given silence or
    /// ran out of sound, so a gap was heard.
    pub fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    fn ran_dry(&self) {
        self.underruns.fetch_add(1, Ordering::Relaxed);
    }

    /// What the open output takes. `None` while there is none, or one that
    /// places sounds itself and says nothing.
    pub fn format(&self) -> Option<OutputFormat> {
        lock(&self.format).clone()
    }

    fn opened(&self, format: OutputFormat) {
        *lock(&self.format) = Some(format);
    }

    /// There is no output any more.
    fn forget(&self) {
        *lock(&self.format) = None;
        self.mix.store(NEVER, Ordering::Relaxed);
        self.device.store(NEVER, Ordering::Relaxed);
    }
}

struct Shared {
    /// The device's thread mixes with it. Others take it only while no
    /// device plays, so the device never finds it taken for long.
    mixer: Mutex<Mixer>,
    handle: MixerHandle,
    sounds: Mutex<Sounds>,
    /// Decoded sounds are kept up to this many bytes.
    clip_budget: AtomicUsize,
    /// Milliseconds since `started` at the game's last tick; `NEVER` before
    /// the first.
    last_tick: AtomicU64,
    started: Instant,
    listening: Listening,
    /// Mixed faster or slower than real time ([`AudioEngine::offline`]):
    /// every sound is decoded whole, so a mix never outruns a stream.
    offline: bool,
    hearing: Mutex<Hearing>,
    output: Arc<OutputMonitor>,
    /// Opens the output ([`open_device`]; a test's stands in for it).
    open_output: Opener,
    /// To the loaders. `None` once closing: they end.
    files: Mutex<Option<Sender<Asset>>>,
    closing: AtomicBool,
}

/// What the mix is made for.
#[derive(Default)]
struct Hearing {
    heard_on: HeardOn,
    /// The output is worn on the head, as far as the system says.
    is_worn: bool,
    /// The speakers the output has.
    speakers: Stage,
    stage: Stage,
    /// The project's Speaker Layout and Channel Order.
    setup: SpeakerSetup,
    order: String,
}

impl Hearing {
    /// What the output is to be opened by.
    fn wanted(&self) -> Wanted {
        let on_headphones = match self.heard_on {
            HeardOn::Speakers => false,
            HeardOn::Automatic => self.is_worn,
            HeardOn::Headphones => true,
        };
        let negotiates = cfg!(any(
            target_os = "linux",
            target_os = "freebsd",
            target_os = "dragonfly",
            target_os = "netbsd"
        ));
        Wanted {
            channels: Channels::wanted(self.setup, on_headphones, negotiates),
            order: self.order.clone(),
        }
    }
}

/// What the output is opened by. When it changes, the output is opened again.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Wanted {
    channels: Channels,
    order: String,
}

/// The channels to open the output with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Channels {
    /// Those the system's output is set to.
    Systems,
    /// The most the device names speakers for, where the system's is stereo.
    Most,
    Exactly(usize),
}

impl Channels {
    fn wanted(setup: SpeakerSetup, on_headphones: bool, negotiates: bool) -> Self {
        match setup.channels() {
            _ if on_headphones => Self::Systems,
            Some(channels) => Self::Exactly(channels),
            None if negotiates => Self::Most,
            None => Self::Systems,
        }
    }
}

const NEVER: u64 = u64::MAX;

/// The engines that run, to tell them of files that were written.
static ENGINES: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());
/// Counts the writes to sound files.
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// Another number once a sound file has been written.
pub fn changes() -> u64 {
    CHANGES.load(Ordering::Acquire)
}

/// The sound file at `path` was written: every engine reads it again when it
/// is next played. Whether it is a sound file.
pub fn file_changed(path: &Path) -> bool {
    let extension = path.extension().and_then(|extension| extension.to_str());
    let is_sound = extension.is_some_and(|extension| {
        SoundAssetPath::recordings().any(|known| known.eq_ignore_ascii_case(extension))
    });
    if is_sound {
        for engine in lock(&ENGINES).iter().filter_map(Weak::upgrade) {
            lock(&engine.sounds).forget(path);
        }
        CHANGES.fetch_add(1, Ordering::AcqRel);
    }
    is_sound
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// Take a change to what the mix is made for.
    fn hear(&self, change: impl FnOnce(&mut Hearing)) {
        let mut hearing = lock(&self.hearing);
        change(&mut hearing);
        let stage = match hearing.heard_on {
            HeardOn::Speakers => hearing.speakers,
            HeardOn::Automatic if !hearing.is_worn => hearing.speakers,
            HeardOn::Automatic | HeardOn::Headphones => Stage::Headphones,
        };
        if std::mem::replace(&mut hearing.stage, stage) != stage {
            tracing::info!("audio: mixing for {stage:?}");
            self.handle.set_stage(stage);
        }
    }

    fn closing(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }

    /// Play `commands`, which are alike ([`PlayCommand::is_like`]), now that
    /// their file is known.
    fn start(
        &self,
        batch: &mut Batch<'_>,
        loaded: &Loaded,
        commands: Vec<PlayCommand>,
        streams: Option<&Streams>,
    ) {
        let channels = match loaded {
            Loaded::Whole(clip) => clip.channels(),
            Loaded::Long(channels, _) => *channels,
            _ => 1,
        };
        // All of a mono or stereo sound needs nobody to pick its channels.
        let is_plain = channels <= 2 && commands.iter().all(|c| c.control.channel() == 0);
        let sound = match loaded {
            Loaded::Whole(clip) if is_plain => {
                for command in commands {
                    voice(batch, command, Sound::Clip(Arc::clone(clip)));
                }
                return;
            }
            Loaded::Unheard(frames) => {
                for command in commands {
                    voice(batch, command, Sound::Silence(*frames));
                }
                return;
            }
            Loaded::Whole(clip) => Some(Sound::Clip(Arc::clone(clip))),
            Loaded::Long(..) => commands
                .first()
                .zip(streams)
                .and_then(|(first, streams)| open_stream(first, streams)),
            Loaded::Loading(_) | Loaded::Graph(_) | Loaded::Music(_) | Loaded::Failed => None,
        };
        let Some(sound) = sound else {
            for command in commands {
                command.control.finish();
            }
            return;
        };
        let after = commands.first().and_then(|first| first.after.clone());
        let voices = commands.into_iter().map(|c| (c.control, c.start));
        let mut feed = Feed::new(sound, channels, voices.collect());
        if let Some(After { leader, at, stays }) = after {
            feed = if stays {
                feed.along(leader, at)
            } else {
                feed.after(leader, at)
            };
        }
        told_if_refused(batch.play_feed(feed));
    }

    fn load(&self, sounds: &mut Sounds, asset: Asset, waiting: Vec<PlayCommand>) {
        sounds.insert(asset.clone(), Loaded::Loading(waiting));
        if let Some(files) = &*lock(&self.files) {
            // The loaders end only after this sender is gone.
            let _ = files.send(asset);
        }
    }

    /// Read `asset` ahead of its first use, while there is room to keep it.
    fn preload(&self, sounds: &mut Sounds, asset: &Asset) {
        let room = sounds.bytes < self.clip_budget.load(Ordering::Relaxed);
        if self.listening != Listening::Nobody && room && sounds.get(asset).is_none() {
            self.load(sounds, asset.clone(), Vec::new());
        }
    }
}

fn voice(batch: &mut Batch<'_>, command: PlayCommand, sound: Sound) {
    let mut voice = Voice::new(command.control, sound, command.start);
    if let Some(After { leader, at, stays }) = command.after {
        voice = if stays {
            voice.along(leader, at)
        } else {
            voice.after(leader, at)
        };
    }
    told_if_refused(batch.play(voice));
}

/// A sound past [`MOST_PLAYING`] ends at once, a loop too: say so, one time.
fn told_if_refused(played: bool) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if !played && !TOLD.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            "audio: over {MOST_PLAYING} sounds at once, those past it are not played at all"
        );
    }
}

/// What wakes the device's thread.
enum DeviceEvent {
    Failed(String),
    Close,
}

/// When a stream that failed is opened again: at once after one that played
/// steadily, else after a wait that doubles up to [`DEVICE_RETRY`].
#[derive(Default)]
struct Reopen {
    opened: Option<Instant>,
    /// The wait after the next failure.
    delay: Duration,
}

impl Reopen {
    fn opened(&mut self, now: Instant) {
        self.opened = Some(now);
    }

    /// How long to wait before opening again.
    fn failed(&mut self, now: Instant) -> Duration {
        let ran = self.opened.take().map(|at| now.duration_since(at));
        if ran.is_some_and(|ran| ran >= DEVICE_STEADY) {
            self.delay = Duration::ZERO;
        }
        let wait = self.delay;
        self.delay = (wait * 2).clamp(DEVICE_CHECK, DEVICE_RETRY);
        wait
    }
}

/// Takes every queued event after a failure, which the one reopening answers:
/// how many more failures there were, and whether to close.
fn coalesce(events: &Receiver<DeviceEvent>) -> (usize, bool) {
    let mut more = 0;
    for event in events.try_iter() {
        match event {
            DeviceEvent::Failed(_) => more += 1,
            DeviceEvent::Close => return (more, true),
        }
    }
    (more, false)
}

/// A handle to a session's audio. Dropping it stops every sound.
pub struct AudioEngine {
    shared: Arc<Shared>,
    /// `None` once closing: the streaming thread ends.
    streams: Option<Streams>,
    device: Sender<DeviceEvent>,
    services: Vec<ServiceHandle<()>>,
}

impl AudioEngine {
    /// Start the audio threads.
    pub fn start(listening: Listening) -> Self {
        Self::start_with(listening, false, open_device)
    }

    /// An engine whose caller mixes at its own pace (a movie): no device, and
    /// a mix that is a function of what was asked for, not of how long it
    /// took. Call [`wait_loaded`](Self::wait_loaded) before each
    /// [`render`](Self::render).
    pub fn offline() -> Self {
        Self::start_with(Listening::Caller, true, open_device)
    }

    fn start_with(listening: Listening, offline: bool, open_output: Opener) -> Self {
        let (mixer, handle) = Mixer::new(MOST_PLAYING);
        let (files, wanted) = channel();
        let shared = Arc::new(Shared {
            mixer: Mutex::new(mixer),
            handle,
            sounds: Mutex::default(),
            clip_budget: AtomicUsize::new(crate::settings::AudioConfig::default().clip_cache_bytes),
            last_tick: AtomicU64::new(NEVER),
            started: Instant::now(),
            listening,
            offline,
            hearing: Mutex::default(),
            output: Arc::default(),
            open_output,
            files: Mutex::new(Some(files)),
            closing: AtomicBool::new(false),
        });
        {
            let mut engines = lock(&ENGINES);
            engines.retain(|engine| engine.strong_count() > 0);
            engines.push(Arc::downgrade(&shared));
        }
        let streams = Streams::default();
        let (device, events) = channel();
        let mut engine = Self {
            shared,
            streams: Some(streams),
            device,
            services: Vec::new(),
        };
        let failed = engine.device.clone();
        engine.service("Audio output", "Pulsar-Audio", ThreadRole::Service, {
            let shared = Arc::clone(&engine.shared);
            move |ctx| device_thread(&shared, &events, &failed, ctx)
        });
        for n in 1..=FEEDERS {
            let feeders = engine.streams.clone();
            let name = format!("Pulsar-Audio-Stream-{n}");
            engine.feeder(&name, move |ctx| {
                if let Some(feeders) = feeders {
                    stream_thread(&feeders, ctx);
                }
            });
        }
        let wanted = Arc::new(Mutex::new(wanted));
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        for n in 1..=(cores / 4).clamp(2, 4) {
            let shared = Arc::clone(&engine.shared);
            let wanted = Arc::clone(&wanted);
            let streams = engine.streams.clone();
            let name = format!("Pulsar-Audio-Load-{n}");
            engine.service("Audio loading", &name, ThreadRole::Io, move |ctx| {
                load_thread(&shared, &wanted, streams.as_ref(), ctx);
            });
        }
        engine
    }

    fn service(
        &mut self,
        title: &str,
        thread: &str,
        role: ThreadRole,
        work: impl FnOnce(&TaskContext) + Send + 'static,
    ) {
        let name = thread.to_owned();
        let started = editor_task_queue::spawn_service(
            ServiceDescription::new(title, "audio", thread, role)
                .owner("audio_plugin")
                .heartbeat(Duration::from_secs(30)),
            move |ctx| {
                profiling::set_thread_name(&name);
                work(ctx);
            },
        );
        match started {
            Ok(service) => self.services.push(service),
            Err(error) => tracing::error!("could not start the {thread} thread: {error}"),
        }
    }

    /// A feeder thread. It is not waited for when the engine closes: a read
    /// that hangs must not hang who closes it.
    fn feeder(&mut self, thread: &str, work: impl FnOnce(&TaskContext) + Send + 'static) {
        self.service("Audio streaming", thread, ThreadRole::Io, work);
        self.services.pop();
    }

    /// Start a sound: now when its file is known, else once it is.
    pub fn play(&self, command: PlayCommand) {
        self.play_together(vec![command]);
    }

    /// Start `commands`. Those that go through the same file alike do so
    /// together, each with its own channel of it ([`VoiceControl::channel`]).
    /// What is read already starts on the same sample.
    pub fn play_together(&self, commands: Vec<PlayCommand>) {
        let mut sounds = lock(&self.shared.sounds);
        let mut batch = self.shared.handle.batch();
        for group in alike(commands) {
            let asset = &group[0].asset;
            match sounds.get(asset) {
                Some(Loaded::Loading(waiting)) => waiting.extend(group),
                Some(loaded) => {
                    let streams = self.streams.as_ref();
                    self.shared.start(&mut batch, loaded, group, streams);
                }
                None => self.shared.load(&mut sounds, asset.clone(), group),
            }
        }
    }

    /// Read a sound ahead of its first use, and with a sound graph all it may
    /// play, while there is room to keep it.
    pub fn preload(&self, asset: &Asset) {
        self.shared.preload(&mut lock(&self.shared.sounds), asset);
    }

    /// Whether `asset` was read, so that it starts at once. It is asked for
    /// if nobody did yet. One that cannot be read ends at once.
    pub fn is_ready(&self, asset: &Asset) -> bool {
        let mut sounds = lock(&self.shared.sounds);
        match sounds.get(asset) {
            Some(loaded) => !matches!(loaded, Loaded::Loading(_)),
            None => {
                self.shared.load(&mut sounds, asset.clone(), Vec::new());
                false
            }
        }
    }

    /// The sound graph or the music that `asset` names. It is asked for if
    /// nobody did yet.
    pub fn made(&self, asset: &Asset) -> Loading<Read> {
        if !self.is_ready(asset) {
            return Loading::Yet;
        }
        match lock(&self.shared.sounds).get(asset) {
            Some(Loaded::Graph(graph)) => Loading::Done(Read::Graph(Arc::clone(graph))),
            Some(Loaded::Music(score)) => Loading::Done(Read::Music(Arc::clone(score))),
            Some(Loaded::Loading(_)) | None => Loading::Yet,
            Some(_) => Loading::Failed,
        }
    }

    /// Read the sound graphs and the music again that are asked for from now
    /// on.
    pub fn forget_made(&self) {
        let mut sounds = lock(&self.shared.sounds);
        let is_made = |loaded: &Loaded| matches!(loaded, Loaded::Graph(_) | Loaded::Music(_));
        sounds.entries.retain(|_, entry| !is_made(&entry.loaded));
    }

    /// Keep decoded sounds up to `bytes`.
    pub fn set_clip_budget(&self, bytes: usize) {
        self.shared.clip_budget.store(bytes, Ordering::Relaxed);
        lock(&self.shared.sounds).trim(bytes);
    }

    /// Whether the file is still being read.
    pub fn is_loading(&self, asset: &Asset) -> bool {
        let sounds = lock(&self.shared.sounds);
        let entry = sounds.entries.get(asset);
        entry.is_some_and(|entry| matches!(entry.loaded, Loaded::Loading(_)))
    }

    /// How long the file is in seconds, once that is known.
    pub fn seconds(&self, asset: &Asset) -> Option<f64> {
        let frames = match &lock(&self.shared.sounds).entries.get(asset)?.loaded {
            Loaded::Whole(clip) => clip.frames() as u64,
            Loaded::Long(_, frames) => (*frames)?,
            Loaded::Unheard(frames) => *frames,
            _ => return None,
        };
        Some(frames as f64 / f64::from(RATE))
    }

    /// How many channels the file has, once that is known.
    pub fn channels(&self, asset: &Asset) -> Option<usize> {
        match &lock(&self.shared.sounds).entries.get(asset)?.loaded {
            Loaded::Whole(clip) => Some(clip.channels()),
            Loaded::Long(channels, _) => Some(*channels),
            _ => None,
        }
    }

    /// Play every sound through `desk`.
    pub fn set_desk(&self, desk: Desk) {
        self.shared.handle.set_desk(desk);
    }

    pub fn mixer(&self) -> &MixerHandle {
        &self.shared.handle
    }

    /// Mix at most this many sounds at once.
    pub fn set_most_heard(&self, count: usize) {
        self.shared.handle.set_most_heard(count);
    }

    /// Open the output with the speakers and the channel order chosen. The
    /// device's thread opens it again when they change.
    pub fn set_output(&self, setup: SpeakerSetup, order: &str) {
        let mut hearing = lock(&self.shared.hearing);
        hearing.setup = setup;
        order.clone_into(&mut hearing.order);
    }

    /// Mix for what the player listens with.
    pub fn set_heard_on(&self, heard_on: HeardOn) {
        self.shared.hear(|hearing| hearing.heard_on = heard_on);
    }

    /// What the mix is made for now.
    pub fn stage(&self) -> Stage {
        lock(&self.shared.hearing).stage
    }

    /// The game ticked: sounds go on. Once ticked, the engine holds them
    /// whenever the ticks stop for long.
    pub fn tick(&self) {
        let now = self.shared.started.elapsed().as_millis() as u64;
        self.shared.last_tick.store(now, Ordering::Relaxed);
        self.shared.handle.hold(false);
        self.shared.handle.sweep();
    }

    /// While `held`, every sound is silent where it is. A [`tick`](Self::tick)
    /// lets them go on too.
    pub fn hold(&self, held: bool) {
        self.shared.handle.hold(held);
    }

    pub fn is_held(&self) -> bool {
        self.shared.handle.is_held()
    }

    /// Block until every sound that was asked for is read (and so has been
    /// started). An error names how many never were.
    pub fn wait_loaded(&self, timeout: Duration) -> Result<(), String> {
        let give_up = Instant::now() + timeout;
        loop {
            let loading = lock(&self.shared.sounds)
                .entries
                .values()
                .filter(|entry| matches!(entry.loaded, Loaded::Loading(_)))
                .count();
            if loading == 0 {
                return Ok(());
            }
            if Instant::now() > give_up {
                return Err(format!("{loading} sounds are still being read"));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The next frames of the mix, left and right in turn, for
    /// [`Listening::Caller`].
    pub fn render(&self, out: &mut [[f32; 2]]) {
        let mut mixer = lock(&self.shared.mixer);
        for piece in out.chunks_mut(BLOCK) {
            let [left, right] = mixer.block();
            for (frame, (l, r)) in piece.iter_mut().zip(left.iter().zip(right)) {
                *frame = [*l, *r];
            }
        }
    }

    pub fn stats(&self) -> MixerStats {
        self.shared.handle.stats()
    }

    /// How long after it is started a sound is heard on the device. `None`
    /// while no device plays.
    pub fn latency(&self) -> Option<Latency> {
        self.shared.output.latency()
    }

    /// What the output tells of itself, for who outlives a borrow of this.
    pub fn output(&self) -> &Arc<OutputMonitor> {
        &self.shared.output
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.shared.closing.store(true, Ordering::Release);
        *lock(&self.shared.files) = None;
        if let Some(streams) = self.streams.take() {
            streams.close();
        }
        let _ = self.device.send(DeviceEvent::Close);
        for service in self.services.drain(..) {
            let _ = service.join();
        }
    }
}

// ── Files ───────────────────────────────────────────────────────────────────

/// The file an authored reference names, or where the project would have it
/// when there is none. An error says why it is not opened at all.
fn resolve(asset: &str) -> Result<PathBuf, String> {
    if let Some(why) = mixer::refused(asset) {
        return Err(why);
    }
    Ok(mixer::find(asset).unwrap_or_else(|| {
        let project = engine_state::get_project_path().unwrap_or_default();
        Path::new(&project).join(asset)
    }))
}

/// Open the sound file `asset` names, through the virtual file system
/// (packaged games too).
pub fn open(asset: &str) -> Result<SoundReader, String> {
    let path = resolve(asset)?;
    let named = |error: String| format!("'{}': {error}", path.display());
    let file = engine_fs::virtual_fs::open_read(&path).map_err(|e| named(e.to_string()))?;
    let extension = path.extension().and_then(|extension| extension.to_str());
    let reader = unpanicked(|| SoundReader::open(file, extension)).map_err(named)?;
    // Bringing a sound to the mixer's rate takes memory by how far off its own is.
    let rate = reader.info().file_rate;
    if !RATES.contains(&rate) {
        return Err(named(format!("a sample rate of {rate} Hz is not played")));
    }
    Ok(reader)
}

/// The sample rates a file may name.
const RATES: std::ops::RangeInclusive<u32> = 1_000..=768_000;

/// What `read` says of a sound file. A damaged one can break a decoder's
/// arithmetic, which panics in a debug build: that is an error of the file, too,
/// and the thread goes on.
fn unpanicked<T>(read: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(read))
        .unwrap_or_else(|_| Err("the file is damaged".to_owned()))
}

/// A stream of the file `command` names, decoded from now on.
fn open_stream(command: &PlayCommand, streams: &Streams) -> Option<Sound> {
    let Asset::File(file) = command.asset.clone() else {
        return None;
    };
    let (reader, feeder) = stream(command.start.looping, move || open(&file));
    // Without its feeder the sound would wait for ever.
    streams.add(command.asset.clone(), feeder);
    Some(Sound::Stream(reader))
}

fn load_thread(
    shared: &Shared,
    wanted: &Mutex<Receiver<Asset>>,
    streams: Option<&Streams>,
    ctx: &TaskContext,
) {
    loop {
        ctx.heartbeat();
        ctx.set_idle(true);
        let asset = lock(wanted).recv_timeout(IDLE);
        ctx.set_idle(false);
        let asset = match asset {
            Ok(asset) => asset,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if shared.closing() {
            return;
        }
        profiling::profile_scope!("Audio::Load");
        let loaded = load(&asset, shared.listening, shared.offline).unwrap_or_else(|error| {
            tracing::warn!("audio: cannot play {error}");
            Loaded::Failed
        });
        let mut sounds = lock(&shared.sounds);
        if sounds.take_stale(&asset) {
            if let Some(files) = &*lock(&shared.files) {
                let _ = files.send(asset);
            }
            continue;
        }
        let waiting = match sounds.get(&asset) {
            Some(Loaded::Loading(waiting)) => std::mem::take(waiting),
            _ => Vec::new(),
        };
        let files = match &loaded {
            Loaded::Graph(graph) => graph.files(),
            Loaded::Music(score) => score.files(),
            _ => &[],
        };
        for file in files {
            shared.preload(&mut sounds, file);
        }
        if !waiting.is_empty() {
            let mut batch = shared.handle.batch();
            for group in alike(waiting) {
                shared.start(&mut batch, &loaded, group, streams);
            }
        }
        sounds.insert(asset, loaded);
        sounds.trim(shared.clip_budget.load(Ordering::Relaxed));
    }
}

fn load(asset: &Asset, listening: Listening, offline: bool) -> Result<Loaded, String> {
    let reader = match asset {
        Asset::File(file) if graph::is_graph(file) => {
            let named = |error: String| format!("'{file}': {error}");
            let read = SoundGraph::read(&resolve(file)?).map_err(named)?;
            cue::warn(file, &read);
            return Ok(Loaded::Graph(Arc::new(Graph::new(&read))));
        }
        Asset::File(file) if music::is_music(file) => {
            let named = |error: String| format!("'{file}': {error}");
            let read = Music::read(&resolve(file)?).map_err(named)?;
            score::warn(file, &read);
            return Ok(Loaded::Music(Arc::new(Score::new(&read))));
        }
        Asset::File(file) => open(file)?,
        Asset::Own(recording) => recording.open()?,
        Asset::Thunder(thunder) => {
            let sound = thunder.sound();
            return Ok(Loaded::Whole(Arc::new(Clip::new(&[&sound]))));
        }
        // It is played as it comes in.
        Asset::Voice(_) => return Err(format!("'{asset}': it is no file")),
    };
    let info = reader.info();
    if listening == Listening::Nobody {
        // A length the file does not tell counts as a second.
        return Ok(Loaded::Unheard(info.frames.unwrap_or(RATE.into())));
    }
    if !offline && info.seconds().is_none_or(|seconds| seconds > WHOLE_SECONDS) {
        return Ok(Loaded::Long(info.channels, info.frames));
    }
    let clip = unpanicked(|| reader.read_all()).map_err(|error| format!("'{asset}': {error}"))?;
    Ok(Loaded::Whole(Arc::new(clip)))
}

fn stream_thread(feeders: &Feeders, ctx: &TaskContext) {
    while let Some(mut feeding) = feeders.next(ctx) {
        // One piece, then on to the next file.
        match unpanicked(|| feeding.feeder.feed()) {
            Ok(StreamStep::Fed) => feeding.due = Instant::now(),
            // Wait for the mixer to use some.
            Ok(StreamStep::Full) => feeding.due = Instant::now() + STREAM_CHECK,
            Ok(StreamStep::Closed) => continue,
            Err(error) => {
                tracing::warn!("audio: '{}' stopped: {error}", feeding.asset);
                continue;
            }
        }
        feeders.put(feeding);
    }
}

// ── The device ──────────────────────────────────────────────────────────────

/// Opens an output, which tells through the sender when it fails.
type Opener = fn(&Arc<Shared>, &Sender<DeviceEvent>) -> Result<Device, String>;

/// An open output. Dropping it closes the device.
struct Device {
    playing: Playing,
    name: String,
    /// It was opened while the system was to place the sounds
    /// ([`is_placed`]), even if it then could not.
    is_placed: bool,
}

/// What plays the mix on an output.
enum Playing {
    /// A channel for each speaker.
    Channels {
        _stream: cpal::Stream,
        /// What it was opened by. An output that places sounds does without.
        wanted: Wanted,
    },
    /// Sounds in places.
    #[cfg(windows)]
    Places { _cinema: Cinema },
    /// No device: a test stands in for one, and says what the system's
    /// default output is now called.
    #[cfg(test)]
    Fake {
        default: &'static Mutex<&'static str>,
    },
}

/// Gives a device the mix, on its thread.
struct Player {
    shared: Arc<Shared>,
    output: Output,
    rate: u32,
    channels: usize,
    /// The device's order, where it is not the mixer's (`output` has it too).
    order: Option<ChannelRemap>,
    /// The speaker test, while it runs.
    test: Option<SpeakerId>,
}

impl Player {
    fn new(shared: &Arc<Shared>, rate: u32, channels: usize) -> Self {
        Self {
            shared: Arc::clone(shared),
            output: Output::new(rate, channels),
            rate,
            channels: channels.max(1),
            order: None,
            test: None,
        }
    }

    fn set_order(&mut self, order: ChannelRemap) {
        if self.output.set_order(order.clone()) {
            self.order = (!order.is_identity()).then_some(order);
        }
    }

    /// Tell the latency of what is filled next, which the device plays
    /// `device` from now.
    fn measure(&mut self, device: Option<Duration>) {
        // Left as it was while a device is being replaced.
        if let Ok(mixer) = self.shared.mixer.try_lock() {
            let mix = self.output.latency(&mixer);
            self.shared.output.measured(mix, device);
        }
    }

    fn fill(&mut self, out: &mut [f32]) {
        // Taken by another thread only while a device is being replaced.
        match self.shared.mixer.try_lock() {
            Ok(mut mixer) => self.output.fill(&mut mixer, out),
            Err(TryLockError::Poisoned(mixer)) => self.output.fill(&mut mixer.into_inner(), out),
            Err(TryLockError::WouldBlock) => {
                self.shared.output.ran_dry();
                out.fill(0.0);
            }
        }
        self.identify(out);
    }

    /// While the speaker test is on, its tone in place of the mix, which goes
    /// on unheard.
    fn identify(&mut self, out: &mut [f32]) {
        if !self.shared.output.is_speaker_test() {
            self.test = None;
            return;
        }
        let (rate, channels) = (self.rate, self.channels);
        let test = self
            .test
            .get_or_insert_with(|| SpeakerId::new(rate, channels));
        match &self.order {
            None => test.fill(out),
            Some(order) => {
                let mut speakers = [0.0; MAX_AUDIO_CHANNELS];
                for frame in out.chunks_exact_mut(channels) {
                    test.fill(&mut speakers[..channels]);
                    order.apply_frame(&speakers[..channels], frame);
                }
            }
        }
    }
}

impl Device {
    fn is_worn(&self) -> bool {
        match self.playing {
            Playing::Channels { .. } => worn::is_default_output(),
            // The system knows, and places the sounds for it.
            #[cfg(windows)]
            Playing::Places { .. } => false,
            #[cfg(test)]
            Playing::Fake { .. } => false,
        }
    }

    /// Whether the system's default output is now another one.
    fn is_replaced(&self) -> bool {
        #[cfg(test)]
        if let Playing::Fake { default } = self.playing {
            return *lock(default) != self.name;
        }
        default_device().is_ok_and(|(_, name)| name != self.name)
    }
}

/// The thread that plays on an output which places sounds itself.
#[cfg(windows)]
struct Cinema(Option<ServiceHandle<()>>);

#[cfg(windows)]
impl Cinema {
    fn open(shared: &Arc<Shared>, failed: Sender<DeviceEvent>) -> Result<Self, String> {
        let name = "Pulsar-Audio-Cinema";
        let service = ServiceDescription::new("Home cinema", "audio", name, ThreadRole::Service)
            .owner("audio_plugin")
            .heartbeat(Duration::from_secs(30));
        let shared = Arc::clone(shared);
        let (open, opened) = channel();
        let thread = editor_task_queue::spawn_service(service, move |ctx| {
            profiling::set_thread_name(name);
            let stream = match crate::cinema::Stream::open() {
                Ok(stream) => stream,
                Err(error) => {
                    let _ = open.send(Err(error.to_string()));
                    return;
                }
            };
            let speakers = stream.speakers();
            let mut player = Player::new(&shared, RATE, speakers.places().len());
            shared.hear(|hearing| {
                (hearing.is_worn, hearing.speakers) = (false, Stage::Surround(speakers));
            });
            let _ = open.send(Ok(()));
            let fill = |out: &mut [f32]| {
                profiling::profile_scope!("Audio::Mix");
                ctx.heartbeat();
                // The system does not say how far behind its speakers are.
                player.measure(None);
                player.fill(out);
            };
            if let Err(error) = stream.play(fill, || ctx.is_cancelled()) {
                let _ = failed.send(DeviceEvent::Failed(error.to_string()));
            }
        });
        let cinema = Self(Some(thread.map_err(|error| error.to_string())?));
        let opened = opened.recv_timeout(OPENS_WITHIN);
        opened.map_err(|_| "it does not open".to_owned())??;
        Ok(cinema)
    }
}

#[cfg(windows)]
impl Drop for Cinema {
    fn drop(&mut self) {
        if let Some(thread) = self.0.take() {
            thread.request_stop();
            let _ = thread.join();
        }
    }
}

/// How long an output that places sounds may take to open.
#[cfg(windows)]
const OPENS_WITHIN: Duration = Duration::from_secs(5);

/// Whether the system is to place the sounds: the default output does so, and
/// nobody asked for this mixer's own headphones.
fn is_placed(shared: &Shared) -> bool {
    #[cfg(windows)]
    return lock(&shared.hearing).heard_on != HeardOn::Headphones && crate::cinema::is_on();
    #[cfg(not(windows))]
    {
        let _ = shared;
        false
    }
}

/// The system's default output and its name.
fn default_device() -> Result<(cpal::Device, String), String> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("the system has none")?;
    let name = crate::microphones::name_of(&device);
    Ok((device, name))
}

fn open_device(shared: &Arc<Shared>, failed: &Sender<DeviceEvent>) -> Result<Device, String> {
    let (device, name) = default_device()?;
    let is_placed = is_placed(shared);
    #[cfg(windows)]
    if is_placed {
        match Cinema::open(shared, failed.clone()) {
            Ok(_cinema) => {
                tracing::info!("audio: playing on '{name}', which places the sounds");
                let playing = Playing::Places { _cinema };
                return Ok(Device {
                    playing,
                    name,
                    is_placed,
                });
            }
            Err(error) => {
                tracing::warn!("audio: '{name}' does not place sounds, only its channels: {error}");
            }
        }
    }
    let is_worn = worn::is_default_output();
    shared.hear(|hearing| hearing.is_worn = is_worn);
    let wanted = lock(&shared.hearing).wanted();
    // Asked before `cpal` holds the device: one that opens once would not say.
    let surround = match wanted.channels {
        Channels::Most => channel_map::surround_of_default_output(&name),
        _ => Vec::new(),
    };
    let default = device
        .default_output_config()
        .map_err(|error| error.to_string())?;
    let mut config = negotiate(&device, &name, default, wanted.channels, &surround);
    let start = |config: &cpal::SupportedStreamConfig| {
        start_stream(&device, &name, config, &wanted, shared, failed)
    };
    let stream = match start(&config) {
        Ok(stream) => stream,
        // A device may list a layout and still not open with it.
        Err(error) if config != default => {
            tracing::warn!(
                "audio: '{name}' does not open with {} channels, opening {}: {error}",
                config.channels(),
                default.channels()
            );
            config = default;
            start(&config)?
        }
        Err(error) => return Err(error),
    };
    tracing::info!(
        "audio: playing on '{name}', {} channels at {} Hz",
        config.channels(),
        config.sample_rate()
    );
    Ok(Device {
        playing: Playing::Channels {
            _stream: stream,
            wanted,
        },
        name,
        is_placed,
    })
}

/// A stream that plays on `device` with `config`, already started.
fn start_stream(
    device: &cpal::Device,
    name: &str,
    config: &cpal::SupportedStreamConfig,
    wanted: &Wanted,
    shared: &Arc<Shared>,
    failed: &Sender<DeviceEvent>,
) -> Result<cpal::Stream, String> {
    use cpal::SampleFormat as Format;
    let build = match config.sample_format() {
        Format::F32 => build_stream::<f32>,
        Format::F64 => build_stream::<f64>,
        Format::I8 => build_stream::<i8>,
        Format::I16 => build_stream::<i16>,
        Format::I24 => build_stream::<cpal::I24>,
        Format::I32 => build_stream::<i32>,
        Format::I64 => build_stream::<i64>,
        Format::U8 => build_stream::<u8>,
        Format::U16 => build_stream::<u16>,
        Format::U32 => build_stream::<u32>,
        other => return Err(format!("'{name}' takes {other} samples")),
    };
    let channels = usize::from(config.channels());
    let reported = channel_map::of_default_output(name, channels, config.sample_rate());
    let (mut speakers, order) = route(name, channels, reported.as_deref(), &wanted.order);
    // Chosen, and the device opens more: its front two play.
    if wanted.channels == Channels::Exactly(2) {
        speakers = Stage::Speakers;
    }
    let stream = build(device, config.config(), order, shared, failed.clone())
        .map_err(|error| error.to_string())?;
    shared.hear(|hearing| hearing.speakers = speakers);
    stream.play().map_err(|error| error.to_string())?;
    shared.output.opened(OutputFormat {
        channels,
        rate: config.sample_rate(),
        sample: config.sample_format().to_string(),
    });
    Ok(stream)
}

/// The configuration to open the output with: `default`, or one with the
/// channels wanted, at its rate and in its samples where the device has that.
/// `surround` is what [`channel_map::surround_of_default_output`] said.
fn negotiate(
    device: &cpal::Device,
    name: &str,
    default: cpal::SupportedStreamConfig,
    wanted: Channels,
    surround: &[usize],
) -> cpal::SupportedStreamConfig {
    let counts = match wanted {
        Channels::Systems => return default,
        // More than stereo already is what somebody set up.
        Channels::Most if default.channels() > 2 => return default,
        Channels::Most => surround.to_vec(),
        Channels::Exactly(count) if count == usize::from(default.channels()) => return default,
        Channels::Exactly(count) => vec![count],
    };
    if counts.is_empty() {
        return default;
    }
    let offered: Vec<cpal::SupportedStreamConfigRange> = match device.supported_output_configs() {
        Ok(offered) => offered.collect(),
        Err(error) => {
            tracing::warn!("audio: '{name}' does not say what it takes: {error}");
            return default;
        }
    };
    let found = pick(&offered, &default, &counts);
    if found.is_none() {
        tracing::warn!(
            "audio: '{name}' takes no {counts:?} channels, opening {}",
            default.channels()
        );
    }
    found.unwrap_or(default)
}

/// Of `offered`, one of the first of `counts` channels that there is, at the
/// rate of `default` or else 48 kHz, preferring its sample format.
fn pick(
    offered: &[cpal::SupportedStreamConfigRange],
    default: &cpal::SupportedStreamConfig,
    counts: &[usize],
) -> Option<cpal::SupportedStreamConfig> {
    use cpal::SampleFormat as Format;
    let formats = [
        default.sample_format(),
        Format::F32,
        Format::I32,
        Format::I16,
    ];
    let rates = [default.sample_rate(), 48_000];
    counts.iter().find_map(|&count| {
        rates.iter().find_map(|&rate| {
            formats.iter().find_map(|&format| {
                offered
                    .iter()
                    .filter(|range| usize::from(range.channels()) == count)
                    .filter(|range| range.sample_format() == format)
                    .find_map(|range| range.try_with_sample_rate(rate))
            })
        })
    })
}

/// What to mix for on an output with so many channels, and the order to give
/// them in: by the order written by hand (`manual`, the Channel Order
/// setting), else by what the device `reported`, else by the usual order of the
/// system's audio interface. With neither of the last two, or with a report
/// that does not fit, only the front left and right are played on.
fn route(
    name: &str,
    channels: usize,
    reported: Option<&[Speaker]>,
    manual: &str,
) -> (Stage, Option<ChannelRemap>) {
    if !manual.is_empty() {
        let remap = channel_map::parse_speakers(manual)
            .filter(|speakers| speakers.len() == channels)
            .and_then(|speakers| ChannelRemap::from_speakers(&speakers).ok());
        match remap {
            Some(remap) => return (Stage::of_channels(channels), Some(remap)),
            None => tracing::warn!(
                "audio: '{name}': the Channel Order '{manual}' does not name the speakers of \
                 {channels} channels, passed over"
            ),
        }
    }
    let usual = DeviceChannelOrder::for_current_platform();
    let order = match ChannelRemap::resolve(channels, None, reported, usual) {
        Ok(order) => order,
        Err(error) => {
            if channels > 2 {
                tracing::warn!("audio: '{name}': {error}, playing on the front two");
            }
            return (Stage::Speakers, None);
        }
    };
    // The device says it is something else: its usual order would be a guess
    // against what is known.
    if let Some(mismatch) = order.mismatch {
        tracing::warn!("audio: '{name}': {mismatch}, playing on the front two");
        return (Stage::Speakers, None);
    }
    if channels > 2 && order.source == ChannelOrderSource::Table && !cfg!(windows) {
        tracing::info!("audio: '{name}' does not say which channel is which, {usual:?} assumed");
    }
    (Stage::of_channels(channels), Some(order.remap))
}

/// Samples converted at a time for a device that does not take `f32`.
const CONVERT: usize = 1024;

fn build_stream<T: cpal::SizedSample + cpal::FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    order: Option<ChannelRemap>,
    shared: &Arc<Shared>,
    failed: Sender<DeviceEvent>,
) -> Result<cpal::Stream, cpal::Error> {
    let channels = usize::from(config.channels.max(1));
    let mut player = Player::new(shared, config.sample_rate, channels);
    if let Some(order) = order {
        player.set_order(order);
    }
    let mut mixed = vec![0.0f32; CONVERT / channels * channels];
    let shared = Arc::clone(shared);
    device.build_output_stream(
        config,
        move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
            profiling::profile_scope!("Audio::Mix");
            let at = info.timestamp();
            player.measure(at.playback.checked_duration_since(at.callback));
            for piece in out.chunks_mut(mixed.len().max(1)) {
                let mixed = &mut mixed[..piece.len()];
                player.fill(mixed);
                for (out, sample) in piece.iter_mut().zip(mixed) {
                    *out = T::from_sample(*sample);
                }
            }
        },
        move |error| {
            if error.kind() == cpal::ErrorKind::Xrun {
                shared.output.ran_dry();
            }
            if crate::microphones::is_over(&error) {
                let _ = failed.send(DeviceEvent::Failed(error.to_string()));
            }
        },
        None,
    )
}

/// Keeps an output open while there is one to open, and the sounds' time
/// going while there is not.
fn device_thread(
    shared: &Arc<Shared>,
    events: &Receiver<DeviceEvent>,
    failed: &Sender<DeviceEvent>,
    ctx: &TaskContext,
) {
    let mut device: Option<Device> = None;
    let mut retry = DEVICE_CHECK;
    let mut reopen = Reopen::default();
    let mut check = Instant::now();
    let mut silence = Silence::new();
    loop {
        ctx.heartbeat();
        if shared.listening == Listening::Device && Instant::now() >= check {
            let gone = device.as_ref().is_some_and(|open| {
                open.is_replaced()
                    || is_placed(shared) != open.is_placed
                    || matches!(&open.playing, Playing::Channels { wanted, .. }
                        if *wanted != lock(&shared.hearing).wanted())
            });
            if gone {
                tracing::info!("audio: the output, or what was chosen for it, changed");
                device = None;
                shared.output.forget();
            }
            // A phone's output stays the same one as headphones go in.
            if let Some(is_worn) = device.as_ref().map(Device::is_worn)
                && is_worn != lock(&shared.hearing).is_worn
            {
                shared.hear(|hearing| hearing.is_worn = is_worn);
            }
            if device.is_none() {
                match (shared.open_output)(shared, failed) {
                    Ok(open) => {
                        device = Some(open);
                        reopen.opened(Instant::now());
                        retry = DEVICE_CHECK;
                    }
                    Err(error) => {
                        if retry == DEVICE_CHECK {
                            tracing::warn!("audio: no output, sounds are silent: {error}");
                        }
                        retry = (retry * 2).min(DEVICE_RETRY);
                    }
                }
            }
            check = Instant::now()
                + if device.is_some() {
                    DEVICE_CHECK
                } else {
                    retry
                };
        }
        ctx.set_phase(if device.is_some() {
            "Playing"
        } else {
            "No output"
        });

        if device.is_some() || shared.listening == Listening::Caller {
            silence.restart();
        } else {
            silence.pass(&mut lock(&shared.mixer));
        }
        let wait = if device.is_some() {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(10)
        };
        ctx.set_idle(true);
        let event = events.recv_timeout(wait);
        ctx.set_idle(false);
        match event {
            // With no device it is left over from one already dropped.
            Ok(DeviceEvent::Failed(error)) if device.is_some() => {
                // Dropped first: it reports nothing after that.
                device = None;
                shared.output.forget();
                let (more, close) = coalesce(events);
                if close {
                    return;
                }
                let now = Instant::now();
                let wait = reopen.failed(now);
                tracing::warn!(
                    "audio: the output failed ({} errors), reopening in {wait:?}: {error}",
                    more + 1
                );
                retry = DEVICE_CHECK;
                check = now + wait;
            }
            Ok(DeviceEvent::Failed(_)) => {}
            Ok(DeviceEvent::Close) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }

        let last = shared.last_tick.load(Ordering::Relaxed);
        if last != NEVER
            && shared
                .started
                .elapsed()
                .saturating_sub(Duration::from_millis(last))
                > HOLD_AFTER
        {
            shared.handle.hold(true);
        }
    }
}

/// The clock sounds run on while no device asks for them.
struct Silence {
    since: Instant,
    blocks: u64,
}

impl Silence {
    /// More is not caught up on (the machine slept).
    const CATCH_UP: u64 = RATE as u64 / BLOCK as u64;

    fn new() -> Self {
        Self {
            since: Instant::now(),
            blocks: 0,
        }
    }

    fn restart(&mut self) {
        *self = Self::new();
    }

    fn pass(&mut self, mixer: &mut Mixer) {
        let due = (self.since.elapsed().as_secs_f64() * f64::from(RATE) / BLOCK as f64) as u64;
        if due - self.blocks > Self::CATCH_UP {
            return self.restart();
        }
        for _ in self.blocks..due {
            mixer.pass();
        }
        self.blocks = due;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use quasar_audio::Placed;

    use super::*;

    /// A rate no sound has would take gigabytes to bring to the mixer's, and a
    /// damaged MP3 breaks its reader's arithmetic. Both are errors of the file.
    #[test]
    fn damaged_sound_files_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let slow = file_at(dir.path(), "slow.wav", 1, 10.0, 1, |_, _| 0.0);
        assert!(open(&slow).is_err_and(|error| error.contains("sample rate")));

        let broken = dir.path().join("broken.mp3");
        std::fs::write(&broken, include_bytes!("fixtures/broken.mp3")).unwrap();
        let _ = open(broken.to_str().unwrap())
            .and_then(|reader| unpanicked(|| reader.read_all()).map(drop));
    }

    /// A 16-bit mono WAV file of a steady tone.
    pub(crate) fn tone(dir: &Path, name: &str, seconds: f32) -> String {
        file(dir, name, seconds, 1, |_, frame| {
            let turn = frame as f32 * 220.0 / RATE as f32 * std::f32::consts::TAU;
            turn.sin() * 0.5
        })
    }

    /// A 16-bit WAV file of what `sample` says for each channel and frame.
    pub(crate) fn file(
        dir: &Path,
        name: &str,
        seconds: f32,
        channels: u32,
        sample: impl Fn(u32, u32) -> f32,
    ) -> String {
        file_at(dir, name, RATE, seconds, channels, sample)
    }

    /// [`file`] at `rate` frames a second.
    pub(crate) fn file_at(
        dir: &Path,
        name: &str,
        rate: u32,
        seconds: f32,
        channels: u32,
        sample: impl Fn(u32, u32) -> f32,
    ) -> String {
        let frames = (seconds * rate as f32) as u32;
        let bytes = frames * channels * 2;
        let mut file = b"RIFF".to_vec();
        file.extend((36 + bytes).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16u32.to_le_bytes());
        file.extend([1, 0, channels as u8, 0]);
        file.extend(rate.to_le_bytes());
        file.extend((rate * channels * 2).to_le_bytes());
        file.extend([channels as u8 * 2, 0, 16, 0]);
        file.extend(b"data");
        file.extend(bytes.to_le_bytes());
        for frame in 0..frames {
            for channel in 0..channels {
                let sample = (sample(channel, frame) * 32_768.0) as i16;
                file.extend(sample.to_le_bytes());
            }
        }
        let path = dir.join(name);
        engine_fs::virtual_fs::write_file(&path, &file).unwrap();
        path.to_string_lossy().into_owned()
    }

    /// Wait for the loading or streaming threads: generous, as the machine
    /// may be busy.
    pub(crate) fn until(what: &str, mut done: impl FnMut() -> bool) {
        let give_up = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < give_up, "never: {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn play(engine: &AudioEngine, asset: &str, looping: bool) -> Arc<VoiceControl> {
        let control = VoiceControl::new(Placed::centred(0.5), 1.0, 1.0);
        engine.play(PlayCommand {
            asset: asset.into(),
            control: Arc::clone(&control),
            start: Start {
                looping,
                ..Start::default()
            },
            after: None,
        });
        control
    }

    fn is_loaded(engine: &AudioEngine, asset: &str) -> bool {
        matches!(
            lock(&engine.shared.sounds).get(&asset.into()),
            Some(Loaded::Whole(_) | Loaded::Long(..) | Loaded::Failed)
        )
    }

    /// A sound that is `left` and `right` loud on speakers.
    fn ears(left: f32, right: f32) -> Placed {
        let pan = right.atan2(left) * std::f32::consts::FRAC_2_PI * 2.0 - 1.0;
        Placed {
            level: ((left * left + right * right) / 2.0).sqrt(),
            to: [pan, 0.0, 0.0],
        }
    }

    #[test]
    fn a_long_file_delays_no_other_sound() {
        let dir = tempfile::tempdir().unwrap();
        let short = tone(dir.path(), "short.wav", 0.2);
        let long = tone(dir.path(), "long.wav", 120.0);
        let engine = AudioEngine::start(Listening::Caller);
        engine.preload(&short.as_str().into());
        until("the short sound loads", || is_loaded(&engine, &short));
        let music = play(&engine, &long, false);
        let shot = play(&engine, &short, false);
        let mut out = [[0.0; 2]; BLOCK];
        engine.render(&mut out);
        assert!(shot.is_mixed(), "it is heard in the very next block");
        until("the long sound plays", || {
            engine.render(&mut out);
            music.is_mixed()
        });
        // It was never decoded whole.
        assert!(lock(&engine.shared.sounds).bytes < RATE as usize);
    }

    /// A short file is kept once and a long one read once, however many
    /// speakers play it, each a channel of its own.
    #[test]
    fn a_file_is_loaded_once_for_all_that_play_it() {
        let dir = tempfile::tempdir().unwrap();
        let level = |channel: u32| 0.05 * (channel + 1) as f32;
        for (name, seconds) in [("short.wav", 1.0), ("long.wav", 12.0)] {
            let asset = file(dir.path(), name, seconds, 8, |channel, _| level(channel));
            let engine = AudioEngine::start(Listening::Caller);
            let start = Start {
                looping: true,
                mono: true,
                ..Start::default()
            };
            let speakers = [(1, 1.0, 0.0), (8, 0.0, 1.0), (3, 0.0, 0.0)].map(|(n, left, right)| {
                let control = VoiceControl::new(ears(left, right), 1.0, 1.0);
                control.set_channel(n);
                control
            });
            // The third asks while the file is being read.
            let command = |control: &Arc<VoiceControl>| PlayCommand {
                asset: asset.as_str().into(),
                control: Arc::clone(control),
                start,
                after: None,
            };
            engine.play_together(speakers[..2].iter().map(command).collect());
            engine.play(command(&speakers[2]));
            let mut out = [[0.0; 2]; BLOCK];
            until("both are heard", || {
                engine.render(&mut out);
                let [left, right] = out[BLOCK - 1];
                (left - level(0)).abs() < 5e-3 && (right - level(7)).abs() < 5e-3
            });
            assert_eq!(engine.channels(&asset.as_str().into()), Some(8));
            let at = speakers[0].seconds();
            assert!(
                speakers
                    .iter()
                    .all(|s| s.seconds() == at && s.company() == 3)
            );
            let sounds = lock(&engine.shared.sounds);
            assert_eq!(sounds.entries.len(), 1);
            let whole = (seconds * RATE as f32) as usize * 8 * 2;
            let is_whole = seconds < WHOLE_SECONDS as f32;
            assert_eq!(sounds.bytes, if is_whole { whole } else { 0 });
            drop(sounds);

            // A loop and a one-shot are the same sound.
            let once = play(&engine, &asset, false);
            engine.render(&mut out);
            assert_eq!(once.company(), usize::from(true));
            assert_eq!(lock(&engine.shared.sounds).entries.len(), 1);
        }
    }

    #[test]
    fn what_cannot_be_read_ends_and_nothing_waits_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let junk = dir.path().join("junk.ogg");
        engine_fs::virtual_fs::write_file(&junk, b"no sound at all").unwrap();
        let engine = AudioEngine::start(Listening::Caller);
        for asset in ["/nowhere/gone.wav", junk.to_str().unwrap()] {
            let sound = play(&engine, asset, true);
            until("it ends", || sound.is_finished());
            assert!(play(&engine, asset, true).is_finished(), "known by now");
        }
    }

    #[test]
    fn with_nobody_listening_a_sound_still_takes_its_time() {
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "tone.wav", 0.3);
        let engine = AudioEngine::start(Listening::Nobody);
        let began = Instant::now();
        let sound = play(&engine, &asset, false);
        until("it ends", || sound.is_finished());
        assert!(began.elapsed() >= Duration::from_millis(290));
        assert_eq!(lock(&engine.shared.sounds).bytes, 0, "nothing is decoded");
    }

    /// A machine with no output: the game goes on, a sound ends when it would
    /// have, and the output is not asked for over and over.
    #[test]
    fn with_no_device_a_sound_still_takes_its_time() {
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        let dir = tempfile::tempdir().unwrap();
        let asset = tone(dir.path(), "tone.wav", 0.3);
        let engine = AudioEngine::start_with(Listening::Device, false, |_, _| {
            ASKED.fetch_add(1, Ordering::Relaxed);
            Err("the system has none".to_owned())
        });
        engine.preload(&asset.as_str().into());
        until("it loads", || is_loaded(&engine, &asset));
        let began = Instant::now();
        let sound = play(&engine, &asset, false);
        until("it ends", || sound.is_finished());
        // Less a block or two, which the clock may have been behind by.
        assert!(began.elapsed() >= Duration::from_millis(270));
        assert_eq!(engine.latency(), None, "there is no output");
        assert_eq!(ASKED.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn sounds_are_held_when_the_game_stops_ticking() {
        let engine = AudioEngine::start(Listening::Caller);
        std::thread::sleep(HOLD_AFTER + Duration::from_millis(200));
        assert!(!engine.is_held(), "what never ticks is never held");
        engine.tick();
        until("it is held", || engine.is_held());
        engine.tick();
        assert!(!engine.is_held());
        engine.hold(true);
        assert!(engine.is_held(), "a pause waits for nothing");
    }

    #[test]
    fn the_speaker_test_plays_each_speaker_where_the_device_has_it() {
        let engine = AudioEngine::start(Listening::Caller);
        let mut player = Player::new(&engine.shared, RATE, 6);
        player.set_order(ChannelRemap::new(DeviceChannelOrder::Alsa, 6).unwrap());
        engine.output().set_speaker_test(true);
        let second = RATE as usize * 6;
        let mut out = vec![0.0f32; 3 * second];
        player.fill(&mut out);
        // The third is the centre, which ALSA has as its fifth channel.
        for channel in 0..6 {
            let third = out[2 * second..].iter().skip(channel).step_by(6);
            let is_heard = third.fold(0.0f32, |most, s| most.max(s.abs())) > 0.1;
            assert_eq!(is_heard, channel == 4, "channel {channel}");
        }
    }

    #[test]
    fn a_stream_that_keeps_failing_is_reopened_ever_later() {
        let mut reopen = Reopen::default();
        let mut now = Instant::now();
        let waits: Vec<u64> = (0..7)
            .map(|_| {
                reopen.opened(now);
                now += Duration::from_millis(1);
                let wait = reopen.failed(now);
                now += wait;
                wait.as_secs()
            })
            .collect();
        assert_eq!(waits, [0, 2, 4, 8, 10, 10, 10]);
        // One that then plays steadily is opened again at once when it fails.
        reopen.opened(now);
        assert_eq!(reopen.failed(now + DEVICE_STEADY), Duration::ZERO);
        assert_eq!(reopen.failed(now + DEVICE_STEADY), DEVICE_CHECK);
    }

    /// The output is unplugged, cannot be opened for a while, and later the
    /// system's default changes: each time one is opened again, sounds go on
    /// in between, and what loops is heard on the new one.
    #[test]
    fn a_lost_or_switched_output_is_opened_again_and_nothing_stays_silent() {
        static DEFAULT: Mutex<&str> = Mutex::new("speakers");
        static OPENED: Mutex<Vec<&str>> = Mutex::new(Vec::new());
        static UNPLUGGED: AtomicBool = AtomicBool::new(false);
        static STREAM: Mutex<Option<Sender<DeviceEvent>>> = Mutex::new(None);
        fn open(shared: &Arc<Shared>, failed: &Sender<DeviceEvent>) -> Result<Device, String> {
            if UNPLUGGED.load(Ordering::SeqCst) {
                return Err("the system has none".to_owned());
            }
            let name = *lock(&DEFAULT);
            *lock(&STREAM) = Some(failed.clone());
            lock(&OPENED).push(name);
            Ok(Device {
                playing: Playing::Fake { default: &DEFAULT },
                name: name.to_owned(),
                is_placed: is_placed(shared),
            })
        }
        let fail = || {
            let stream = lock(&STREAM).clone().expect("an open stream");
            let error = cpal::ErrorKind::DeviceNotAvailable.to_string();
            stream.send(DeviceEvent::Failed(error)).unwrap();
        };
        let opened = || lock(&OPENED).len();
        // What a device at `rate` would be given next.
        let hears = |engine: &AudioEngine, rate: u32| {
            let mut player = Player::new(&engine.shared, rate, 2);
            let mut out = vec![0.0f32; 2 * BLOCK];
            let mut loudest = 0.0f32;
            for _ in 0..16 {
                player.fill(&mut out);
                loudest = out.iter().fold(loudest, |most, s| most.max(s.abs()));
            }
            loudest
        };

        let dir = tempfile::tempdir().unwrap();
        let hum = tone(dir.path(), "hum.wav", 0.5);
        let blip = tone(dir.path(), "blip.wav", 0.2);
        let engine = AudioEngine::start_with(Listening::Device, false, open);
        until("it opens", || opened() == 1);
        engine.preload(&blip.as_str().into());
        let looping = play(&engine, &hum, true);
        until("both load", || {
            is_loaded(&engine, &hum) && is_loaded(&engine, &blip)
        });

        fail();
        until("it is opened again", || opened() == 2);
        assert!(hears(&engine, 48_000) > 0.1);

        UNPLUGGED.store(true, Ordering::SeqCst);
        fail();
        let one_shot = play(&engine, &blip, false);
        until("with no output a sound still ends", || {
            one_shot.is_finished()
        });
        assert!(!looping.is_finished());
        assert_eq!(opened(), 2);

        UNPLUGGED.store(false, Ordering::SeqCst);
        until("the one plugged in is opened", || opened() == 3);
        assert!(hears(&engine, 44_100) > 0.1);

        *lock(&DEFAULT) = "headphones";
        until("the new default is opened", || opened() == 4);
        assert_eq!(lock(&OPENED).last(), Some(&"headphones"));
        assert!(hears(&engine, 96_000) > 0.1);
        assert!(!looping.is_finished());
    }

    /// A lost device ends the stream; a gap in the sound does not.
    #[test]
    fn only_errors_that_end_a_stream_reopen_it() {
        use cpal::ErrorKind::*;
        for kind in [DeviceNotAvailable, StreamInvalidated, BackendError] {
            assert!(crate::microphones::is_over(&kind.into()), "{kind:?}");
        }
        for kind in [Xrun, RealtimeDenied] {
            assert!(!crate::microphones::is_over(&kind.into()), "{kind:?}");
        }
    }

    #[test]
    fn queued_errors_are_answered_by_one_reopening() {
        let (send, events) = channel();
        let failed = || DeviceEvent::Failed(cpal::ErrorKind::DeviceNotAvailable.to_string());
        for _ in 0..3 {
            send.send(failed()).unwrap();
        }
        assert_eq!(coalesce(&events), (3, false));
        assert!(events.try_recv().is_err());
        send.send(failed()).unwrap();
        send.send(DeviceEvent::Close).unwrap();
        assert_eq!(coalesce(&events), (1, true));
    }

    #[test]
    fn the_latency_is_the_mix_and_the_devices_buffer() {
        let engine = AudioEngine::start(Listening::Caller);
        assert_eq!(engine.latency(), None);
        let mut player = Player::new(&engine.shared, RATE, 2);
        let buffer = Duration::from_millis(10);
        player.measure(Some(buffer));
        let latency = engine.latency().unwrap();
        assert_eq!(latency.device, Some(buffer));
        assert_eq!(latency.total(), latency.mix + buffer);
    }

    #[test]
    fn the_channel_order_written_by_hand_wins_over_the_devices_report() {
        let usual = ChannelRemap::new(DeviceChannelOrder::Alsa, 6).unwrap();
        let said = channel_map::parse_speakers("FL FR FC LFE RL RR").unwrap();
        let (_, order) = route("test", 6, Some(&said), "FL FR RL RR FC LFE");
        assert_eq!(order, Some(usual));
        // One of another size is passed over.
        let (_, order) = route("test", 6, Some(&said), "FR FL");
        assert!(order.unwrap().is_identity());
    }

    #[test]
    fn the_layout_chosen_is_picked_from_what_the_device_takes() {
        use cpal::{SampleFormat, SupportedBufferSize};
        let offered: Vec<_> = [2, 6, 8]
            .into_iter()
            .map(|channels| {
                cpal::SupportedStreamConfigRange::new(
                    channels,
                    8_000,
                    96_000,
                    SupportedBufferSize::Unknown,
                    SampleFormat::F32,
                )
            })
            .collect();
        let default = offered[0].with_sample_rate(44_100);
        let most = pick(&offered, &default, &[8, 6]).unwrap();
        assert_eq!((most.channels(), most.sample_rate()), (8, 44_100));
        assert_eq!(pick(&offered, &default, &[4]), None);
        assert_eq!(
            Channels::wanted(SpeakerSetup::Surround51, true, true),
            Channels::Systems
        );
        assert_eq!(
            Channels::wanted(SpeakerSetup::Automatic, false, true),
            Channels::Most
        );
    }

    /// A file that is written while the engine has it: what plays goes on,
    /// and what plays next is the new sound.
    #[test]
    fn a_file_that_is_written_again_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let level = |level: f32| move |_, _| level;
        let asset = file(dir.path(), "shot.wav", 1.0, 1, level(0.1));
        let path = dir.path().join("shot.wav");
        let engine = AudioEngine::start(Listening::Caller);
        let heard = |control: &Arc<VoiceControl>| {
            let mut out = [[0.0; 2]; BLOCK];
            until("it is heard", || {
                engine.render(&mut out);
                control.is_mixed()
            });
            engine.render(&mut out);
            out[BLOCK - 1][0]
        };
        let first = play(&engine, &asset, true);
        let quiet = heard(&first);
        first.stop(0.0);

        file(dir.path(), "shot.wav", 1.0, 1, level(0.4));
        assert!(file_changed(&path));
        assert!(!file_changed(&dir.path().join("shot.png")));
        assert_eq!(lock(&engine.shared.sounds).bytes, 0);
        let second = play(&engine, &asset, true);
        let loud = heard(&second);
        assert!(loud > 3.0 * quiet, "{quiet} then {loud}");
    }

    #[test]
    fn a_file_that_could_not_be_read_is_tried_again_once_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("late.wav");
        engine_fs::virtual_fs::write_file(&path, b"not yet").unwrap();
        let asset = path.to_str().unwrap();
        let engine = AudioEngine::start(Listening::Caller);
        let sound = play(&engine, asset, false);
        until("it ends", || sound.is_finished());
        tone(dir.path(), "late.wav", 0.5);
        file_changed(&path);
        play(&engine, asset, false);
        until("it loads", || {
            matches!(
                lock(&engine.shared.sounds).get(&asset.into()),
                Some(Loaded::Whole(_))
            )
        });
    }

    #[test]
    fn a_file_written_while_it_is_read_is_read_once_more() {
        let mut sounds = Sounds::default();
        let asset: Asset = "audio/shot.wav".into();
        sounds.insert(asset.clone(), Loaded::Loading(Vec::new()));
        sounds.forget(Path::new("/project/assets/audio/other.wav"));
        assert!(!sounds.take_stale(&asset));
        sounds.forget(Path::new("/project/assets/audio/shot.wav"));
        assert!(sounds.take_stale(&asset));
        assert!(!sounds.take_stale(&asset), "once");
    }

    /// The left ear's samples of `frames` blocks of the mix, from when the
    /// sound has been heard for `skip` of them.
    fn left_ear(
        engine: &AudioEngine,
        voice: &VoiceControl,
        skip: usize,
        frames: usize,
    ) -> Vec<f32> {
        let mut out = [[0.0; 2]; BLOCK];
        until("the sound is heard", || {
            engine.render(&mut out);
            voice.is_mixed()
        });
        for _ in 0..skip {
            engine.render(&mut out);
        }
        let mut heard = Vec::new();
        while heard.len() < frames {
            engine.render(&mut out);
            heard.extend(out.iter().map(|frame| frame[0]));
        }
        heard
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    /// The frequency of a tone, from how often it crosses upwards through
    /// zero at `rate` samples a second.
    fn frequency(samples: &[f32], rate: u32) -> f32 {
        let crossings: Vec<f32> = samples
            .windows(2)
            .enumerate()
            .filter(|(_, pair)| pair[0] < 0.0 && pair[1] >= 0.0)
            .map(|(at, pair)| at as f32 + pair[0] / (pair[0] - pair[1]))
            .collect();
        let span = crossings.last().unwrap() - crossings.first().unwrap();
        (crossings.len() - 1) as f32 * rate as f32 / span
    }

    /// A tone of `hertz` at half scale, recorded at `rate`.
    fn sine(dir: &Path, name: &str, rate: u32, hertz: f32, channels: u32) -> String {
        file_at(dir, name, rate, 4.0, channels, |_, frame| {
            (frame as f32 * hertz / rate as f32 * std::f32::consts::TAU).sin() * 0.5
        })
    }

    #[test]
    fn a_file_at_another_rate_sounds_at_its_own_pitch_and_loudness() {
        let dir = tempfile::tempdir().unwrap();
        let heard = |name: &str, rate: u32, channels: u32| {
            let asset = sine(dir.path(), name, rate, 1_000.0, channels);
            let engine = AudioEngine::start(Listening::Caller);
            let voice = play(&engine, &asset, true);
            left_ear(&engine, &voice, 40, RATE as usize)
        };
        let reference = heard("at48.wav", RATE, 1);
        for (name, rate, channels) in [
            ("at22.wav", 22_050, 1),
            ("at44.wav", 44_100, 1),
            ("at96.wav", 96_000, 1),
            ("two.wav", 44_100, 2),
        ] {
            let heard = heard(name, rate, channels);
            let hertz = frequency(&heard, RATE);
            assert!((hertz - 1_000.0).abs() < 1.0, "{name}: {hertz} Hz");
            let ratio = rms(&heard) / rms(&reference);
            // How loud a stereo file is played is the pan's to say.
            assert!(
                channels == 2 || (ratio - 1.0).abs() < 0.02,
                "{name}: {ratio}"
            );
        }
    }

    #[test]
    fn a_device_at_another_rate_is_given_the_same_tone() {
        let dir = tempfile::tempdir().unwrap();
        let asset = sine(dir.path(), "tone.wav", RATE, 1_000.0, 1);
        for rate in [44_100, 96_000] {
            let engine = AudioEngine::start(Listening::Caller);
            let voice = play(&engine, &asset, true);
            until("it is heard", || {
                engine.render(&mut [[0.0; 2]; BLOCK]);
                voice.is_mixed()
            });
            let mut player = Player::new(&engine.shared, rate, 2);
            let mut out = vec![0.0f32; rate as usize * 2];
            player.fill(&mut out);
            let left: Vec<f32> = out[rate as usize..].iter().step_by(2).copied().collect();
            let hertz = frequency(&left, rate);
            assert!((hertz - 1_000.0).abs() < 1.0, "{rate}: {hertz} Hz");
        }
    }

    #[test]
    fn half_the_volume_is_half_the_signal_and_many_loud_sounds_stay_in_range() {
        let dir = tempfile::tempdir().unwrap();
        let asset = sine(dir.path(), "tone.wav", RATE, 440.0, 1);
        let at = |volume: f32| {
            let engine = AudioEngine::start(Listening::Caller);
            let voice = VoiceControl::new(Placed::centred(volume), 1.0, 1.0);
            engine.play(PlayCommand {
                asset: asset.as_str().into(),
                control: Arc::clone(&voice),
                start: Start {
                    looping: true,
                    ..Start::default()
                },
                after: None,
            });
            rms(&left_ear(&engine, &voice, 40, RATE as usize / 2))
        };
        let ratio = at(0.25) / at(0.5);
        assert!((ratio - 0.5).abs() < 0.01, "{ratio}");

        let engine = AudioEngine::start(Listening::Caller);
        let voices: Vec<_> = (0..32).map(|_| play(&engine, &asset, true)).collect();
        for voice in &voices {
            voice.place(Placed::centred(1.0));
        }
        let heard = left_ear(&engine, &voices[31], 40, RATE as usize);
        let most = heard.iter().fold(0.0f32, |most, s| most.max(s.abs()));
        assert!(most.is_finite() && most <= 1.0, "{most}");
        assert!(rms(&heard) > 0.3, "the limiter does not silence them");
    }

    #[test]
    fn a_slow_read_holds_up_only_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let long = tone(dir.path(), "long.wav", 30.0);
        let engine = AudioEngine::start(Listening::Caller);
        // A file whose open never returns while the test runs, as on a share
        // that stopped answering.
        let (release, held) = channel::<()>();
        let held = Mutex::new(held);
        let entered = Arc::new(AtomicBool::new(false));
        let inside = Arc::clone(&entered);
        let (_reader, feeder) = stream(false, move || {
            inside.store(true, Ordering::Release);
            let _ = lock(&held).recv_timeout(Duration::from_secs(20));
            Err("given up".to_owned())
        });
        let feeders = engine.streams.clone().unwrap();
        feeders.add("stuck.wav".into(), feeder);
        until("a feeder is stuck in the read", || {
            entered.load(Ordering::Acquire)
        });
        let music = play(&engine, &long, false);
        let mut out = [[0.0; 2]; BLOCK];
        until("the other long sound plays", || {
            engine.render(&mut out);
            music.is_mixed()
        });
        let closing = Instant::now();
        drop(engine);
        assert!(
            closing.elapsed() < Duration::from_secs(10),
            "closing does not wait for the read"
        );
        drop(release);
    }

    #[test]
    fn a_callback_that_finds_the_mix_busy_is_counted_as_a_gap() {
        let engine = AudioEngine::start(Listening::Caller);
        let mut player = Player::new(&engine.shared, RATE, 2);
        let mut out = vec![0.0f32; 512];
        player.fill(&mut out);
        assert_eq!(engine.output().underruns(), 0);
        let held = lock(&engine.shared.mixer);
        player.fill(&mut out);
        drop(held);
        assert_eq!(engine.output().underruns(), 1);
    }

    fn whole(frames: usize) -> Loaded {
        Loaded::Whole(Arc::new(Clip::new(&[&vec![0.1; frames]])))
    }

    #[test]
    fn over_its_budget_the_cache_drops_the_longest_unused_and_keeps_what_plays() {
        let mut sounds = Sounds::default();
        for name in ["playing", "old", "used"] {
            sounds.insert(name.into(), whole(1000));
        }
        let one = sounds.bytes / 3;
        let playing = match sounds.get(&"playing".into()) {
            Some(Loaded::Whole(clip)) => Arc::clone(clip),
            _ => unreachable!(),
        };
        sounds.get(&"used".into());
        sounds.trim(2 * one);
        assert!(sounds.get(&"old".into()).is_none());
        assert!(sounds.get(&"used".into()).is_some());
        sounds.trim(0);
        assert_eq!(sounds.entries.len(), 1);
        drop(playing);
        sounds.trim(0);
        assert_eq!((sounds.entries.len(), sounds.bytes), (0, 0));
    }
}
