//! The waves of a piece's recordings, read once each.

use std::collections::HashMap;
use std::sync::Arc;

use audio_component::engine;
use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::*;
use quasar_audio::Overview;
use ui::ActiveTheme as _;
use ui_common::in_task::InTask as _;

#[derive(Default)]
pub struct Waves(HashMap<String, Wave>);

enum Wave {
    Reading(#[expect(dead_code)] Task<()>),
    Read(Arc<Overview>),
    Unreadable,
}

impl Waves {
    /// Read those of `files` that were not yet, and forget all others. `of`
    /// is where `P` has its waves.
    pub fn read<'a, P: 'static>(
        &mut self,
        files: impl Iterator<Item = &'a str>,
        of: fn(&mut P) -> &mut Self,
        cx: &mut Context<P>,
    ) {
        let mut before = std::mem::take(&mut self.0);
        for file in files {
            let wave = before.remove(file).unwrap_or_else(|| {
                let (asset, read) = (file.to_owned(), file.to_owned());
                Wave::Reading(cx.in_task(
                    TaskDescription::new(
                        format!("Read the wave of {file}"),
                        "audio",
                        TaskDuration::Short,
                    ),
                    move |_| engine::open(&asset).map(|reader| Arc::new(reader.overview())),
                    move |this, wave, cx| {
                        let wave = match wave {
                            Ok(wave) if !wave.levels.is_empty() => Wave::Read(wave),
                            _ => Wave::Unreadable,
                        };
                        if let Some(held) = of(this).0.get_mut(&read) {
                            *held = wave;
                        }
                        cx.notify();
                    },
                ))
            });
            self.0.insert(file.to_owned(), wave);
        }
    }

    pub fn of(&self, file: &str) -> Option<&Arc<Overview>> {
        match self.0.get(file)? {
            Wave::Read(wave) => Some(wave),
            Wave::Reading(_) | Wave::Unreadable => None,
        }
    }

    /// Whether the file cannot be played.
    pub fn is_unreadable(&self, file: &str) -> bool {
        matches!(self.0.get(file), Some(Wave::Unreadable))
    }
}

/// A stretch of a section as it is drawn: from its pickup on, in seconds.
#[derive(Clone)]
pub struct Strip {
    pub wave: Option<Arc<Overview>>,
    pub pickup: f64,
    /// From the first bar to the end of the last.
    pub long: f64,
    /// All that is shown, the pickup and what rings on with it.
    pub shown: f64,
    pub beat: f64,
    pub beats: u32,
    /// From the first bar on.
    pub playhead: Option<f64>,
}

impl Strip {
    /// Where the second `at` of the section is, 0 to 1.
    fn place(&self, at: f64) -> f32 {
        ((at + self.pickup) / self.shown).clamp(0.0, 1.0) as f32
    }

    /// The bars that begin in it, each so many as they are to have room, by
    /// their numbers from 1.
    fn bars(&self, most: usize) -> impl Iterator<Item = (usize, f32)> {
        let bar = self.beat * f64::from(self.beats);
        let count = ((self.long / bar) - 1e-6).ceil().max(1.0) as usize;
        let step = count.div_ceil(most).next_power_of_two();
        let bars = (0..count).step_by(step);
        bars.map(move |n| (n + 1, self.place(n as f64 * bar)))
    }

    /// The numbers of its bars.
    pub fn ruler(&self, cx: &App) -> Div {
        let numbers = self.bars(16).map(|(bar, at)| {
            div()
                .absolute()
                .left(relative(at))
                .pl(px(3.0))
                .child(bar.to_string())
        });
        div()
            .relative()
            .flex_1()
            .h(px(16.0))
            .text_size(px(10.0))
            .text_color(cx.theme().muted_foreground)
            .children(numbers)
    }

    /// The wave over its beats, so much of its color as `strength` says.
    pub fn drawn(self, strength: f32, cx: &App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let color = theme.primary.opacity(strength);
        let (line, playhead) = (theme.border, theme.foreground);
        let beyond = theme.muted.opacity(0.5);
        let paint = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
            let width = f32::from(bounds.size.width);
            let half = f32::from(bounds.size.height) / 2.0 - 2.0;
            let mut block = |from: f32, wide: f32, color: Hsla| {
                let at = point(bounds.left() + px(from), bounds.top());
                let size = size(px(wide), bounds.size.height);
                window.paint_quad(fill(Bounds::new(at, size), color));
            };
            let (first, end) = (self.place(0.0) * width, self.place(self.long) * width);
            block(0.0, first, beyond);
            block(end, width - end, beyond);
            for (_, at) in self.bars((width / 6.0) as usize + 1) {
                block(at * width, 1.0, line);
            }
            let beat = (self.beat / self.shown) as f32 * width;
            if beat >= 10.0 {
                for n in 0..((end - first) / beat) as usize {
                    block(first + n as f32 * beat, 1.0, line.opacity(0.4));
                }
            }
            if let Some(at) = self.playhead {
                block(self.place(at) * width, 2.0, playhead);
            }
            let Some(wave) = &self.wave else {
                return;
            };
            let wide = (wave.seconds / self.shown) as f32 * width;
            let middle = f32::from(bounds.center().y);
            for (n, [low, high]) in wave.columns((wide / 3.0) as usize).enumerate() {
                // Quiet sound still shows as a line.
                let (top, bottom) = ((high * half).max(0.5), (-low * half).max(0.5));
                let at = point(bounds.left() + px(n as f32 * 3.0), px(middle - top));
                let size = size(px(2.0), px(top + bottom));
                window.paint_quad(fill(Bounds::new(at, size), color));
            }
        };
        canvas(|_, _, _| (), paint).flex_1().h_full()
    }
}
