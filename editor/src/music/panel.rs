//! The editor's tab: the toolbar, the sections, and a column on either side.

use std::path::Path;
use std::sync::Arc;

use audio_component::graph::Value;
use audio_component::music::{Music, Place, Problem, SECTION, check};
use gpui::*;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::dock::PanelView;
use ui::{Disableable as _, IconName, Sizable as _};

use super::edit;
use super::properties::PropertiesPanel;
use super::sections::SectionsPanel;
use super::waves::Waves;
use super::words;
use crate::parameters::ParametersPanel;
use crate::tab::{self, Editor, Tab, tab};

/// What the properties are of. All go by their places in the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Selected {
    #[default]
    Piece,
    Section(usize),
    Layer(usize, usize),
    Rule(usize),
    Parameter(usize),
}

impl Selected {
    /// What has the problem at `place`.
    pub fn of(place: Place) -> Self {
        match place {
            Place::Piece => Self::Piece,
            Place::Section(at) => Self::Section(at),
            Place::Layer(section, at) => Self::Layer(section, at),
            Place::Rule(at) => Self::Rule(at),
        }
    }

    fn is_in(self, music: &Music) -> bool {
        match self {
            Self::Piece => true,
            Self::Section(at) => at < music.sections.len(),
            Self::Layer(section, at) => {
                let section = music.sections.get(section);
                section.is_some_and(|section| at < section.layers.len())
            }
            Self::Rule(at) => at < music.rules.len(),
            Self::Parameter(at) => at < music.parameters.len(),
        }
    }
}

pub struct MusicPanel {
    tab: Tab<Music>,
    pub selected: Selected,
    pub problems: Vec<Problem>,
    pub waves: Waves,
    _changes: [Subscription; 2],
}

impl Editor for MusicPanel {
    type File = Music;

    fn tab(&self) -> &Tab<Music> {
        &self.tab
    }

    fn parameter(&self) -> Option<usize> {
        match self.selected {
            Selected::Parameter(at) => Some(at),
            _ => None,
        }
    }

    fn select_parameter(&mut self, at: usize, cx: &mut Context<Self>) {
        self.select(Selected::Parameter(at), cx);
    }

    /// What the parameters say counts again, not the section it was sent to.
    fn try_out(&self, name: &str, value: Value, cx: &mut Context<Self>) {
        self.tab.preview.update(cx, |preview, cx| {
            preview.let_go(SECTION, cx);
            preview.try_out(name, value, cx);
        });
    }

    fn play(&mut self, cx: &mut Context<Self>) {
        let document = self.tab.document.downgrade();
        let now = move |cx: &App| Some(document.upgrade()?.read(cx).content().clone());
        self.tab.preview.update(cx, |preview, cx| {
            preview.let_go(SECTION, cx);
            preview.play(now, cx);
        });
    }
}

tab!(MusicPanel, "music");

impl MusicPanel {
    pub fn new(path: &Path, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tab = Tab::<Music>::new(path, window, cx);
        let changes = [
            cx.observe(&tab.document, |this, _, cx| this.refresh(cx)),
            cx.observe(&tab.preview, |_, _, cx| cx.notify()),
        ];
        let mut panel = Self {
            tab,
            selected: Selected::Piece,
            problems: Vec::new(),
            waves: Waves::default(),
            _changes: changes,
        };
        panel.refresh(cx);
        let of = cx.entity().downgrade();
        let document = panel.tab.document.clone();
        let sections = cx.new(|cx| SectionsPanel::new(of.clone(), cx));
        let parameters = cx.new(|cx| ParametersPanel::new(of.clone(), cx));
        let properties = cx.new(|cx| PropertiesPanel::new(of, document, cx));
        let panels: [Arc<dyn PanelView>; 3] = [
            Arc::new(sections),
            Arc::new(parameters),
            Arc::new(properties),
        ];
        panel.tab.lay_out("music", panels, window, cx);
        panel
    }

    pub fn music<'a>(&self, cx: &'a App) -> &'a Music {
        self.tab.document.read(cx).content()
    }

    pub fn can_edit(&self, cx: &App) -> bool {
        self.tab.document.read(cx).can_edit()
    }

    pub fn select(&mut self, selected: Selected, cx: &mut Context<Self>) {
        self.selected = selected;
        cx.notify();
    }

    /// Change the music, and select what `change` gives.
    pub fn edit(
        &mut self,
        what: &'static str,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Music) -> Option<Selected>,
    ) {
        let mut selected = None;
        self.tab.document.update(cx, |document, cx| {
            document.edit(what, cx, |music| selected = change(music));
        });
        if let Some(selected) = selected {
            self.select(selected, cx);
        }
    }

    /// Follow the document: what is wrong with it, its waves, and what plays.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let music = self.music(cx).clone();
        let reading = self.tab.document.read(cx).is_reading();
        self.problems = if reading { Vec::new() } else { check(&music) };
        self.waves.read(
            music.files().into_iter(),
            |this: &mut Self| &mut this.waves,
            cx,
        );
        if !reading && !self.selected.is_in(&music) {
            self.selected = Selected::Piece;
        }
        self.tab
            .preview
            .update(cx, |preview, _| preview.follow(&music));
        cx.notify();
    }

    /// Hear the section at `at`: it goes there as in a game, or begins there.
    pub fn go(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(section) = self.music(cx).sections.get(at) else {
            return;
        };
        let name = section.name.clone();
        let document = self.tab.document.downgrade();
        let now = move |cx: &App| {
            let document = document.upgrade()?;
            Some(edit::from_section(document.read(cx).content(), at))
        };
        self.tab.preview.update(cx, |preview, cx| {
            preview.try_out(SECTION, Value::Text(name), cx);
            if !preview.is_playing() {
                preview.play(now, cx);
            }
        });
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let can_edit = self.can_edit(cx);
        let first = self.problems.first();
        let problem = first.map(|first| words::problem(self.music(cx), first));
        let place = first.map(|first| Selected::of(first.at));
        let show = move |this: &mut Self, cx: &mut Context<Self>| {
            if let Some(place) = place {
                this.select(place, cx);
            }
        };
        tab::toolbar(self, cx)
            .child(
                Button::new("music-piece")
                    .debug_selector(|| "music-piece".to_owned())
                    .ghost()
                    .small()
                    .icon(IconName::Settings)
                    .label(words::meter(self.music(cx).tempo, self.music(cx).beats))
                    .tooltip(t!("Audio.Music.PieceAbout").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.select(Selected::Piece, cx))),
            )
            .child(
                Button::new("add-section")
                    .debug_selector(|| "add-section".to_owned())
                    .small()
                    .icon(IconName::Plus)
                    .label(t!("Audio.Music.AddSection").to_string())
                    .disabled(!can_edit)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.edit("section.add", cx, |music| {
                            let name = t!("Audio.Music.NewSection");
                            Some(Selected::Section(edit::add_section(music, &name)))
                        });
                    })),
            )
            .child(tab::status(self, problem, show, cx))
    }
}

impl Render for MusicPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toolbar = self.toolbar(cx).into_any_element();
        tab::frame(self, "Music", toolbar, cx)
    }
}

#[cfg(test)]
mod tests {
    // GPUI's glob brings a `test` of its own.
    use core::prelude::v1::test;
    use std::time::{Duration, Instant};

    use audio_component::music::Time;
    use serde_json::json;
    use ui::dock::Panel as _;

    use super::*;

    fn open<'a>(
        path: &Path,
        music: &Music,
        cx: &'a mut TestAppContext,
    ) -> (Entity<MusicPanel>, &'a mut VisualTestContext) {
        engine_fs::virtual_fs::write_file(path, music.to_text().as_bytes()).unwrap();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        let mut made = None;
        // The file is read by a worker thread.
        cx.executor().allow_parking();
        let (_, cx) = cx.add_window_view(|window, cx| {
            let panel = cx.new(|cx| MusicPanel::new(path, window, cx));
            made = Some(panel.clone());
            ui::Root::new(panel.into(), window, cx)
        });
        let panel = made.unwrap();
        let document = panel.read_with(cx, |panel, _| panel.tab.document.clone());
        crate::document::tests::until_read(&document, cx);
        draw(cx);
        (panel, cx)
    }

    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
        }
    }

    fn click(cx: &mut VisualTestContext, what: &'static str) {
        let bounds = cx.debug_bounds(what).expect(what);
        cx.simulate_click(bounds.center(), Modifiers::default());
        draw(cx);
    }

    fn music(panel: &Entity<MusicPanel>, cx: &VisualTestContext) -> Music {
        panel.read_with(cx, |panel, cx| panel.music(cx).clone())
    }

    fn selected(panel: &Entity<MusicPanel>, cx: &VisualTestContext) -> Selected {
        panel.read_with(cx, |panel, _| panel.selected)
    }

    #[gpui::test]
    fn a_piece_is_made_with_its_buttons_taken_back_and_saved(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Fight.music");
        let new = Music::parse(&edit::new().to_string()).unwrap();
        let (panel, cx) = open(&path, &new, cx);
        click(cx, "add-layer-1");
        assert_eq!(selected(&panel, cx), Selected::Layer(1, 0));
        click(cx, "add-section");
        assert_eq!(selected(&panel, cx), Selected::Section(2));
        click(cx, "add-rule");
        assert_eq!(selected(&panel, cx), Selected::Rule(0));
        click(cx, "add-number");
        assert_eq!(selected(&panel, cx), Selected::Parameter(1));
        let made = music(&panel, cx);
        assert_eq!((made.sections.len(), made.rules.len()), (3, 1));
        // The layer has no recording yet, and the tab says so.
        let wrong = panel.read_with(cx, |panel, _| panel.problems.clone());
        assert!(wrong.iter().any(|p| p.at == Place::Layer(1, 0)));

        click(cx, "music-section-2");
        click(cx, "remove-selected");
        assert_eq!(selected(&panel, cx), Selected::Piece);
        assert_eq!(music(&panel, cx).sections.len(), 2);
        let document = panel.read_with(cx, |panel, _| panel.tab.document.clone());
        document.update(cx, |document, cx| document.undo(cx));
        draw(cx);
        assert_eq!(music(&panel, cx), made);
        document.update(cx, |document, cx| document.save(cx));
        crate::document::tests::until_written(&document, cx);
        assert_eq!(Music::read(&path).unwrap(), made);
        cx.update(|_, cx| assert!(!panel.read(cx).tab_unsaved(cx)));
    }

    #[gpui::test]
    fn all_settings_are_drawn_and_drawing_them_changes_nothing(cx: &mut TestAppContext) {
        let all = json!({
            "start": "Opening",
            "parameters": [
                {"name": "Danger", "range": [0, 10]},
                {"name": "Place", "value": "town", "choices": ["town", "woods"]},
                {"name": "Weather", "value": "rain"},
            ],
            "change": {"on": "beat", "every": 2, "through": "Fill"},
            "rules": [{"from": "Fight", "on": "end"}, {"to": "Gone", "same_place": true}],
            "sections": [
                {"name": "Opening", "times": 1, "then": {"section": "Town"}},
                {"name": "Town", "when": {"by": "place", "is": "town"}, "tempo": 90, "beats": 3},
                {"name": "Fight", "when": {"by": "danger", "within": [5, 10]}, "pickup": 0.5,
                 "bars": 8, "layers": [
                    {"files": ["none.ogg", ""], "when": {"by": "weather", "is": "rain"}},
                    {"name": "Drums", "files": ["none.ogg"], "beyond": 2,
                     "when": {"by": "danger", "within": [7, 10]}},
                    {"files": [], "when": {"by": "nobody"}},
                ]},
                {"name": "Fill", "times": 2, "then": "stop"},
            ],
        });
        let all = Music::parse(&all.to_string()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        cx.executor().allow_parking();
        let (panel, cx) = open(&dir.path().join("All.music"), &all, cx);
        let sections = (0..4).map(Selected::Section);
        let layers = (0..3).map(|at| Selected::Layer(2, at));
        let rules = (0..2).map(Selected::Rule);
        let parameters = (0..3).map(Selected::Parameter);
        for one in sections.chain(layers).chain(rules).chain(parameters) {
            panel.update(cx, |panel, cx| panel.select(one, cx));
            draw(cx);
            assert_eq!(selected(&panel, cx), one);
        }
        assert_eq!(music(&panel, cx), all);
        cx.update(|_, cx| assert!(!panel.read(cx).tab_unsaved(cx)));
    }

    /// `seconds` of nothing.
    fn silence(seconds: u32) -> Vec<u8> {
        let (rate, size) = (8_000u32, 8_000 * seconds);
        let mut file = Vec::new();
        file.extend(b"RIFF");
        file.extend((36 + size).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16u32.to_le_bytes());
        for word in [1u16, 1] {
            file.extend(word.to_le_bytes());
        }
        file.extend(rate.to_le_bytes());
        file.extend(rate.to_le_bytes());
        for word in [1u16, 8] {
            file.extend(word.to_le_bytes());
        }
        file.extend(b"data");
        file.extend(size.to_le_bytes());
        file.resize(file.len() + size as usize, 128);
        file
    }

    #[gpui::test]
    fn it_goes_where_the_game_would_and_where_it_is_sent(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("two.wav");
        engine_fs::virtual_fs::write_file(&file, &silence(2)).unwrap();
        let layers = json!([{"files": [file]}]);
        let piece = json!({
            "tempo": 240,
            "start": "Calm",
            "parameters": [{"name": "Danger"}],
            "change": {"on": "beat"},
            "sections": [
                {"name": "Calm", "when": {"by": "danger", "within": [0, 0.5]}, "layers": layers},
                {"name": "Fight", "when": {"by": "danger", "within": [0.5, 1]}, "layers": layers},
                {"name": "Won", "layers": layers},
            ],
        });
        let piece = Music::parse(&piece.to_string()).unwrap();
        // The recordings are read by a thread of the engine.
        cx.executor().allow_parking();
        let (panel, cx) = open(&dir.path().join("Two.music"), &piece, cx);
        let until_in = |section: usize, cx: &mut VisualTestContext| {
            let give_up = Instant::now() + Duration::from_secs(30);
            loop {
                let at = panel.read_with(cx, |panel, cx| {
                    let place = panel.tab.preview.read(cx).heard().at;
                    place.map(|place| place.section)
                });
                if at == Some(section) {
                    break;
                }
                assert!(Instant::now() < give_up, "it is in {at:?}, not {section}");
                std::thread::sleep(Duration::from_millis(4));
                cx.executor().advance_clock(Duration::from_millis(16));
                cx.run_until_parked();
            }
            draw(cx);
        };
        let danger = |value: f32, cx: &mut VisualTestContext| {
            panel.update(cx, |panel, cx| {
                panel.try_out("Danger", Value::Number(value), cx);
            });
        };
        // One that is played by itself begins there, whatever is called for.
        click(cx, "music-go-2");
        until_in(2, cx);
        // Then the game leads again.
        danger(1.0, cx);
        until_in(1, cx);
        click(cx, "music-go-0");
        until_in(0, cx);
        danger(0.9, cx);
        until_in(1, cx);
        // What is changed is heard at once, without beginning again.
        panel.update(cx, |panel, cx| {
            panel.edit("change", cx, |music| {
                music.change.on = Time::Now;
                music.sections[1].when.as_mut()?.within = Some([0.95, 1.0]);
                music.sections[2].when = music.sections[1].when.clone();
                music.sections[2].when.as_mut()?.within = Some([0.8, 0.95]);
                None
            });
        });
        until_in(2, cx);
        click(cx, "sound-play");
        assert!(!panel.read_with(cx, |panel, cx| panel.tab.preview.read(cx).is_playing()));
        // The toolbar plays it as a game would: it leaves the start for the
        // one that is called for.
        click(cx, "sound-play");
        until_in(0, cx);
        until_in(2, cx);
    }
}
