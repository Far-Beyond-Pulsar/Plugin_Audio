//! The mixer: its file's controls and the buses above, and one of its pages
//! below.

use editor_task_queue::{TaskDescription, TaskDuration};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use audio_component::live::{self, LiveSession, Snapshot};
use audio_component::mixer::MixerFile;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use plugin_editor_api::{Redo, Undo};
use quasar_audio::{Loudness, RATE, Reading, SpscConsumer};
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::confirm::{ConfirmHost, Confirmation};
use ui::dock::{Panel, PanelEvent};
use ui::tab::{Tab as TabButton, TabBar};
use ui::{ActiveTheme as _, IconName, Sizable as _, StyledExt as _, TitleBar, h_flex, v_flex};

use super::document::ProjectMixer;
use crate::document::{self, Document};
use crate::fields::{Fields, decibels};

/// How often the meters move, and how often a session is looked for while
/// none plays.
const FRAME: Duration = Duration::from_millis(50);
const IDLE: Duration = Duration::from_millis(400);

/// What is shown under the buses.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    Bus,
    Mixes,
    Ducking,
    Playing,
}

const PAGES: [(Page, &str); 4] = [
    (Page::Bus, "Audio.Mixer.Page.Bus"),
    (Page::Mixes, "Audio.Mixer.Page.Mixes"),
    (Page::Ducking, "Audio.Mixer.Page.Ducking"),
    (Page::Playing, "Audio.Mixer.Page.Playing"),
];

/// The session that is watched.
pub(super) struct Live {
    session: Arc<LiveSession>,
    pub shown: Arc<Snapshot>,
    tapped: Option<SpscConsumer<[f32; 2]>>,
    loudness: Option<Loudness>,
    reading: Option<Reading>,
}

impl Live {
    fn new(session: Arc<LiveSession>) -> Self {
        Self {
            shown: session.watch(),
            session,
            tapped: None,
            loudness: Loudness::new(RATE, 2).ok(),
            reading: None,
        }
    }

    fn follow(&mut self) {
        self.shown = self.session.watch();
        // A session's mixer starts with its first sound.
        if self.tapped.is_none() {
            self.tapped = self.session.mixer().tap(RATE as usize / 2);
        }
        let (Some(tapped), Some(loudness)) = (&mut self.tapped, &mut self.loudness) else {
            return;
        };
        loudness.add(std::iter::from_fn(|| tapped.pop()).flatten());
        self.reading = Some(loudness.read());
    }
}

/// The speaker test ends with the panel that shows its button: when it closes,
/// or turns to another session.
impl Drop for Live {
    fn drop(&mut self) {
        self.session.output().set_speaker_test(false);
    }
}

pub struct MixerPanel {
    pub(super) document: Entity<Document<MixerFile>>,
    pub(super) fields: Fields,
    /// The bus whose page is shown, by its place in the file.
    pub(super) bus: usize,
    pub(super) live: Option<Live>,
    /// The Playing page leaves out what is heard.
    pub(super) only_silent: bool,
    page: Page,
    /// It is the Audio Mixer window and not a file's tab.
    is_window: bool,
    failed: Option<String>,
    /// The window looks for the project's mixer. Closing it drops this.
    finding: Option<Task<()>>,
    focus: FocusHandle,
    confirm: ConfirmHost,
    _changes: Subscription,
    _follow: Task<()>,
}

impl MixerPanel {
    /// The tab of the file at `path`.
    pub fn of_file(path: &Path, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let document = Document::open(path, window, cx);
        Self::new(document, false, cx)
    }

    /// The Audio Mixer window: the project's own mixer.
    pub fn of_project(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let document = cx.new(|_| Document::of(MixerFile::default()));
        let mut panel = Self::new(document, true, cx);
        panel.finding = Some(Self::in_task_in_window(
            "Find the project's mixer",
            window,
            cx,
            ProjectMixer::find,
            |this, found, window, cx| {
                this.finding = None;
                let document = match found {
                    ProjectMixer::File(path) => Document::open(&path, window, cx),
                    ProjectMixer::None(mixer) => cx.new(|_| Document::of(mixer)),
                };
                this.show_document(document, cx);
            },
        ));
        panel
    }

    fn new(document: Entity<Document<MixerFile>>, is_window: bool, cx: &mut Context<Self>) -> Self {
        let follow = cx.spawn(async move |this, cx| {
            let mut wait = FRAME;
            loop {
                cx.background_executor().timer(wait).await;
                match this.update(cx, |this, cx| this.follow(cx)) {
                    Ok(true) => wait = FRAME,
                    Ok(false) => wait = IDLE,
                    Err(_) => return,
                }
            }
        });
        Self {
            _changes: cx.observe(&document, |_, _, cx| cx.notify()),
            document,
            fields: Fields::default(),
            bus: 0,
            live: None,
            only_silent: false,
            page: Page::Bus,
            is_window,
            failed: None,
            finding: None,
            focus: cx.focus_handle(),
            confirm: ConfirmHost::new(cx),
            _follow: follow,
        }
    }

    /// Make closing the Audio Mixer window ask while the mixer has unsaved
    /// changes, and let the editor's quit offer to save them.
    pub(super) fn guard_window(panel: &Entity<Self>, window: &mut Window, cx: &mut App) {
        let (reported, saving) = (panel.downgrade(), panel.downgrade());
        ui_common::close_hooks::report_savable(
            window,
            move |cx| {
                let document = reported.upgrade()?.read(cx).document.read(cx);
                (document.can_edit() && document.is_changed())
                    .then(|| t!("Audio.Mixer.Tool").to_string().into())
            },
            move |_, cx| {
                saving
                    .update(cx, |this, cx| {
                        this.document
                            .update(cx, |document, cx| document.save_then(cx))
                    })
                    .unwrap_or_else(|_| Task::ready(Err("the window is gone".to_owned())))
            },
            cx,
        );
        // The platform's close. The title bar's button asks in `render`.
        let guarded = panel.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            guarded
                .update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
    }

    /// Whether the window may close now; with unsaved changes it asks first.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.document.read(cx).is_changed() {
            return true;
        }
        let what = Confirmation::discard_unsaved(&[t!("Audio.Mixer.Tool").to_string().into()]);
        self.confirm.ask(what, window, cx, |this, window, cx| {
            this.document.update(cx, |document, cx| document.revert(cx));
            ui_common::close_hooks::close_window_now(window, cx);
        });
        cx.notify();
        false
    }

    /// Bring the meters to what plays. `false` when nothing does.
    fn follow(&mut self, cx: &mut Context<Self>) -> bool {
        // The one that began last is the one someone is playing.
        let session = live::sessions().pop();
        let had = self.live.is_some();
        match session {
            Some(session) => {
                let known = self.live.take();
                let known = known.filter(|live| Arc::ptr_eq(&live.session, &session));
                let live = self
                    .live
                    .insert(known.unwrap_or_else(|| Live::new(session)));
                live.follow();
            }
            None => self.live = None,
        }
        if had || self.live.is_some() {
            cx.notify();
        }
        self.live.is_some()
    }

    /// Give the project a mixer, in a task, and show it here.
    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        ui_common::close_hooks::wait_for_writes_on_quit(cx);
        // It writes the mixer and the settings, so it goes with the saves.
        let made = editor_task_queue::writes::write(
            "Make the project's mixer",
            Document::<MixerFile>::create,
        );
        cx.spawn_in(window, async move |this, cx| {
            let made = made
                .await
                .unwrap_or_else(|_| Err("it was not finished".to_owned()));
            let _ = this.update_in(cx, |this, window, cx| match made {
                Ok(path) => {
                    let document = Document::open(&path, window, cx);
                    this.show_document(document, cx);
                }
                Err(error) => {
                    this.failed = Some(t!("Audio.Mixer.NotMade", why = error).to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// As `in_task`, for what needs the window to apply the result.
    fn in_task_in_window<R: Send + 'static>(
        title: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> R + Send + 'static,
        apply: impl FnOnce(&mut Self, R, &mut Window, &mut Context<Self>) + 'static,
    ) -> Task<()> {
        let (sent, result) = smol::channel::bounded(1);
        editor_task_queue::global().submit(
            TaskDescription::new(title, "audio", TaskDuration::Short),
            move |_| {
                let _ = sent.send_blocking(work());
                Ok::<(), String>(())
            },
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = result.recv().await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| apply(this, result, window, cx));
        })
    }

    fn show_document(&mut self, document: Entity<Document<MixerFile>>, cx: &mut Context<Self>) {
        self._changes = cx.observe(&document, |_, _, cx| cx.notify());
        self.document = document;
        self.fields = Fields::default();
        self.failed = None;
        cx.notify();
    }

    pub(super) fn show_bus(&mut self, bus: usize, cx: &mut Context<Self>) {
        (self.bus, self.page) = (bus, Page::Bus);
        cx.notify();
    }

    pub(super) fn edit(
        &self,
        what: impl Into<SharedString>,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut MixerFile),
    ) {
        self.document
            .update(cx, |document, cx| document.edit(what, cx, change));
    }

    fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm
            .ask(document::ask_to_revert(), window, cx, |this, _, cx| {
                this.document.update(cx, |document, cx| document.revert(cx));
            });
    }

    fn name(&self, cx: &App) -> String {
        let name = self.document.read(cx).name();
        name.unwrap_or_else(|| t!("Audio.Mixer.Default").to_string())
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let revert = cx.listener(|this, _: &ClickEvent, window, cx| this.revert(window, cx));
        let buttons = Document::buttons(&self.document, revert, cx);
        let name = self.name(cx);
        h_flex()
            .flex_none()
            .h(px(40.0))
            .px_2()
            .gap_1()
            .bg(cx.theme().secondary)
            .border_b_1()
            .border_color(cx.theme().border)
            .children(buttons)
            .child(div().px_2().text_sm().font_semibold().child(name))
            .child(div().flex_1())
            .child(self.output(cx))
    }

    /// What the whole game puts out: how loud it is and how many sounds.
    fn output(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let quiet = cx.theme().muted_foreground;
        let row = h_flex().gap_4().px_2().text_xs().text_color(quiet);
        let Some(live) = &self.live else {
            return row.child(t!("Audio.Mixer.NothingPlays").to_string());
        };
        let stats = live.session.stats();
        let sounds = t!(
            "Audio.Mixer.Sounds",
            heard = stats.mixed,
            playing = stats.playing
        );
        let row = row.child(sounds.to_string());
        let device = live.session.output();
        let row = row.children(device.latency().map(|latency| {
            let milliseconds = format!("{:.0}", latency.total().as_secs_f64() * 1000.0);
            t!("Audio.Mixer.Latency", milliseconds = milliseconds).to_string()
        }));
        let row = row
            .children(device.format().map(|format| {
                t!(
                    "Audio.Mixer.Format",
                    channels = format.channels,
                    rate = format.rate,
                    sample = format.sample
                )
                .to_string()
            }))
            .children(
                Some(device.underruns())
                    .filter(|gaps| *gaps > 0)
                    .map(|gaps| t!("Audio.Mixer.Gaps", count = gaps).to_string()),
            );
        let test = if device.is_speaker_test() {
            t!("Audio.Mixer.SpeakerTestStop")
        } else {
            t!("Audio.Mixer.SpeakerTest")
        };
        let row = row.child(
            Button::new("mixer-speaker-test")
                .label(test.to_string())
                .ghost()
                .xsmall()
                .tooltip(t!("Audio.Mixer.SpeakerTestAbout").to_string())
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(live) = &this.live {
                        let device = live.session.output();
                        device.set_speaker_test(!device.is_speaker_test());
                        cx.notify();
                    }
                })),
        );
        let Some(reading) = live.reading else {
            return row;
        };
        let figure = |label: &str, value: f32, unit: &str, color: Hsla| {
            h_flex().gap_1().child(label.to_owned()).child(
                div()
                    .text_color(color)
                    .child(format!("{} {unit}", decibels(value))),
            )
        };
        let plain = cx.theme().foreground;
        let peak = if reading.true_peak > -1.0 {
            cx.theme().danger
        } else {
            plain
        };
        row.child(figure(
            &t!("Audio.Mixer.Loudness"),
            reading.short_term,
            "LUFS",
            plain,
        ))
        .child(figure(
            &t!("Audio.Mixer.LoudnessWhole"),
            reading.whole,
            "LUFS",
            plain,
        ))
        .child(figure(
            &t!("Audio.Mixer.TruePeak"),
            reading.true_peak,
            "dB",
            peak,
        ))
        .child(
            Button::new("mixer-measure-again")
                .icon(IconName::RefreshCircle)
                .ghost()
                .xsmall()
                .tooltip(t!("Audio.Mixer.MeasureAgain").to_string())
                .on_click(cx.listener(|this, _, _, _| {
                    if let Some(live) = &mut this.live {
                        live.loudness = Loudness::new(RATE, 2).ok();
                    }
                })),
        )
    }

    /// What has to be said about the file.
    fn banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let document = self.document.read(cx);
        if self.finding.is_some() || document.is_reading() {
            let said = t!("Audio.Document.Reading").to_string();
            let banner = h_flex().flex_none().px_3().py_2().text_sm();
            return Some(banner.child(said).into_any_element());
        }
        let trouble = self.failed.clone().or_else(|| document.trouble());
        let has_none = document.path().is_none();
        let said = trouble
            .clone()
            .or_else(|| has_none.then(|| t!("Audio.Mixer.HasNone").to_string()))?;
        let color = if trouble.is_some() {
            cx.theme().danger
        } else {
            cx.theme().info
        };
        let banner = h_flex()
            .flex_none()
            .px_3()
            .py_2()
            .gap_3()
            .text_sm()
            .bg(color.opacity(0.12))
            .child(div().flex_1().child(said))
            .when(has_none, |banner| {
                banner.child(
                    Button::new("mixer-create")
                        .debug_selector(|| "mixer-create".to_owned())
                        .label(t!("Audio.Mixer.Create").to_string())
                        .primary()
                        .small()
                        .on_click(cx.listener(|this, _, window, cx| this.create(window, cx))),
                )
            });
        Some(banner.into_any_element())
    }

    fn save(&self, cx: &mut Context<Self>) {
        self.document.update(cx, |document, cx| document.save(cx));
    }

    fn tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let labels = PAGES.map(|(_, label)| (Some(t!(label).to_string().into()), false));
        TabBar::new("mixer-pages")
            .mini()
            .flex_none()
            .selected_index(
                PAGES
                    .iter()
                    .position(|(page, _)| *page == self.page)
                    .unwrap_or(0),
            )
            .on_click(cx.listener(|this, picked: &usize, _, cx| {
                this.page = PAGES[*picked].0;
                cx.notify();
            }))
            .build_tabs(PAGES.len(), labels.to_vec(), |i, _, _| {
                TabButton::new(t!(PAGES[i].1).to_string())
            })
    }

    #[cfg(test)]
    pub(super) fn show_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        cx.notify();
    }
}

impl EventEmitter<PanelEvent> for MixerPanel {}

impl Focusable for MixerPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        let asks = self.confirm.focus_handle(cx);
        asks.unwrap_or_else(|| self.focus.clone())
    }
}

impl Panel for MixerPanel {
    fn panel_name(&self) -> &'static str {
        "audio-mixer"
    }

    fn title(&self, _: &Window, cx: &App) -> AnyElement {
        self.name(cx).into_any_element()
    }

    fn tab_name(&self, cx: &App) -> Option<SharedString> {
        Some(self.name(cx).into())
    }

    fn tab_icon(&self, _: &App) -> Option<IconName> {
        Some(IconName::ControlSlider)
    }

    fn tab_unsaved(&self, cx: &App) -> bool {
        self.document.read(cx).is_changed()
    }

    fn can_save_tab(&self, cx: &App) -> bool {
        self.document.read(cx).can_edit()
    }

    fn save_tab(&mut self, _: &mut Window, cx: &mut App) -> ui::dock::SaveTab {
        self.document
            .update(cx, |document, cx| document.save_then(cx))
    }

    fn panel_file_path(&self, cx: &App) -> Option<PathBuf> {
        self.document.read(cx).path().map(PathBuf::from)
    }
}

impl Render for MixerPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let buses = self.document.read(cx).content().buses.len();
        self.bus = self.bus.min(buses.saturating_sub(1));
        let this = cx.weak_entity();
        let title = self.is_window.then(|| {
            let text = t!("Audio.Mixer.Tool").to_string();
            TitleBar::new()
                .on_close_window(move |_, window, cx| {
                    let may = this.update(cx, |this, cx| this.may_close(window, cx));
                    if may.unwrap_or(true) {
                        ui_common::close_hooks::close_window_now(window, cx);
                    }
                })
                .child(div().child(text))
        });
        let (toolbar, banner) = (self.toolbar(cx).into_any_element(), self.banner(cx));
        let strips = self.strips(window, cx).into_any_element();
        let tabs = self.tabs(cx).into_any_element();
        let page = match self.page {
            Page::Bus => self.bus_page(window, cx),
            Page::Mixes => self.mixes_page(window, cx),
            Page::Ducking => self.ducking_page(window, cx),
            Page::Playing => self.playing_page(cx),
        };
        let content = v_flex()
            .size_full()
            .key_context("AudioMixer")
            .track_focus(&self.focus)
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_action(cx.listener(|this, _: &Undo, _, cx| {
                this.document.update(cx, |document, cx| document.undo(cx));
            }))
            .on_action(cx.listener(|this, _: &Redo, _, cx| {
                this.document.update(cx, |document, cx| document.redo(cx));
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.modifiers.secondary() && event.keystroke.key == "s" {
                    cx.stop_propagation();
                    this.save(cx);
                }
            }))
            .children(title)
            .child(toolbar)
            .children(banner)
            .child(strips)
            .child(tabs)
            .child(div().flex_1().min_h_0().child(page));
        self.confirm.wrap(content)
    }
}

#[cfg(test)]
mod tests {
    // GPUI's glob brings a `test` of its own.
    use core::prelude::v1::test;

    use audio_component::mixer;

    use super::*;

    fn open<'a>(
        path: &Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<MixerPanel>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        let mut made = None;
        // The file is read by a worker thread.
        cx.executor().allow_parking();
        let (_, cx) = cx.add_window_view(|window, cx| {
            let panel = cx.new(|cx| MixerPanel::of_file(path, window, cx));
            made = Some(panel.clone());
            ui::Root::new(panel.into(), window, cx)
        });
        let panel = made.unwrap();
        let document = panel.read_with(cx, |panel, _| panel.document.clone());
        crate::document::tests::until_read(&document, cx);
        draw(cx);
        (panel, cx)
    }

    fn document_of(
        panel: &Entity<MixerPanel>,
        cx: &VisualTestContext,
    ) -> Entity<Document<MixerFile>> {
        panel.read_with(cx, |panel, _| panel.document.clone())
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
    }

    #[gpui::test]
    fn an_edit_is_heard_before_it_is_saved_and_can_be_undone(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Game.mixer");
        let text = MixerFile::default().to_text();
        engine_fs::virtual_fs::write_file(&path, text.as_bytes()).unwrap();
        let (panel, cx) = open(&path, cx);
        let reference = path.to_string_lossy().into_owned();
        let music = MixerFile::default().bus("Music").unwrap();
        let heard = || mixer::load(&reference).buses[music].volume;

        // A click on a strip shows its bus.
        let strip = cx.debug_bounds("mixer-strip-1").expect("the bus is drawn");
        cx.simulate_click(
            strip.origin + point(px(20.0), px(12.0)),
            Modifiers::default(),
        );
        assert_eq!(panel.read_with(cx, |panel, _| panel.bus), music);

        // Two steps of one drag are undone together.
        for volume in [-3.0, -9.0] {
            panel.update(cx, |panel, cx| {
                panel.edit("bus.1.volume", cx, |mixer| {
                    mixer.buses[music].volume = volume;
                });
            });
        }
        draw(cx);
        assert_eq!(heard(), -9.0, "sessions play what is shown");
        assert_eq!(mixer::read(&path).unwrap().buses[music].volume, 0.0);
        cx.update(|_, cx| assert!(panel.read(cx).tab_unsaved(cx)));
        panel.update(cx, |panel, cx| panel.save(cx));
        crate::document::tests::until_written(&document_of(&panel, cx), cx);
        assert_eq!(mixer::read(&path).unwrap().buses[music].volume, -9.0);
        cx.update(|_, cx| assert!(!panel.read(cx).tab_unsaved(cx)));

        let document = panel.read_with(cx, |panel, _| panel.document.clone());
        document.update(cx, |document, cx| document.undo(cx));
        assert_eq!(heard(), 0.0);
        document.update(cx, |document, cx| document.redo(cx));
        assert_eq!(heard(), -9.0);

        // Hearing a bus alone is no edit.
        document.update(cx, |document, cx| document.toggle_solo("Voice", cx));
        assert!(mixer::load(&reference).buses[music].muted);
        document.update(cx, |document, cx| document.toggle_tried("paused", cx));
        assert!(mixer::load(&reference).mixes[0].tried);
        cx.update(|_, cx| assert!(!panel.read(cx).tab_unsaved(cx)));
    }

    #[gpui::test]
    fn every_page_is_drawn_and_its_buttons_change_the_file(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pages.mixer");
        let mut mixer = MixerFile::default();
        mixer.buses[1].compressor = Some(Default::default());
        engine_fs::virtual_fs::write_file(&path, mixer.to_text().as_bytes()).unwrap();
        let (panel, cx) = open(&path, cx);
        panel.update(cx, |panel, cx| panel.show_bus(1, cx));
        draw(cx);
        for (page, button) in [
            (Page::Mixes, Some("mixer-add-mix")),
            (Page::Ducking, Some("mixer-add-duck")),
            (Page::Playing, None),
        ] {
            panel.update(cx, |panel, cx| panel.show_page(page, cx));
            draw(cx);
            if let Some(button) = button {
                let bounds = cx.debug_bounds(button).expect("the button is drawn");
                cx.simulate_click(bounds.center(), Modifiers::default());
            }
        }
        let now = panel.read_with(cx, |panel, cx| panel.document.read(cx).content().clone());
        assert_eq!((now.mixes.len(), now.ducking.len()), (2, 2));
        // Drawing it changed nothing else.
        assert_eq!(now.buses, mixer.buses);
    }

    #[gpui::test]
    fn a_file_that_is_no_mixer_is_left_alone(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Broken.mixer");
        engine_fs::virtual_fs::write_file(&path, b"{").unwrap();
        let (panel, cx) = open(&path, cx);
        panel.update(cx, |panel, cx| {
            panel.edit("bus.0.volume", cx, |mixer| mixer.buses[0].volume = -9.0);
            panel.save(cx);
        });
        draw(cx);
        assert_eq!(engine_fs::virtual_fs::read_file(&path).unwrap(), b"{");
    }
}
