//! Picking a bus or a saved mix of the project's mixer, a way of listening
//! or a time in the music, in the properties and on Blueprint pins.

use std::any::TypeId;

use audio_component::mixer::{BusName, MixName, MixerFile};
use audio_component::music::{Time, TimeName};
use audio_component::settings::{HeardOn, HeardOnName};
use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::*;
use pulsar_reflection::{
    BoundPropertyEditor, PropertyEditorArgs, PropertyEditorFactory, PropertyWriteBack,
    UiPropertyEditorHint, erase_property_editor_fn_ptr, inventory,
};
use ui::Sizable as _;
use ui::button::Button;
use ui::menu::PopupMenuItem;
use ui_common::in_task::InTask as _;

/// A name that is one of those there are, in a mixer mostly.
trait Named: From<String> + std::ops::Deref<Target = str> + Send + 'static {
    fn of(mixer: &MixerFile) -> Vec<String>;
}

impl Named for BusName {
    fn of(mixer: &MixerFile) -> Vec<String> {
        mixer.buses.iter().map(|bus| bus.name.clone()).collect()
    }
}

impl Named for HeardOnName {
    fn of(_: &MixerFile) -> Vec<String> {
        HeardOn::ALL.map(|(_, name)| name.to_owned()).into()
    }
}

impl Named for TimeName {
    fn of(_: &MixerFile) -> Vec<String> {
        Time::ALL.map(|time| time.name().to_owned()).into()
    }
}

impl Named for MixName {
    fn of(mixer: &MixerFile) -> Vec<String> {
        mixer.mixes.iter().map(|mix| mix.name.clone()).collect()
    }
}

struct NamePicker {
    label: String,
    id: SharedString,
    value: String,
    names: fn(&MixerFile) -> Vec<String>,
    /// What [`Self::names`] found in the mixer last read, and what that was:
    /// the project's mixer setting and [`audio_component::mixer::changes`].
    listed: Vec<String>,
    listed_of: Option<(String, u64)>,
    reading: Option<Task<()>>,
    write: fn(String, &PropertyWriteBack, &mut Window, &mut App),
    write_back: PropertyWriteBack,
}

impl NamePicker {
    /// Read the names again, in a task, when the mixer is another or changed.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let config = engine_state::settings::global_config();
        let named = audio_component::settings::AudioConfig::from_config(config).mixer;
        let of = (named, audio_component::mixer::changes());
        if self.listed_of.as_ref() == Some(&of) {
            return;
        }
        let (names, named) = (self.names, of.0.clone());
        self.listed_of = Some(of);
        self.reading = Some(cx.in_task(
            TaskDescription::new("Read the mixer's names", "audio", TaskDuration::Short),
            // As the mixer is now, edits that are not saved included.
            move |_| names(&audio_component::mixer::load(&named)),
            |this: &mut Self, listed, cx| {
                this.listed = listed;
                cx.notify();
            },
        ));
    }
}

impl Render for NamePicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let view = cx.entity();
        let (value, names) = (self.value.clone(), self.listed.clone());
        let picker = Button::new(self.id.clone())
            .label(value.clone())
            .dropdown_caret(true)
            .outline()
            .xsmall()
            .dropdown_menu_with_anchor(Corner::TopLeft, move |menu, _, _| {
                names.clone().into_iter().fold(menu, |menu, name| {
                    let view = view.clone();
                    let item = PopupMenuItem::new(name.clone())
                        .checked(audio_component::mixer::same(&name, &value));
                    menu.item(item.on_click(move |_, window, cx| {
                        view.update(cx, |this, cx| {
                            this.value.clone_from(&name);
                            (this.write)(name.clone(), &this.write_back, window, cx);
                            cx.notify();
                        });
                    }))
                })
            });
        pulsar_reflection::prims::style::property_row(&self.label, picker, cx)
    }
}

fn picker<T: Named>(
    args: &PropertyEditorArgs<'_>,
    _: &mut Window,
    cx: &mut App,
) -> BoundPropertyEditor {
    let value = args.current_value.downcast_ref::<T>();
    let picker = NamePicker {
        label: args.display_name.to_owned(),
        id: format!("audio-name-{}-{}", args.id_prefix, args.prop_name).into(),
        value: value.map_or(String::new(), |name| name.to_string()),
        names: T::of,
        listed: Vec::new(),
        listed_of: None,
        reading: None,
        write: |name, write_back, window, cx| write_back(Box::new(T::from(name)), window, cx),
        write_back: args.write_back.clone(),
    };
    BoundPropertyEditor::new(
        cx.new(|_| picker),
        |picker: &mut NamePicker, value: &T, _, cx| {
            if picker.value != **value {
                picker.value = value.to_string();
                cx.notify();
            }
        },
    )
}

inventory::submit! {
    UiPropertyEditorHint {
        type_id: TypeId::of::<BusName>(),
        fn_ptr: erase_property_editor_fn_ptr(picker::<BusName> as PropertyEditorFactory),
    }
}
inventory::submit! {
    UiPropertyEditorHint {
        type_id: TypeId::of::<MixName>(),
        fn_ptr: erase_property_editor_fn_ptr(picker::<MixName> as PropertyEditorFactory),
    }
}
inventory::submit! {
    UiPropertyEditorHint {
        type_id: TypeId::of::<HeardOnName>(),
        fn_ptr: erase_property_editor_fn_ptr(picker::<HeardOnName> as PropertyEditorFactory),
    }
}
inventory::submit! {
    UiPropertyEditorHint {
        type_id: TypeId::of::<TimeName>(),
        fn_ptr: erase_property_editor_fn_ptr(picker::<TimeName> as PropertyEditorFactory),
    }
}
