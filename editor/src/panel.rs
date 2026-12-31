//! A sound file's tab: its wave, and playing it from any place in it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use audio_component::engine::{self, AudioEngine, Listening, PlayCommand};
use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use quasar_audio::{Overview, Placed, SoundInfo, Start, VoiceControl};
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::dock::{Panel, PanelEvent};
use ui::slider::{Slider, SliderEvent, SliderState};
use ui::{
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use ui_common::in_task::InTask as _;

use crate::fields::decibels;

/// How often the playhead moves.
const FRAME: Duration = Duration::from_millis(33);
/// How often a tab looks whether its file was written.
const LOOK_AGAIN: Duration = Duration::from_millis(500);

/// What is known of the file.
enum Contents {
    Reading,
    Sound(SoundInfo, Arc<Overview>),
    Unreadable(String),
}

/// The sound as it is being heard.
struct Playing {
    control: Arc<VoiceControl>,
    paused: bool,
    /// Moves the playhead; ends with the sound.
    _follow: Task<()>,
}

pub struct SoundPanel {
    path: PathBuf,
    focus: FocusHandle,
    contents: Contents,
    /// Opened with the first play and kept while the tab is.
    engine: Option<AudioEngine>,
    playing: Option<Playing>,
    /// Seconds into the sound: where it is, or will start.
    at: f64,
    looping: bool,
    volume: Entity<SliderState>,
    /// Where the wave was last drawn, to tell what a click on it means.
    wave: Bounds<Pixels>,
    reading: Task<()>,
    /// Reads the file again once it was written.
    _watching: Task<()>,
    _volume_changes: Subscription,
}

impl SoundPanel {
    pub fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(1.0)
                .step(0.01)
                .default_value(1.0)
        });
        let reading = Self::read(&path, cx);
        let watching = cx.spawn(async move |this, cx| {
            let mut seen = engine::changes();
            loop {
                cx.background_executor().timer(LOOK_AGAIN).await;
                let now = engine::changes();
                if std::mem::replace(&mut seen, now) != now {
                    let read_again = this.update(cx, |this, cx| {
                        this.reading = Self::read(&this.path, cx);
                    });
                    if read_again.is_err() {
                        return;
                    }
                }
            }
        });
        Self {
            path,
            focus: cx.focus_handle(),
            contents: Contents::Reading,
            engine: None,
            playing: None,
            at: 0.0,
            looping: false,
            _volume_changes: cx.subscribe(&volume, |this, _, _: &SliderEvent, cx| {
                if let Some(playing) = &this.playing {
                    playing.control.place(this.gain(cx));
                }
            }),
            volume,
            wave: Bounds::default(),
            reading,
            _watching: watching,
        }
    }

    /// Read what is shown of the file at `path`.
    fn read(path: &Path, cx: &mut Context<Self>) -> Task<()> {
        let name = file_name(path);
        let asset = path.to_string_lossy().into_owned();
        cx.in_task(
            TaskDescription::new(format!("Read sound: {name}"), "audio", TaskDuration::Short),
            move |_| {
                engine::open(&asset).map(|reader| (reader.info(), Arc::new(reader.overview())))
            },
            |this, read, cx| {
                this.contents = match read {
                    Ok((info, overview)) if !overview.levels.is_empty() => {
                        Contents::Sound(info, overview)
                    }
                    Ok(_) => Contents::Unreadable(t!("Audio.Empty").to_string()),
                    Err(error) => Contents::Unreadable(error),
                };
                cx.notify();
            },
        )
    }

    fn seconds(&self) -> f64 {
        match &self.contents {
            Contents::Sound(_, overview) => overview.seconds,
            _ => 0.0,
        }
    }

    /// The slider as loudness: evenly spaced to the ear, not to the number.
    fn gain(&self, cx: &App) -> Placed {
        Placed::centred(self.volume.read(cx).value().end().powi(2))
    }

    fn is_heard(&self) -> bool {
        self.playing.as_ref().is_some_and(|playing| !playing.paused)
    }

    /// Play from where the playhead is.
    fn start(&mut self, cx: &mut Context<Self>) {
        if self.seconds() <= 0.0 {
            return;
        }
        if self.at >= self.seconds() {
            self.at = 0.0;
        }
        self.silence();
        let control = VoiceControl::new(self.gain(cx), 1.0, 1.0);
        let engine = self
            .engine
            .get_or_insert_with(|| AudioEngine::start(Listening::Device));
        engine.hold(false);
        engine.play(PlayCommand {
            asset: self.path.to_string_lossy().into_owned().into(),
            control: Arc::clone(&control),
            start: Start {
                looping: self.looping,
                from: self.at,
                ..Start::default()
            },
            after: None,
        });
        let follow = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FRAME).await;
                let goes_on = this.update(cx, |this, cx| this.follow(cx));
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        });
        self.playing = Some(Playing {
            control,
            paused: false,
            _follow: follow,
        });
        cx.notify();
    }

    /// Bring the playhead to where the sound is. `false` once it has ended.
    fn follow(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(playing) = &self.playing else {
            return false;
        };
        let ended = playing.control.is_finished();
        // Before the file is open the sound has no place yet.
        let at = playing.control.seconds().max(0.0);
        let at = if ended {
            0.0
        } else if self.looping {
            at % self.seconds().max(0.001)
        } else {
            at
        };
        if at != self.at || ended {
            self.at = at;
            cx.notify();
        }
        if ended {
            self.playing = None;
        }
        !ended
    }

    fn silence(&mut self) {
        if let Some(playing) = self.playing.take() {
            playing.control.stop(0.0);
        }
    }

    fn play_or_pause(&mut self, cx: &mut Context<Self>) {
        match (&mut self.playing, &self.engine) {
            (Some(playing), Some(engine)) => {
                playing.paused = !playing.paused;
                engine.hold(playing.paused);
                cx.notify();
            }
            _ => self.start(cx),
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.silence();
        self.at = 0.0;
        cx.notify();
    }

    fn toggle_loop(&mut self, cx: &mut Context<Self>) {
        self.looping = !self.looping;
        // How a sound ends is settled when it starts.
        if self.is_heard() {
            self.start(cx);
        }
        cx.notify();
    }

    /// Move the playhead to `x` in the window, and play on from there.
    fn seek(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let width = self.wave.size.width;
        if width <= px(0.0) {
            return;
        }
        let share = ((x - self.wave.left()) / width).clamp(0.0, 1.0);
        self.at = f64::from(share) * self.seconds();
        if self.is_heard() {
            self.start(cx);
        } else {
            // A paused sound goes on from the new place when it is played.
            self.silence();
        }
        cx.notify();
    }

    fn header(&self, cx: &App) -> impl IntoElement {
        let about = match &self.contents {
            Contents::Sound(info, overview) => {
                let channels = match info.channels {
                    1 => t!("Audio.Mono"),
                    2 => t!("Audio.Stereo"),
                    count => t!("Audio.Channels", count = count),
                };
                let about = format!("{channels}, {} kHz", info.file_rate as f32 / 1000.0);
                match overview.loudness {
                    Some(loudness) => {
                        let measured = t!(
                            "Audio.Loudness",
                            loudness = decibels(loudness.whole),
                            peak = decibels(loudness.true_peak)
                        );
                        format!("{about}. {measured}")
                    }
                    None => about,
                }
            }
            _ => String::new(),
        };
        h_flex()
            .px_4()
            .py_3()
            .gap_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(Icon::new(IconName::MusicNote))
            .child(div().font_semibold().child(file_name(&self.path)))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(about),
            )
    }

    fn wave(&self, overview: &Arc<Overview>, cx: &mut Context<Self>) -> impl IntoElement {
        let overview = Arc::clone(overview);
        let share = (self.at / overview.seconds.max(0.001)) as f32;
        let (played, ahead) = (cx.theme().accent, cx.theme().muted_foreground.opacity(0.6));
        let playhead = cx.theme().foreground;
        let panel = cx.entity().downgrade();
        div()
            .id("wave")
            .debug_selector(|| "wave".to_owned())
            .flex_1()
            .min_h(px(80.0))
            .m_4()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.seek(event.position.x, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button == Some(MouseButton::Left) {
                    this.seek(event.position.x, cx);
                }
            }))
            .child(
                canvas(
                    move |bounds, _, cx| {
                        _ = panel.update(cx, |this, _| this.wave = bounds);
                    },
                    move |bounds, (), window, _| {
                        let width = f32::from(bounds.size.width);
                        let columns = (width / 3.0) as usize;
                        let (middle, half) = (
                            f32::from(bounds.center().y),
                            f32::from(bounds.size.height) / 2.0,
                        );
                        for (i, [low, high]) in overview.columns(columns).enumerate() {
                            // Quiet sound still shows as a line.
                            let top = (high * half).max(0.5);
                            let bottom = (-low * half).max(0.5);
                            let color = if (i as f32 + 0.5) < share * columns as f32 {
                                played
                            } else {
                                ahead
                            };
                            let at = point(bounds.left() + px(i as f32 * 3.0), px(middle - top));
                            window.paint_quad(fill(
                                Bounds::new(at, size(px(2.0), px(top + bottom))),
                                color,
                            ));
                        }
                        let at = point(bounds.left() + px(share * width), bounds.top());
                        window.paint_quad(fill(
                            Bounds::new(at, size(px(1.0), bounds.size.height)),
                            playhead,
                        ));
                    },
                )
                .size_full(),
            )
    }

    fn controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (icon, tip) = if self.is_heard() {
            (IconName::Pause, t!("Audio.Pause"))
        } else {
            (IconName::Play, t!("Audio.Play"))
        };
        h_flex()
            .px_4()
            .py_3()
            .gap_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("play")
                    .primary()
                    .icon(icon)
                    .tooltip(tip.to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.play_or_pause(cx))),
            )
            .child(
                Button::new("stop")
                    .ghost()
                    .icon(IconName::Square)
                    .tooltip(t!("Audio.Stop").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            )
            .child(
                Button::new("loop")
                    .ghost()
                    .icon(IconName::Repeat)
                    .selected(self.looping)
                    .tooltip(t!("Audio.Loop").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_loop(cx))),
            )
            .child(
                div()
                    .px_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("{} / {}", clock(self.at), clock(self.seconds()))),
            )
            .child(div().flex_1())
            .child(Icon::new(IconName::SoundHigh).small())
            .child(div().w(px(120.0)).child(Slider::new(&self.volume)))
    }
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `1:02.4`.
fn clock(seconds: f64) -> String {
    let tenths = (seconds.max(0.0) * 10.0) as u64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

impl EventEmitter<PanelEvent> for SoundPanel {}

impl Focusable for SoundPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for SoundPanel {
    fn panel_name(&self) -> &'static str {
        "sound"
    }

    fn title(&self, _: &Window, _: &App) -> AnyElement {
        file_name(&self.path).into_any_element()
    }

    fn tab_icon(&self, _: &App) -> Option<IconName> {
        Some(IconName::MusicNote)
    }
}

impl Render for SoundPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let message = |text: String| {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p_4()
                .text_color(cx.theme().muted_foreground)
                .child(text)
        };
        let body = match &self.contents {
            Contents::Reading => message(t!("Audio.Reading").to_string()).into_any_element(),
            Contents::Unreadable(why) => {
                message(t!("Audio.Unreadable", why = why).to_string()).into_any_element()
            }
            Contents::Sound(_, overview) => {
                let overview = Arc::clone(overview);
                self.wave(&overview, cx).into_any_element()
            }
        };
        let is_sound = matches!(self.contents, Contents::Sound(..));
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .bg(cx.theme().background)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "space" {
                    cx.stop_propagation();
                    this.play_or_pause(cx);
                }
            }))
            .child(self.header(cx))
            .child(body)
            .when(is_sound, |tab| tab.child(self.controls(cx)))
    }
}

#[cfg(test)]
mod tests {
    // GPUI's glob brings a `test` of its own.
    use core::prelude::v1::test;
    use std::time::Instant;

    use super::*;

    /// Two seconds of silence: whoever runs the test hears nothing of it.
    fn silence(path: &std::path::Path) {
        let bytes = 2 * 48_000 * 2u32;
        let mut file = b"RIFF".to_vec();
        file.extend((36 + bytes).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16u32.to_le_bytes());
        file.extend([1, 0, 1, 0]);
        file.extend(48_000u32.to_le_bytes());
        file.extend(96_000u32.to_le_bytes());
        file.extend([2, 0, 16, 0]);
        file.extend(b"data");
        file.extend(bytes.to_le_bytes());
        file.resize(file.len() + bytes as usize, 0);
        engine_fs::virtual_fs::write_file(path, &file).unwrap();
    }

    fn until(
        panel: &Entity<SoundPanel>,
        cx: &mut VisualTestContext,
        what: &str,
        done: impl Fn(&SoundPanel) -> bool,
    ) {
        let give_up = Instant::now() + Duration::from_secs(30);
        while !panel.read_with(cx, |panel, _| done(panel)) {
            assert!(Instant::now() < give_up, "never: {what}");
            std::thread::sleep(Duration::from_millis(5));
            cx.executor().advance_clock(FRAME);
            cx.run_until_parked();
        }
        cx.update(|window, cx| window.draw(cx).clear());
    }

    #[gpui::test]
    fn a_click_on_the_wave_moves_the_playhead_and_space_plays_from_there(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quiet.wav");
        silence(&path);
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        // The file is read by a worker thread.
        cx.executor().allow_parking();
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let panel = cx.new(|cx| SoundPanel::new(path, cx));
            made = Some(panel.clone());
            ui::Root::new(panel.into(), window, cx)
        });
        let panel = made.unwrap();
        until(&panel, cx, "the file is read", |panel| {
            matches!(panel.contents, Contents::Sound(..))
        });
        assert_eq!(panel.read_with(cx, |panel, _| panel.seconds()), 2.0);

        let wave = cx.debug_bounds("wave").expect("the wave is drawn");
        cx.simulate_click(wave.center(), Modifiers::default());
        let at = panel.read_with(cx, |panel, _| panel.at);
        assert!((at - 1.0).abs() < 0.02, "{at}");
        assert!(!panel.read_with(cx, |panel, _| panel.is_heard()));

        cx.simulate_keystrokes("space");
        until(&panel, cx, "it plays on", |panel| panel.at > at + 0.1);
        cx.simulate_keystrokes("space");
        assert!(!panel.read_with(cx, |panel, _| panel.is_heard()));
        cx.simulate_keystrokes("space");
        until(&panel, cx, "it ends", |panel| panel.playing.is_none());
        assert_eq!(panel.read_with(cx, |panel, _| panel.at), 0.0);
    }

    #[test]
    fn a_time_is_minutes_seconds_and_tenths() {
        assert_eq!(clock(0.0), "0:00.0");
        assert_eq!(clock(62.45), "1:02.4");
        assert_eq!(clock(605.0), "10:05.0");
    }
}
