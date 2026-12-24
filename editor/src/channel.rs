//! Picking a channel of a source's sound file in the properties: those the
//! file has, read from its header.

use std::any::TypeId;

use audio_component::{SoundAssetPath, SourceChannel, engine};
use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::*;
use pulsar_reflection::{
    BoundPropertyEditor, PropertyEditorArgs, PropertyEditorFactory, PropertyWriteBack,
    UiPropertyEditorHint, erase_property_editor_fn_ptr, inventory,
};
use rust_i18n::t;
use ui::Sizable as _;
use ui::button::Button;
use ui::menu::PopupMenuItem;
use ui_common::card_values::beside;
use ui_common::in_task::InTask as _;

/// How many are offered while the file is not known.
const USUAL: u32 = 8;

struct ChannelPicker {
    label: String,
    id: SharedString,
    value: SourceChannel,
    /// The file beside it, and how many channels that has once it was read.
    asset: String,
    channels: Option<u32>,
    _reading: Option<Task<()>>,
    write_back: PropertyWriteBack,
}

fn name(channel: u32) -> String {
    match channel {
        0 => t!("Audio.Channel.All").to_string(),
        channel => t!("Audio.Channel.One", channel = channel).to_string(),
    }
}

impl ChannelPicker {
    /// Read the file of the card that is being rendered, if it is another
    /// one than before.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let asset = beside::<SoundAssetPath>("sound_asset").map_or(String::new(), |path| path.0);
        if asset == self.asset {
            return;
        }
        self.asset.clone_from(&asset);
        // A sound graph and music are heard as a whole.
        let is_made = audio_component::graph::is_made(&asset);
        self.channels = is_made.then_some(0);
        self._reading = (!asset.is_empty() && !is_made).then(|| {
            cx.in_task(
                TaskDescription::new(
                    format!("Read the channels of {asset}"),
                    "audio",
                    TaskDuration::Short,
                ),
                move |_| engine::open(&asset).map(|reader| reader.info().channels as u32),
                |this, channels, cx| {
                    // A file that cannot be read says so where it is played.
                    this.channels = channels.ok();
                    cx.notify();
                },
            )
        });
        cx.notify();
    }

    fn offered(&self) -> impl Iterator<Item = u32> + use<> {
        // The one that is chosen too, if the file was changed for a smaller.
        let missing = self.channels.map(|count| self.value.0.max(count));
        let last = self.channels.unwrap_or(USUAL);
        (0..=last).chain(missing.filter(move |channel| *channel > last))
    }
}

impl Render for ChannelPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let picker = Button::new(self.id.clone())
            .label(name(self.value.0))
            .dropdown_caret(true)
            .outline()
            .xsmall()
            .dropdown_menu_with_anchor(Corner::TopLeft, move |menu, _, cx| {
                let (offered, value) = {
                    let this = view.read(cx);
                    (this.offered(), this.value.0)
                };
                offered.fold(menu, |menu, channel| {
                    let view = view.clone();
                    let item = PopupMenuItem::new(name(channel)).checked(channel == value);
                    menu.item(item.on_click(move |_, window, cx| {
                        view.update(cx, |this, cx| {
                            this.value = SourceChannel(channel);
                            (this.write_back)(Box::new(this.value), window, cx);
                            cx.notify();
                        });
                    }))
                })
            });
        pulsar_reflection::prims::style::property_row(&self.label, picker, cx)
    }
}

fn picker(args: &PropertyEditorArgs<'_>, _: &mut Window, cx: &mut App) -> BoundPropertyEditor {
    let value = args.current_value.downcast_ref::<SourceChannel>();
    let picker = ChannelPicker {
        label: args.display_name.to_owned(),
        id: format!("audio-channel-{}-{}", args.id_prefix, args.prop_name).into(),
        value: value.copied().unwrap_or_default(),
        asset: String::new(),
        channels: None,
        _reading: None,
        write_back: args.write_back.clone(),
    };
    BoundPropertyEditor::new(
        cx.new(|_| picker),
        |picker: &mut ChannelPicker, value: &SourceChannel, _, cx| {
            picker.follow(cx);
            if picker.value != *value {
                picker.value = *value;
                cx.notify();
            }
        },
    )
}

inventory::submit! {
    UiPropertyEditorHint {
        type_id: TypeId::of::<SourceChannel>(),
        fn_ptr: erase_property_editor_fn_ptr(picker as PropertyEditorFactory),
    }
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;
    use std::any::Any;
    use std::rc::Rc;
    use std::sync::Arc;

    use audio_component::AudioSourceComponent;
    use pulsar_reflection::EngineClass as _;
    use ui_common::card_values::CardValues;

    use super::*;

    /// A WAV file's header and one frame.
    fn file(channels: u16) -> Vec<u8> {
        let bytes = u32::from(channels) * 2;
        let mut file = b"RIFF".to_vec();
        file.extend((36 + bytes).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16u32.to_le_bytes());
        file.extend(1u16.to_le_bytes());
        file.extend(channels.to_le_bytes());
        file.extend(48_000u32.to_le_bytes());
        file.extend((48_000 * bytes).to_le_bytes());
        file.extend((channels * 2).to_le_bytes());
        file.extend(16u16.to_le_bytes());
        file.extend(b"data");
        file.extend(bytes.to_le_bytes());
        file.extend(vec![0; bytes as usize]);
        file
    }

    #[gpui::test]
    fn it_offers_the_channels_of_the_file_beside_it(cx: &mut TestAppContext) {
        // The file is read by a worker thread.
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let card = |channels: u16, chosen: u32| {
            let path = dir.path().join(format!("{channels}.wav"));
            engine_fs::virtual_fs::write_file(&path, &file(channels)).unwrap();
            let source = AudioSourceComponent {
                sound_asset: path.to_string_lossy().into_owned().into(),
                source_channel: SourceChannel(chosen),
                ..AudioSourceComponent::default()
            };
            let properties = source.get_properties();
            let values = properties.iter().map(|p| (p.getter)(&source)).collect();
            CardValues {
                properties: Arc::new(properties),
                values: Rc::new(values),
            }
        };
        let picker = cx.new(|_| ChannelPicker {
            label: String::new(),
            id: "picker".into(),
            value: SourceChannel(0),
            asset: String::new(),
            channels: None,
            _reading: None,
            write_back: Arc::new(|_: Box<dyn Any + Send>, _: &mut Window, _: &mut App| {}),
        });
        let offered = |cx: &mut TestAppContext| -> Vec<u32> {
            picker.read_with(cx, |picker, _| picker.offered().collect())
        };
        // With no card around it, as many as are usual.
        assert_eq!(offered(cx), (0..=USUAL).collect::<Vec<_>>());
        for (channels, chosen, want) in
            [(6, 0, vec![0, 1, 2, 3, 4, 5, 6]), (2, 5, vec![0, 1, 2, 5])]
        {
            card(channels, chosen).show(|| {
                picker.update(cx, |picker, cx| {
                    picker.follow(cx);
                    picker.value = beside("source_channel").unwrap();
                });
            });
            let give_up = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while picker.read_with(cx, |picker, _| picker.channels.is_none()) {
                assert!(std::time::Instant::now() < give_up);
                std::thread::sleep(std::time::Duration::from_millis(2));
                cx.run_until_parked();
            }
            assert_eq!(offered(cx), want);
        }
        assert!(beside::<SourceChannel>("source_channel").is_none());
    }
}
