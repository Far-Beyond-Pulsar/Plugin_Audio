//! The editor's speaker icons, one image per kind of source.
//!
//! Each sound component derives a source icon row (zero while disabled) into
//! a buffer of its kind. The editor's join places each row at its owner and
//! publishes it under the kind's icon key, which the viewport icon plugin
//! draws with the kind's image. A game's renderer publishes nothing.

use helio_scene_join::{
    BufferKey, DerivationGroup, Placement, RowJoin, RowJoinKeys, RowTable, SceneDerivation,
    placement::GATE_HIDDEN,
};
use pulsar_scene_model::attachments;
use pulsar_scenedb::gpu::{GpuMirrorHandle, SceneGpuStore};
use pulsar_scenedb::{Entity, World};
use pulsar_scenedb_derive::SceneStore;
use view_icons_api::{BillboardRow, ICON_SCREEN_SIZE};

use crate::component::*;

/// One kind of speaker icon: its image and the buffers its rows pass through.
pub struct SpeakerIcon {
    /// The icon registration's id.
    pub name: &'static str,
    /// The rows the components derive.
    pub sources: &'static str,
    /// The placed rows the icon pass draws.
    pub rows: &'static str,
    pub png: &'static [u8],
}

pub const AUDIO_SOURCE_ICON: SpeakerIcon = SpeakerIcon {
    name: "audio.source_icon",
    sources: "audio_source_icon_sources",
    rows: "audio_source_icons",
    png: include_bytes!("../icons/audio_source.png"),
};
pub const AMBIENT_SOUND_ICON: SpeakerIcon = SpeakerIcon {
    name: "audio.ambient_icon",
    sources: "ambient_sound_icon_sources",
    rows: "ambient_sound_icons",
    png: include_bytes!("../icons/ambient_sound.png"),
};
pub const SOUND_EFFECT_ICON: SpeakerIcon = SpeakerIcon {
    name: "audio.effect_icon",
    sources: "sound_effect_icon_sources",
    rows: "sound_effect_icons",
    png: include_bytes!("../icons/sound_effect.png"),
};

/// Every kind of speaker icon.
pub const SPEAKER_ICONS: [&SpeakerIcon; 3] =
    [&AUDIO_SOURCE_ICON, &AMBIENT_SOUND_ICON, &SOUND_EFFECT_ICON];

const ROW_BYTES: u64 = std::mem::size_of::<BillboardRow>() as u64;
const ROW_WORDS: u32 = (ROW_BYTES / 4) as u32;
/// The word a row is gated on: its width, zero for a disabled source.
const WIDTH_WORD: u32 = 4;

/// A placed icon sits at its owner. The rest of the row is the source's.
const AT_OWNER: Placement = Placement::new(
    "speaker_icons",
    r#"
fn placement_write(row: u32, output: u32) {
    let center = placed_position(transforms[owners[row].owner_index]);
    rows_out[output] = bitcast<u32>(center.x);
    rows_out[output + 1u] = bitcast<u32>(center.y);
    rows_out[output + 2u] = bitcast<u32>(center.z);
    rows_out[output + 3u] = bitcast<u32>(0.0);
}
"#,
)
.from_owner();

/// A source's icon row before placement: a square icon that keeps its size on
/// screen, or nothing.
fn source_icon(enabled: bool) -> BillboardRow {
    if !enabled {
        return bytemuck::Zeroable::zeroed();
    }
    BillboardRow {
        world_pos: [0.0; 4],
        scale_flags: [ICON_SCREEN_SIZE, ICON_SCREEN_SIZE, 1.0, 0.0],
        color: [1.0; 4],
    }
}

/// A component's source icon row, mirrored into its kind's buffer.
macro_rules! icon_source {
    ($row:ident, $component:ident, $buffer:literal, $dispatch:ident, $clear:ident) => {
        #[derive(SceneStore, bytemuck::Pod, bytemuck::Zeroable, Clone, Copy, Debug, PartialEq)]
        #[repr(C)]
        #[gpu(layout = packed, buffer = $buffer)]
        pub struct $row {
            #[gpu]
            pub world_pos: [f32; 4],
            #[gpu]
            pub scale_flags: [f32; 4],
            #[gpu]
            pub color: [f32; 4],
        }

        fn $dispatch(mirror: &GpuMirrorHandle, row: u32, data: *const (), is_new_insert: bool) {
            // SAFETY: SceneDB reaches this only through the component's own
            // `ComponentId`, with a pointer to a live value.
            let component = unsafe { &*(data as *const $component) };
            let icon: $row = bytemuck::cast(source_icon(component.enabled));
            pulsar_scenedb::gpu::write_derived_row(mirror, row, &icon, is_new_insert);
        }

        fn $clear(mirror: &GpuMirrorHandle, row: u32) {
            pulsar_scenedb::gpu::clear_derived_row::<$row>(mirror, row);
        }

        pulsar_scenedb::pulsar_reflection::inventory::submit! {
            pulsar_scenedb::gpu::GpuMirrorRegistration {
                component_id: pulsar_scenedb::component_id::<$component>,
                dispatch: $dispatch,
            }
        }

        pulsar_scenedb::pulsar_reflection::inventory::submit! {
            pulsar_scenedb::gpu::GpuClearRegistration {
                component_id: pulsar_scenedb::component_id::<$component>,
                clear: $clear,
            }
        }
    };
}

icon_source!(
    AudioSourceIconRow,
    AudioSourceComponent,
    "audio_source_icon_sources",
    audio_source_icon_dispatch,
    audio_source_icon_clear
);
icon_source!(
    AmbientSoundIconRow,
    AmbientSoundComponent,
    "ambient_sound_icon_sources",
    ambient_sound_icon_dispatch,
    ambient_sound_icon_clear
);
icon_source!(
    SoundEffectIconRow,
    SoundEffectComponent,
    "sound_effect_icon_sources",
    sound_effect_icon_dispatch,
    sound_effect_icon_clear
);

/// Registers the icon source rows' columns.
pub fn register_columns(store: &mut SceneGpuStore, device: &std::sync::Arc<wgpu::Device>) {
    AudioSourceIconRow::register_gpu_columns_growable(store, 16, device);
    AmbientSoundIconRow::register_gpu_columns_growable(store, 16, device);
    SoundEffectIconRow::register_gpu_columns_growable(store, 16, device);
}

/// The icons' join over the owners' rows `keys`: each kind's placed rows. With
/// `editor` false it publishes nothing.
pub fn icon_join(
    device: &wgpu::Device,
    keys: RowJoinKeys,
    editor: bool,
) -> Box<dyn SceneDerivation> {
    if !editor {
        return Box::new(DerivationGroup::new("SpeakerIconsOff", Vec::new()));
    }
    let tables = SPEAKER_ICONS
        .iter()
        .map(|icon| {
            RowTable::new(
                "Speaker Icon Rows",
                BufferKey::of(icon.rows),
                BufferKey::of(icon.sources),
                ROW_BYTES,
                ROW_WORDS,
                GATE_HIDDEN,
            )
            .placed_by(AT_OWNER)
            .gated_on(WIDTH_WORD)
        })
        .collect();
    Box::new(RowJoin::new(device, "SpeakerIcons", keys, tables))
}

/// `object`'s speaker icon, for viewport picking, which tests an icon instead
/// of the object's shape: so only for an object that is nothing but sound (one
/// with other content is picked by that content).
pub fn picking_icon(world: &World, object: Entity) -> Option<[f32; 2]> {
    let instances = attachments::instances(world, object);
    let is_sound = |instance: &Entity| {
        world.get::<AudioSourceComponent>(*instance).is_some()
            || world.get::<AmbientSoundComponent>(*instance).is_some()
            || world.get::<SoundEffectComponent>(*instance).is_some()
    };
    (!instances.is_empty() && instances.iter().all(is_sound))
        .then_some([ICON_SCREEN_SIZE, ICON_SCREEN_SIZE])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disabled_source_has_an_inert_icon_row() {
        assert!(
            bytemuck::bytes_of(&source_icon(false))
                .iter()
                .all(|b| *b == 0)
        );
        assert!(source_icon(true).scale_flags[0] > 0.0);
    }

    #[test]
    fn each_kind_has_its_own_image_and_buffers() {
        for (i, a) in SPEAKER_ICONS.iter().enumerate() {
            assert!(a.png.starts_with(&[137, 80, 78, 71]), "{}", a.name);
            for b in &SPEAKER_ICONS[i + 1..] {
                assert!(a.rows != b.rows && a.sources != b.sources && a.png != b.png);
            }
        }
    }

    #[test]
    fn only_a_pure_sound_object_is_picked_by_its_icon() {
        let mut world = World::new();
        let object = world.spawn();
        let sound =
            attachments::spawn_instance(&mut world, object, attachments::NewInstance::new("s"))
                .unwrap();
        world.insert(sound, AudioSourceComponent::default());
        assert!(picking_icon(&world, object).is_some());
        let other =
            attachments::spawn_instance(&mut world, object, attachments::NewInstance::new("o"))
                .unwrap();
        world.insert(other, 7u32);
        assert!(picking_icon(&world, object).is_none());
    }
}
