//! What the audio plugin registers for a game (and the editor).

use audio_component::icons;
use audio_component::{AmbientSoundComponent, AudioSourceComponent, SoundEffectComponent};
use engine_backend::scene::{
    ClassSpec, ComponentsBuilder, ObjectJoinContext, ObjectJoinRegistration,
};
use engine_backend::subsystems::render::helio_renderer::{
    ViewIconImageRegistration, ViewIconRegistration,
};
use pulsar_component_lifecycle::{ActorTable, WorldActor};
use pulsar_world_registry::{System, systems::COMPONENTS};

/// Starts and mixes sounds, once a tick, after the component lifecycles.
const UPDATE: System =
    System::new("pulsar.audio.update", audio_component::system::update).after(&[COMPONENTS]);

/// What a sound component's class does as an instance begins, changes and
/// ends. What plays is followed by the system, so an instance has no tick.
fn lifecycle<T: WorldActor>() -> ActorTable {
    ActorTable {
        tick: None,
        ..ActorTable::of_world::<T>()
    }
}

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    p.components()
        .class::<AudioSourceComponent>(ClassSpec {
            systems: &[UPDATE],
            actor: Some(lifecycle::<AudioSourceComponent>()),
            ..ClassSpec::default()
        })
        .class::<AmbientSoundComponent>(ClassSpec {
            actor: Some(lifecycle::<AmbientSoundComponent>()),
            ..ClassSpec::default()
        })
        .class::<SoundEffectComponent>(ClassSpec {
            actor: Some(lifecycle::<SoundEffectComponent>()),
            ..ClassSpec::default()
        });

    // A level switch stops what the old level was playing.
    p.add(engine_backend::scene::game_hooks::LevelEndRegistration {
        origin: p.origin(),
        name: "audio.level",
        level_ended: audio_component::system::level_ended,
    });
    // A paused game is silent at once.
    p.add(engine_backend::scene::game_hooks::PauseRegistration {
        origin: p.origin(),
        name: "audio.pause",
        paused: audio_component::system::paused,
    });

    // The `audio::` functions of scripts and Blueprints.
    p.add(pulsar_world_registry::ScriptFunctionsRegistration {
        origin: p.origin(),
        namespace: "audio",
        functions: audio_component::natives::all,
    });

    // ── Settings ────────────────────────────────────────────────────────────

    // The project's `audio` settings (volumes, falloff, limits).
    p.add(pulsar_settings::project::ProjectSettingsRegistration {
        origin: p.origin(),
        name: "audio.mix",
        register: audio_component::settings::register,
    });

    // ── Editor ─────────────────────────────────────────────────────────────

    // A sound file opens in a tab that plays it.
    #[cfg(feature = "editor")]
    p.add(plugin_manager::PluginEditorProvider {
        origin: p.origin(),
        id: audio_editor::PROVIDER,
        create: || std::sync::Arc::new(audio_editor::SoundProvider),
    });

    // ── Editor icons ────────────────────────────────────────────────────────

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

#[cfg(test)]
mod tests {
    /// Every registration of the plugin names this root, so it resolves to
    /// the plugin's id.
    #[test]
    fn every_registration_resolves_to_the_plugin() {
        let ours: Vec<_> = pulsar_plugins::contributions()
            .into_iter()
            .filter(|summary| summary.origin == pulsar_plugins::origin!())
            .collect();
        for class in [
            "AudioSourceComponent",
            "AmbientSoundComponent",
            "SoundEffectComponent",
        ] {
            assert!(
                ours.iter()
                    .any(|s| s.category == "component.class" && s.label.contains(class)),
                "{class} missing: {ours:?}"
            );
        }
        for summary in &ours {
            assert_eq!(
                pulsar_plugins::plugin_of(summary.origin).map(|plugin| plugin.id.as_str()),
                Some("pulsar.audio"),
                "{summary:?}"
            );
        }
    }
}
