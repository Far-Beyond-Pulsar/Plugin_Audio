//! How long a sound file is and what its waveform looks like, read once in an
//! editor task and kept for whoever draws or lays out clips.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use editor_task_queue::{TaskDescription, TaskDuration};
use pulsar_timeline::Peak;
use quasar_audio::Overview;

use crate::engine;

/// Most levels kept, of 8 bytes each: some hours of sound. The longest unused
/// go first.
const MOST_LEVELS: usize = 2_000_000;

#[derive(Default)]
struct Shape {
    /// From the file's header, before all of it is read.
    seconds: Option<f64>,
    whole: Option<Arc<Overview>>,
    failed: bool,
    used: u64,
}

#[derive(Default)]
struct Shapes {
    /// The project the paths are in.
    project: Option<String>,
    files: HashMap<String, Shape>,
    clock: u64,
}

impl Shapes {
    fn trim(&mut self, keep: &str) {
        let size = |shape: &Shape| shape.whole.as_ref().map_or(0, |whole| whole.levels.len());
        let mut levels: usize = self.files.values().map(size).sum();
        while levels > MOST_LEVELS {
            let oldest = self
                .files
                .iter()
                .filter(|(file, shape)| file.as_str() != keep && shape.whole.is_some())
                .min_by_key(|(_, shape)| shape.used)
                .map(|(file, _)| file.clone());
            let Some(shape) = oldest.and_then(|file| self.files.remove(&file)) else {
                return;
            };
            levels -= size(&shape);
        }
    }
}

static SHAPES: LazyLock<Mutex<Shapes>> = LazyLock::new(Mutex::default);

fn lock() -> MutexGuard<'static, Shapes> {
    SHAPES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What is known of `asset`. It is read if nobody asked yet.
fn ask<T>(asset: &str, answer: impl FnOnce(&Shape) -> T) -> T {
    let project = engine_state::get_project_path().map(|path| path.to_string());
    let mut shapes = lock();
    if shapes.project != project {
        shapes.files.clear();
        shapes.project = project;
    }
    shapes.clock += 1;
    let clock = shapes.clock;
    if !shapes.files.contains_key(asset) {
        read(asset.to_owned());
    }
    let shape = shapes.files.entry(asset.to_owned()).or_default();
    shape.used = clock;
    answer(shape)
}

fn read(asset: String) {
    let title = format!("Reading {asset}");
    let description = TaskDescription::new(title, "audio", TaskDuration::Short);
    // A file whose read panics or is cancelled is failed, as one that does not
    // open: not waited for, and read again once it is written.
    let unread = asset.clone();
    let unsent = editor_task_queue::OnDrop::new(move || {
        if let Some(shape) = lock().files.get_mut(&unread) {
            shape.failed = true;
        }
    });
    editor_task_queue::global().submit(description, move |_| {
        let set = |change: &dyn Fn(&mut Shape)| {
            let mut shapes = lock();
            if let Some(shape) = shapes.files.get_mut(&asset) {
                change(shape);
            }
            shapes.trim(&asset);
        };
        let opened = engine::open(&asset);
        let result = match opened {
            Ok(reader) => {
                let seconds = reader.info().seconds();
                set(&|shape| shape.seconds = seconds);
                let whole = Arc::new(reader.overview());
                set(&|shape| {
                    shape.seconds = shape.seconds.or(Some(whole.seconds));
                    shape.whole = Some(Arc::clone(&whole));
                });
                Ok(())
            }
            Err(error) => {
                set(&|shape| shape.failed = true);
                Err(error)
            }
        };
        unsent.disarm();
        result
    });
}

pub(super) fn length(asset: &str) -> Option<f64> {
    ask(asset, |shape| shape.seconds)
}

pub(super) fn peaks(asset: &str, columns: usize, out: &mut Vec<Peak>) -> bool {
    out.clear();
    let Some(whole) = ask(asset, |shape| shape.whole.clone()) else {
        return false;
    };
    let columns = whole.columns(columns);
    out.extend(columns.map(|[min, max]| Peak { min, max }));
    true
}

/// `path` was written: what was read of it is read again when asked for.
/// Whether anything was.
pub fn file_changed(path: &Path) -> bool {
    let mut shapes = lock();
    let before = shapes.files.len();
    shapes.files.retain(|file, _| !path.ends_with(file));
    shapes.files.len() != before
}
