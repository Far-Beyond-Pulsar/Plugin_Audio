//! The mixer in the editor: its buses, saved mixes and ducking, and what plays
//! through it right now ([`panel`]). It is shown in two places: the Audio
//! Mixer window, for the project's own, and the tab a `.mixer` file opens in.

mod buses;
mod document;
mod mixes;
mod names;
mod panel;
mod playing;

use gpui::*;
use rust_i18n::t;

pub use panel::MixerPanel;

/// The window's button and menu entry.
pub fn tool_label() -> String {
    t!("Audio.Mixer.Tool").to_string()
}

/// The window, while it is open.
#[derive(Clone, Copy)]
struct Opened(AnyWindowHandle);

impl Global for Opened {}

pub fn is_open(cx: &App) -> bool {
    cx.try_global::<Opened>()
        .is_some_and(|opened| cx.windows().contains(&opened.0))
}

/// Open the window, or raise it.
pub fn open(_: &mut Window, cx: &mut App) {
    if let Some(Opened(window)) = cx.try_global::<Opened>().copied()
        && window
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(140.0), px(120.0)),
            size: size(px(1040.0), px(760.0)),
        })),
        titlebar: Some(ui::TitleBar::title_bar_options()),
        kind: WindowKind::Normal,
        is_resizable: true,
        window_decorations: Some(WindowDecorations::Client),
        window_min_size: Some(size(px(720.0), px(520.0))),
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| {
        let panel = cx.new(|cx| MixerPanel::of_project(window, cx));
        MixerPanel::guard_window(&panel, window, cx);
        cx.new(|cx| ui::Root::new(panel.into(), window, cx))
    });
    match opened {
        Ok(window) => cx.set_global(Opened(window.into())),
        Err(error) => tracing::error!("audio: the mixer window did not open: {error}"),
    }
}
