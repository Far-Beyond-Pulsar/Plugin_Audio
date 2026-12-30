//! The microphones there are, for a player to choose from.
//!
//! A system knows them by a name, which stays the same from one start to the
//! next. Asking for them can take long, so a thread of its own does.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait};
use editor_task_queue::{ThreadRole, ThreadSpec};

/// How long the first who asks waits for the system's answer: a screen that is
/// filled once is filled with it.
const FIRST_ANSWER: Duration = Duration::from_millis(200);
/// How old an answer may be before the system is asked again.
const FRESH: Duration = Duration::from_secs(1);

/// The system's default microphone and its name.
pub fn default() -> Result<(cpal::Device, String), String> {
    let device = cpal::default_host()
        .default_input_device()
        .ok_or("the system has none")?;
    let name = name_of(&device);
    Ok((device, name))
}

/// The one called `name`, if it is there.
pub fn find(name: &str) -> Option<(cpal::Device, String)> {
    all().find(|(_, other)| other == name)
}

/// What the system calls `device`: the name ALSA opens it by, where that is used.
pub(crate) fn name_of(device: &cpal::Device) -> String {
    let name = if cfg!(any(
        target_os = "linux",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "netbsd"
    )) {
        device.id().map(|id| id.id().to_owned())
    } else {
        device.description().map(|about| about.name().to_owned())
    };
    name.unwrap_or_else(|_| "unnamed".to_owned())
}

/// Whether a stream that reports `error` has to be opened again. It goes on
/// after a gap in the sound, and without the priority it asked for.
pub(crate) fn is_over(error: &cpal::Error) -> bool {
    use cpal::ErrorKind::{RealtimeDenied, Xrun};
    !matches!(error.kind(), RealtimeDenied | Xrun)
}

fn all() -> impl Iterator<Item = (cpal::Device, String)> {
    let devices = cpal::default_host().devices();
    let devices = devices
        .inspect_err(|error| tracing::warn!("audio: the system names no microphones: {error}"));
    let devices = devices.into_iter().flatten();
    let named = devices.map(|device| {
        let name = name_of(&device);
        (device, name)
    });
    // Some systems have to open a device to say what it is.
    named.filter(|(device, name)| is_one(name) && device.supports_input())
}

/// Whether `name` is of a device. ALSA also has names for the sound server,
/// which is the default, however it is called.
fn is_one(name: &str) -> bool {
    const SERVERS: [&str; 5] = ["default", "pipewire", "pulse", "jack", "oss"];
    !(cfg!(target_os = "linux") && SERVERS.contains(&name))
}

#[derive(Default)]
struct Known {
    names: Vec<String>,
    /// When they were asked for last.
    since: Option<Instant>,
    is_asking: bool,
}

/// The names, as the system last gave them. Clones know the same.
#[derive(Clone, Default)]
pub struct Microphones(Arc<(Mutex<Known>, Condvar)>);

impl Microphones {
    /// Their names, and have the system asked again unless it just was.
    pub fn names(&self) -> Vec<String> {
        self.names_by(|| all().map(|(_, name)| name).collect())
    }

    /// [`names`](Self::names), as `ask` gives them.
    fn names_by(&self, ask: impl FnOnce() -> Vec<String> + Send + 'static) -> Vec<String> {
        let (_, answered) = &*self.0;
        let mut known = self.known();
        let is_first = known.since.is_none();
        let is_fresh = known.since.is_some_and(|since| since.elapsed() < FRESH);
        if !known.is_asking && !is_fresh {
            known.is_asking = true;
            let asked = self.clone();
            let thread = ThreadSpec::new("Pulsar-Audio-Microphones", ThreadRole::Io);
            let started =
                editor_task_queue::spawn_thread(thread.owner("audio_plugin"), move || {
                    asked.know(ask());
                });
            if let Err(error) = started {
                tracing::error!("audio: could not ask for the microphones: {error}");
                known.is_asking = false;
            }
        }
        if is_first {
            let waits = |known: &mut Known| known.is_asking;
            let waited = answered.wait_timeout_while(known, FIRST_ANSWER, waits);
            known = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        known.names.clone()
    }

    fn know(&self, names: Vec<String>) {
        let mut known = self.known();
        known.names.clear();
        for name in names {
            // Two alike cannot be told apart, and the first is opened.
            if !known.names.contains(&name) {
                known.names.push(name);
            }
        }
        known.since = Some(Instant::now());
        known.is_asking = false;
        self.0.1.notify_all();
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_who_asks_gets_an_answer_and_the_next_do_not_wait() {
        let microphones = Microphones::default();
        let two = || vec!["Desk".to_owned(), "Headset".to_owned(), "Desk".to_owned()];
        assert_eq!(microphones.names_by(two), ["Desk", "Headset"]);
        let not_yet = || -> Vec<String> { panic!("it was just asked") };
        assert_eq!(microphones.names_by(not_yet), ["Desk", "Headset"]);

        microphones.known().since = Instant::now().checked_sub(2 * FRESH);
        let slow = || {
            std::thread::sleep(Duration::from_millis(50));
            vec!["Desk".to_owned()]
        };
        assert_eq!(
            microphones.names_by(slow),
            ["Desk", "Headset"],
            "what is known"
        );
        let asked = Instant::now();
        while microphones.known().is_asking && asked.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(microphones.names(), ["Desk"]);
    }
}
