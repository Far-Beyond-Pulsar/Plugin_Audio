//! The project's mixer as a session plays through it: a [`Desk`] made of its
//! file, and the controls scripts and the editor reach it by.

use std::collections::HashMap;
use std::sync::Arc;

use quasar_audio::{Bus, BusControl, Change, Compressor, Desk, Duck, Mix, MixControl, Range, Tone};

use crate::component::Wanted;
use crate::mixer::{self, CompressorFile, MixerFile};

/// How a session knows a bus or a mix: its name in lower case.
fn key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// A session's buses and mixes. They outlive the desks they are on: a name
/// that comes back finds its control again.
pub(crate) struct Mixing {
    pub file: Arc<MixerFile>,
    /// The name of the project's file, to tell when another is chosen.
    named: String,
    /// [`mixer::changes`] when it was read.
    read_at: u64,
    /// By name. The first bus of the file is number 0, whatever its name.
    buses: HashMap<String, Arc<BusControl>>,
    mixes: HashMap<String, Arc<MixControl>>,
    master: Arc<BusControl>,
    wanted: Wanted,
}

impl Mixing {
    /// The default mixer.
    pub fn new() -> Self {
        Self {
            file: Arc::default(),
            named: String::new(),
            read_at: u64::MAX,
            buses: HashMap::new(),
            mixes: HashMap::new(),
            master: BusControl::new(0),
            wanted: Wanted::default(),
        }
    }

    /// The desk of the project's mixer, when it is another than before.
    pub fn follow(&mut self, named: &str) -> Option<Desk> {
        let changes = mixer::changes();
        if self.read_at == changes && self.named == named {
            return None;
        }
        self.read_at = changes;
        named.clone_into(&mut self.named);
        let file = mixer::load(named);
        Some(self.play_through(file))
    }

    fn play_through(&mut self, file: Arc<MixerFile>) -> Desk {
        self.file = file;
        let desk = self.desk();
        self.want(self.wanted.clone());
        desk
    }

    /// What scripts want of it.
    pub fn want(&mut self, wanted: Wanted) {
        self.wanted = wanted;
        let volume = |name: &str| {
            let volume = self.wanted.volumes.get(&key(name)).copied();
            volume.filter(|volume| volume.is_finite())
        };
        for (name, bus) in &self.buses {
            bus.set_volume(volume(name).unwrap_or(1.0));
        }
        let master = self.file.buses.first().map_or("", |bus| &bus.name);
        self.master.set_volume(volume(master).unwrap_or(1.0));
        let tried = |name: &str| {
            let mut tried = self.file.mixes.iter().filter(|mix| mix.tried);
            tried.any(|mix| key(&mix.name) == name)
        };
        for (name, mix) in &self.mixes {
            mix.set_on(self.wanted.mixes.contains(name) || tried(name));
        }
        for name in &self.wanted.mixes {
            if !self.mixes.contains_key(name) {
                tracing::warn!("audio: the project's mixer has no saved mix '{name}'");
            }
        }
    }

    /// The number voices know the bus called `name` by. One the mixer does
    /// not have is heard through its first, until it has it.
    pub fn id(&mut self, name: &str) -> u32 {
        if name.trim().is_empty() || self.file.bus(name) == Some(0) {
            return 0;
        }
        let known = self.file.bus(name).is_some();
        let count = self.buses.len() as u32;
        let bus = self.buses.entry(key(name)).or_insert_with(|| {
            if !known {
                tracing::warn!(
                    "audio: the project's mixer has no bus '{name}'; what plays into it is heard \
                     through the first bus"
                );
            }
            BusControl::new(count + 1)
        });
        bus.id()
    }

    /// The control of the bus at `at` in the file.
    pub fn bus(&self, at: usize) -> &Arc<BusControl> {
        match self.file.buses.get(at) {
            Some(bus) if at > 0 => self.buses.get(&key(&bus.name)).unwrap_or(&self.master),
            _ => &self.master,
        }
    }

    pub fn mix(&self, name: &str) -> Option<&Arc<MixControl>> {
        self.mixes.get(&key(name))
    }

    fn desk(&mut self) -> Desk {
        let file = Arc::clone(&self.file);
        for bus in file.buses.iter().skip(1) {
            self.id(&bus.name);
        }
        let order = file.in_order();
        let buses = (0..order.len()).map(|place| {
            let bus = &file.buses[order[place].0];
            Bus {
                control: Arc::clone(self.bus(order[place].0)),
                parent: file.place_of_parent(&order, place),
                volume: decibels(bus.volume),
                muted: bus.muted,
                range: range(bus.high_pass, bus.low_pass),
                tone: Tone {
                    low: tone(bus.low),
                    middle: tone(bus.middle),
                    middle_hz: finite(bus.middle_hz, 1_000.0).clamp(20.0, 20_000.0),
                    high: tone(bus.high),
                },
                compressor: bus.compressor.as_ref().map(compressor),
            }
        });
        let buses: Vec<Bus> = buses.collect();
        let place = |name: &str| {
            let at = file.bus(name)?;
            order.iter().position(|(there, _)| *there == at)
        };
        let mut mixes = Vec::new();
        for mix in &file.mixes {
            let control = self.mixes.entry(key(&mix.name)).or_default();
            let changes = mix.changes.iter().filter_map(|change| {
                Some(Change {
                    bus: place(&change.bus)?,
                    volume: decibels(change.volume),
                    range: range(change.high_pass, change.low_pass),
                    pauses: change.pauses,
                })
            });
            mixes.push(Mix {
                control: Arc::clone(control),
                changes: changes.collect(),
                fade_in: seconds(mix.fade_in),
                fade_out: seconds(mix.fade_out),
            });
        }
        let ducking = file.ducking.iter().filter_map(|duck| {
            Some(Duck {
                listens: place(&duck.listens)?,
                lowers: place(&duck.lowers)?,
                by: finite(duck.by, 0.0).clamp(0.0, 80.0),
                above: finite(duck.above, 0.0).clamp(-80.0, 0.0),
                attack: seconds(duck.attack),
                hold: seconds(duck.hold),
                release: seconds(duck.release),
            })
        });
        Desk::new(buses, mixes, ducking.collect())
    }
}

// A file is written by people and tools: what is out of range is brought in.

fn finite(value: f32, otherwise: f32) -> f32 {
    if value.is_finite() { value } else { otherwise }
}

fn decibels(value: f32) -> f32 {
    finite(value, 0.0).clamp(*mixer::VOLUME.start(), *mixer::VOLUME.end())
}

fn tone(value: f32) -> f32 {
    finite(value, 0.0).clamp(-24.0, 24.0)
}

fn seconds(value: f32) -> f32 {
    finite(value, 0.0).clamp(0.0, 60.0)
}

fn range(high_pass: f32, low_pass: f32) -> Range {
    let (lowest, highest) = mixer::OPEN;
    Range {
        high_pass: finite(high_pass, lowest).clamp(lowest, highest),
        low_pass: finite(low_pass, highest).clamp(lowest, highest),
    }
}

fn compressor(file: &CompressorFile) -> Compressor {
    Compressor {
        above: finite(file.above, 0.0).clamp(-80.0, 0.0),
        ratio: finite(file.ratio, 1.0).clamp(1.0, 100.0),
        attack: seconds(file.attack),
        release: seconds(file.release),
        makeup: finite(file.makeup, 0.0).clamp(0.0, 24.0),
    }
}
