//! Every sound of the running game, and why each is heard or not.

use std::ops::Range;
use std::sync::Arc;

use audio_component::live::{PlayingSound, Snapshot, State};
use gpui::*;
use rust_i18n::t;
use ui::switch::Switch;
use ui::{ActiveTheme as _, h_flex, v_flex};

use super::panel::MixerPanel;
use crate::fields::decibels;

const ROW: Pixels = px(26.0);

/// The sounds that are listed, by their place in `shown`: those that are not
/// heard first, as they are what someone looks for, then the loudest.
fn listed(shown: &Snapshot, only_silent: bool) -> Vec<usize> {
    let sounds = &shown.sounds;
    let is_heard = |at: &usize| sounds[*at].state == State::Heard;
    let mut listed: Vec<usize> = (0..sounds.len())
        .filter(|at| !only_silent || !is_heard(at))
        .collect();
    listed.sort_by(|a, b| {
        is_heard(a)
            .cmp(&is_heard(b))
            .then(sounds[*b].level.total_cmp(&sounds[*a].level))
            .then_with(|| sounds[*a].asset.cmp(&sounds[*b].asset))
    });
    listed
}

/// Why a sound is heard or not, in words.
fn why(sound: &PlayingSound, most_heard: usize) -> String {
    match &sound.state {
        State::Heard if sound.behind >= 1.0 => {
            let behind = format!("{:.0}", sound.behind);
            t!("Audio.Playing.HeardBehind", decibels = behind).to_string()
        }
        State::BehindWalls => t!("Audio.Playing.BehindWalls").to_string(),
        State::Heard => t!("Audio.Playing.Heard").to_string(),
        State::Loading => t!("Audio.Playing.Loading").to_string(),
        State::NoChannel(count) => t!("Audio.Playing.NoChannel", count = count).to_string(),
        State::NoVolume => t!("Audio.Playing.NoVolume").to_string(),
        State::OutOfRange(distance, reach) => t!(
            "Audio.Playing.OutOfRange",
            distance = format!("{distance:.0}"),
            reach = format!("{reach:.0}")
        )
        .to_string(),
        State::BusPaused(bus) => t!("Audio.Playing.BusPaused", bus = bus).to_string(),
        State::BusSilent(bus) => t!("Audio.Playing.BusSilent", bus = bus).to_string(),
        State::Crowded => t!("Audio.Playing.Crowded", count = most_heard).to_string(),
    }
}

/// A row's cells: sound, object, bus, seconds, decibels, why.
fn cells(cells: [AnyElement; 6]) -> Div {
    let [sound, object, bus, seconds, level, why] = cells;
    h_flex()
        .w_full()
        .h(ROW)
        .px_4()
        .gap_3()
        .text_sm()
        .child(div().w(px(200.0)).truncate().child(sound))
        .child(div().w(px(150.0)).truncate().child(object))
        .child(div().w(px(100.0)).truncate().child(bus))
        .child(div().w(px(60.0)).text_right().child(seconds))
        .child(div().w(px(70.0)).text_right().child(level))
        .child(div().flex_1().truncate().child(why))
}

impl MixerPanel {
    pub(super) fn playing_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let quiet = cx.theme().muted_foreground;
        let said = |text: String| {
            v_flex()
                .size_full()
                .p_8()
                .items_center()
                .justify_center()
                .text_color(quiet)
                .child(text)
                .into_any_element()
        };
        let Some(live) = &self.live else {
            return said(t!("Audio.Playing.None").to_string());
        };
        let shown = Arc::clone(&live.shown);
        let listed = listed(&shown, self.only_silent);
        let count = listed.len();
        let heads = [
            "Audio.Playing.Sound",
            "Audio.Playing.Object",
            "Audio.Playing.Bus",
            "Audio.Playing.Seconds",
            "Audio.Playing.Level",
            "Audio.Playing.Why",
        ];
        let filter = Switch::new("mixer-only-silent")
            .checked(self.only_silent)
            .label(t!("Audio.Playing.OnlySilent").to_string())
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                this.only_silent = *on;
                cx.notify();
            }));
        let rows = uniform_list(
            "mixer-playing",
            count,
            cx.processor(move |_, range: Range<usize>, _, cx| {
                let sounds = range.filter_map(|at| shown.sounds.get(*listed.get(at)?));
                sounds
                    .map(|sound| sound_row(sound, shown.most_heard, cx))
                    .collect::<Vec<_>>()
            }),
        );
        v_flex()
            .size_full()
            .child(h_flex().flex_none().px_4().py_2().child(filter))
            .child(
                cells(heads.map(|head| t!(head).to_string().into_any_element()))
                    .flex_none()
                    .text_color(quiet)
                    .border_b_1()
                    .border_color(cx.theme().border),
            )
            .child(rows.flex_1().min_h_0())
            .into_any_element()
    }
}

fn sound_row(sound: &PlayingSound, most_heard: usize, cx: &App) -> Div {
    let short = |asset: &str| {
        let name = asset.rsplit(['/', '\\']).next();
        name.unwrap_or_default().to_owned()
    };
    let name = short(&sound.asset);
    let name = match sound.channel {
        0 => name,
        n => t!("Audio.Playing.Channel", sound = name, channel = n).to_string(),
    };
    let name = if sound.looping {
        t!("Audio.Playing.Looping", sound = name).to_string()
    } else {
        name
    };
    // A graph says what it chose.
    let name = if sound.made_of.is_empty() {
        name
    } else {
        let chosen: Vec<String> = sound.made_of.iter().map(|asset| short(asset)).collect();
        format!("{name}: {}", chosen.join(", "))
    };
    let object = sound.object.clone();
    let object = object.unwrap_or_else(|| t!("Audio.Playing.Script").to_string());
    let color = match sound.state {
        State::Heard => cx.theme().success,
        State::Loading => cx.theme().muted_foreground,
        _ => cx.theme().warning,
    };
    cells([
        name.into_any_element(),
        object.into_any_element(),
        sound.bus.clone().into_any_element(),
        format!("{:.1}", sound.seconds).into_any_element(),
        decibels(sound.level).into_any_element(),
        div()
            .text_color(color)
            .child(why(sound, most_heard))
            .into_any_element(),
    ])
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;

    use super::*;

    #[test]
    fn what_is_not_heard_comes_first_then_the_loudest() {
        let sound = |asset: &str, level, state| PlayingSound {
            asset: asset.into(),
            made_of: Vec::new(),
            channel: 0,
            object: None,
            bus: "Effects".into(),
            looping: false,
            seconds: 0.0,
            level,
            behind: 0.0,
            state,
        };
        let shown = Snapshot {
            sounds: vec![
                sound("quiet", -30.0, State::Heard),
                sound("loud", -3.0, State::Heard),
                sound("far", -80.0, State::OutOfRange(80.0, 50.0)),
            ],
            ..Snapshot::default()
        };
        assert_eq!(listed(&shown, false), [2, 1, 0]);
        assert_eq!(listed(&shown, true), [2]);
        let far = why(&shown.sounds[2], 64);
        assert!(far.contains("80") && far.contains("50"), "{far}");
    }
}
