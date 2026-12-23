//! What the audio plugin registers for a game that draws (and the editor). A
//! dedicated server is built without it.

use audio_component::icons;
use engine_backend::scene::{ObjectJoinContext, ObjectJoinRegistration};
use engine_backend::subsystems::render::helio_renderer::{
    ViewIconImageRegistration, ViewIconRegistration,
};

fn icon_join(
    device: &wgpu::Device,
    context: &ObjectJoinContext,
) -> Box<dyn helio_scene_join::SceneDerivation> {
    let keys = helio_scene_join::RowJoinKeys {
        owners: context.owners,
        generations: context.generations,
        hidden: context.hidden,
        transforms: context.transforms,
        owner_bounds: engine_backend::scene::helio_bridge::NO_OWNER_BOUNDS,
        directional_light: None,
    };
    icons::icon_join(device, keys, context.editor)
}

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // Places each source's speaker icon at its object, in the editor only.
    p.add(ObjectJoinRegistration {
        origin: p.origin(),
        name: "audio.icons",
        order: 200,
        owner_bounds: None,
        register_columns: icons::register_columns,
        derivation: icon_join,
    });

    // One image per kind of source, drawn by the viewport icon plugin.
    for icon in icons::SPEAKER_ICONS {
        p.add(ViewIconImageRegistration {
            origin: p.origin(),
            name: icon.name,
            rows: icon.rows,
            png: icon.png,
        });
    }
    // Clicking a sound object picks its icon.
    p.add(ViewIconRegistration {
        origin: p.origin(),
        name: "audio.picking",
        icon: icons::picking_icon,
    });
}
