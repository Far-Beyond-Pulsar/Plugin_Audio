//! The player's microphone: opened while they can be heard by somebody, and
//! what it hears cleaned and packed ([`Talker`]).
//!
//! The device's thread gives the samples and does that work. A thread of the
//! engine's own opens and closes the device, which can take long, and opens
//! the next one when it fails or the system's default changes. The game's
//! thread only takes the packets ([`Microphone::take`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use editor_task_queue::{ServiceDescription, ServiceHandle, TaskContext, ThreadRole};
use quasar_audio::{MixerHandle, RATE, SpscConsumer};
use quasar_voice::{Clean, FRAME, Opens, Talker};

/// Packets that wait for the game, at most: half a second. A game that stands
/// still that long has nothing to say.
const MOST_WAITING: usize = 25;
/// How often the system's default device is looked at.
const DEVICE_CHECK: Duration = Duration::from_secs(2);
/// The longest wait before trying again to open a device.
const DEVICE_RETRY: Duration = Duration::from_secs(30);
/// How long a change to whether it is open may take to be seen.
const LOOK: Duration = Duration::from_millis(100);

/// What the game says to the thread and the device, and they to it.
#[derive(Default)]
struct Shared {
    is_wanted: AtomicBool,
    /// An [`Opens`].
    opens: AtomicU8,
    /// It is heard on speakers, which the microphone hears too.
    hears_game: AtomicBool,
    is_cleaned: AtomicBool,
    is_talking: AtomicBool,
    /// Bits of an `f32`.
    level: AtomicU32,
    /// Of the next packet ([`Talker::number`]).
    number: AtomicU32,
}

impl Shared {
    fn opens(&self) -> Opens {
        match self.opens.load(Ordering::Relaxed) {
            0 => Opens::Never,
            1 => Opens::WithSpeech,
            _ => Opens::Always,
        }
    }

    fn clean(&self) -> Clean {
        let is_cleaned = self.is_cleaned.load(Ordering::Relaxed);
        Clean {
            echo: self.hears_game.load(Ordering::Relaxed),
            noise: is_cleaned,
            loudness: is_cleaned,
        }
    }

    fn is_wanted(&self) -> bool {
        self.is_wanted.load(Ordering::Relaxed)
    }
}

/// What the game wants of the microphone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wants {
    pub opens: Opens,
    /// The game is heard on speakers.
    pub hears_game: bool,
    /// Noise is taken out, and voices are made as loud as each other.
    pub is_cleaned: bool,
}

enum Event {
    Failed(cpal::StreamError),
    Close,
}

/// The game's end of the microphone. Dropping it closes the device.
pub struct Microphone {
    shared: Arc<Shared>,
    since: Instant,
    mixer: MixerHandle,
    packets: Receiver<Vec<u8>>,
    /// For who listens to a device.
    sender: SyncSender<Vec<u8>>,
    events: Sender<Event>,
    service: Option<ServiceHandle<()>>,
}

/// Which 20 ms it is, `since` a microphone began to be used.
fn number(since: Instant) -> u32 {
    (since.elapsed().as_secs_f64() * f64::from(RATE) / FRAME as f64) as u32
}

/// Who takes the samples of one opened device.
pub struct Line {
    shared: Arc<Shared>,
    talker: Talker,
    /// What the game plays.
    game: Option<SpscConsumer<[f32; 2]>>,
    played: Vec<f32>,
    packets: SyncSender<Vec<u8>>,
}

impl Line {
    /// For the device that is used now, `since` the first one was.
    fn new(
        shared: &Arc<Shared>,
        since: Instant,
        mixer: &MixerHandle,
        rate: u32,
        to: SyncSender<Vec<u8>>,
    ) -> Self {
        let mut talker = Talker::new(rate);
        // Those who hear the player go by one clock, whatever the device.
        let last = shared.number.load(Ordering::Relaxed);
        talker.go_on_at(number(since).max(last));
        Self {
            shared: Arc::clone(shared),
            talker,
            game: mixer.tap(RATE as usize / 2),
            played: Vec::new(),
            packets: to,
        }
    }

    /// Take the next samples of the microphone, of one channel.
    pub fn take(&mut self, sound: &[f32]) {
        let shared = &self.shared;
        self.talker.set_opens(shared.opens());
        self.talker.set_clean(shared.clean());
        if let Some(game) = &mut self.game {
            self.played.clear();
            let played = std::iter::from_fn(|| game.pop());
            self.played
                .extend(played.map(|[left, right]| 0.5 * (left + right)));
            self.talker.hear(&self.played);
        }
        self.talker.say(sound, |packet| {
            // Full: the game stands still.
            let _ = self.packets.try_send(packet.to_vec());
        });
        let number = self.talker.number();
        shared.number.store(number, Ordering::Relaxed);
        let level = self.talker.level();
        shared.level.store(level.to_bits(), Ordering::Relaxed);
        let is_talking = self.talker.is_talking();
        shared.is_talking.store(is_talking, Ordering::Relaxed);
    }
}

impl Microphone {
    /// One that hears nothing yet. `mixer` is what the game plays through.
    pub fn new(mixer: MixerHandle) -> Self {
        let (sender, packets) = sync_channel(MOST_WAITING);
        let (events, _) = channel();
        Self {
            shared: Arc::default(),
            since: Instant::now(),
            mixer,
            packets,
            sender,
            events,
            service: None,
        }
    }

    /// For samples that come from elsewhere than a device.
    pub fn line(&self, rate: u32) -> Line {
        Line::new(
            &self.shared,
            self.since,
            &self.mixer,
            rate,
            self.sender.clone(),
        )
    }

    /// Have it as the game `wants` it; `None` closes it.
    pub fn want(&mut self, wants: Option<Wants>) {
        let shared = &self.shared;
        if let Some(wants) = wants {
            let opens = match wants.opens {
                Opens::Never => 0,
                Opens::WithSpeech => 1,
                Opens::Always => 2,
            };
            shared.opens.store(opens, Ordering::Relaxed);
            (shared.hears_game).store(wants.hears_game, Ordering::Relaxed);
            (shared.is_cleaned).store(wants.is_cleaned, Ordering::Relaxed);
        } else {
            // Nothing is sent from now on, however long closing it takes.
            shared.opens.store(0, Ordering::Relaxed);
        }
        shared.is_wanted.store(wants.is_some(), Ordering::Relaxed);
    }

    /// Open the system's microphone whenever it is wanted.
    pub fn listen(&mut self) {
        if self.service.is_some() || !self.shared.is_wanted() {
            return;
        }
        let (events, heard) = channel();
        self.events = events.clone();
        let (shared, mixer) = (Arc::clone(&self.shared), self.mixer.clone());
        let sender = self.sender.clone();
        let since = self.since;
        let line = move |rate| Line::new(&shared, since, &mixer, rate, sender.clone());
        let shared = Arc::clone(&self.shared);
        let name = "Pulsar-Audio-Microphone";
        let service = ServiceDescription::new("Microphone", "audio", name, ThreadRole::Service)
            .owner("audio_plugin")
            .heartbeat(Duration::from_secs(30));
        let started = editor_task_queue::spawn_service(service, move |ctx| {
            profiling::set_thread_name(name);
            device_thread(&shared, &line, &heard, &events, ctx);
        });
        self.service = started
            .inspect_err(|error| tracing::error!("could not start the {name} thread: {error}"))
            .ok();
    }

    /// The packets that are to be sent since the last call.
    pub fn take(&self) -> impl Iterator<Item = Vec<u8>> + '_ {
        self.packets.try_iter()
    }

    /// How loud the player speaks, from 0 to 1, while that is sent.
    pub fn talking(&self) -> Option<f32> {
        let shared = &self.shared;
        let is_talking = shared.is_wanted() && shared.is_talking.load(Ordering::Relaxed);
        is_talking.then(|| f32::from_bits(shared.level.load(Ordering::Relaxed)))
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        let _ = self.events.send(Event::Close);
        if let Some(service) = self.service.take() {
            let _ = service.join();
        }
    }
}

/// An open microphone. Dropping it closes the device.
struct Device {
    _stream: cpal::Stream,
    name: String,
    /// Ends after the stream.
    #[cfg(target_os = "ios")]
    _recording: crate::phone::Recording,
}

/// The system's default input and its name.
fn default_device() -> Result<(cpal::Device, String), String> {
    let device = cpal::default_host()
        .default_input_device()
        .ok_or("the system has none")?;
    let name = device.name().unwrap_or_else(|_| "unnamed".to_owned());
    Ok((device, name))
}

fn open_device(line: &impl Fn(u32) -> Line, failed: &Sender<Event>) -> Result<Device, String> {
    #[cfg(target_os = "ios")]
    let recording = crate::phone::Recording::begin();
    let (device, name) = default_device()?;
    let config = device
        .default_input_config()
        .map_err(|error| error.to_string())?;
    use cpal::SampleFormat as Format;
    let build = match config.sample_format() {
        Format::F32 => build_stream::<f32>,
        Format::F64 => build_stream::<f64>,
        Format::I8 => build_stream::<i8>,
        Format::I16 => build_stream::<i16>,
        Format::I24 => build_stream::<cpal::I24>,
        Format::I32 => build_stream::<i32>,
        Format::U8 => build_stream::<u8>,
        Format::U16 => build_stream::<u16>,
        Format::U32 => build_stream::<u32>,
        other => return Err(format!("'{name}' gives {other} samples")),
    };
    let line = line(config.sample_rate().0);
    let stream = build(&device, &config.config(), line, failed.clone())
        .map_err(|error| error.to_string())?;
    stream.play().map_err(|error| error.to_string())?;
    tracing::info!(
        "audio: listening to '{name}', {} channels at {} Hz",
        config.channels(),
        config.sample_rate().0
    );
    Ok(Device {
        _stream: stream,
        name,
        #[cfg(target_os = "ios")]
        _recording: recording,
    })
}

fn build_stream<T: cpal::SizedSample>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut line: Line,
    failed: Sender<Event>,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    f32: cpal::FromSample<T>,
{
    let channels = usize::from(config.channels.max(1));
    let mut mono = Vec::new();
    device.build_input_stream(
        config,
        move |sound: &[T], _: &cpal::InputCallbackInfo| {
            profiling::profile_scope!("Audio::Microphone");
            mono.clear();
            mono.extend(sound.chunks_exact(channels).map(|frame| {
                let sum: f32 = frame.iter().map(|sample| sample.to_sample::<f32>()).sum();
                sum / channels as f32
            }));
            line.take(&mono);
        },
        move |error| {
            let _ = failed.send(Event::Failed(error));
        },
        None,
    )
}

/// Keeps the microphone open while it is wanted and there is one.
fn device_thread(
    shared: &Shared,
    line: &impl Fn(u32) -> Line,
    events: &Receiver<Event>,
    failed: &Sender<Event>,
    ctx: &TaskContext,
) {
    let mut device: Option<Device> = None;
    let mut retry = DEVICE_CHECK;
    let mut check = Instant::now();
    #[cfg(target_os = "android")]
    let mut players = crate::phone::Microphone::default();
    #[cfg(target_os = "android")]
    let mut is_allowed = |is_open: bool| is_open || players.is_allowed();
    // Elsewhere the system asks, and gives silence until they agreed.
    #[cfg(not(target_os = "android"))]
    let is_allowed = |_: bool| true;
    loop {
        ctx.heartbeat();
        if !shared.is_wanted() {
            if device.take().is_some() {
                tracing::info!("audio: the microphone is closed");
            }
            (retry, check) = (DEVICE_CHECK, Instant::now());
        } else if Instant::now() >= check && !is_allowed(device.is_some()) {
            check = Instant::now() + DEVICE_CHECK;
        } else if Instant::now() >= check {
            let gone = device
                .as_ref()
                .is_some_and(|open| default_device().is_ok_and(|(_, name)| name != open.name));
            if gone {
                tracing::info!("audio: the system's microphone changed");
                device = None;
            }
            if device.is_none() {
                match open_device(line, failed) {
                    Ok(open) => {
                        device = Some(open);
                        retry = DEVICE_CHECK;
                    }
                    Err(error) => {
                        if retry == DEVICE_CHECK {
                            tracing::warn!("audio: no microphone, others hear nothing: {error}");
                        }
                        retry = (retry * 2).min(DEVICE_RETRY);
                    }
                }
            }
            let wait = if device.is_some() {
                DEVICE_CHECK
            } else {
                retry
            };
            check = Instant::now() + wait;
        }
        if device.is_none() {
            shared.is_talking.store(false, Ordering::Relaxed);
        }
        ctx.set_phase(match (&device, shared.is_wanted()) {
            (Some(_), _) => "Listening",
            (None, true) => "No microphone",
            (None, false) => "Closed",
        });
        ctx.set_idle(true);
        let event = events.recv_timeout(LOOK);
        ctx.set_idle(false);
        match event {
            Ok(Event::Failed(error)) => {
                tracing::warn!("audio: the microphone failed, reopening: {error}");
                device = None;
                retry = DEVICE_CHECK;
                check = Instant::now();
            }
            Ok(Event::Close) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_device_goes_on_with_the_count_of_the_one_before() {
        let (_mixer, handle) = quasar_audio::Mixer::new(1);
        let microphone = Microphone::new(handle);
        let mut first = microphone.line(RATE);
        first.take(&vec![0.0; RATE as usize]);
        let last = first.talker.number();
        assert!(last >= 50, "{last}");
        let other = microphone.line(44_100);
        assert!(other.talker.number() >= last);
    }
}
