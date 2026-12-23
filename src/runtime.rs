//! What the audio plugin registers for a game (and the editor).

use audio_component::{AmbientSoundComponent, AudioSourceComponent, SoundEffectComponent};
use engine_backend::scene::{ClassSpec, ComponentsBuilder};
use pulsar_world_registry::System;
#[cfg(feature = "playback")]
use pulsar_world_registry::systems::COMPONENTS;

/// Starts and mixes sounds, once a tick, after the component lifecycles.
#[cfg(feature = "playback")]
const SYSTEMS: &[System] =
    &[System::new("pulsar.audio.update", audio_component::system::update).after(&[COMPONENTS])];
/// A dedicated server plays nothing.
#[cfg(not(feature = "playback"))]
const SYSTEMS: &[System] = &[];

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    p.components()
        .class::<AudioSourceComponent>(ClassSpec {
            systems: SYSTEMS,
            ..ClassSpec::default()
        })
        .class::<AmbientSoundComponent>(ClassSpec::default())
        .class::<SoundEffectComponent>(ClassSpec::default());

    // A level switch stops what the old level was playing.
    #[cfg(feature = "playback")]
    p.add(engine_backend::scene::game_hooks::LevelEndRegistration {
        origin: p.origin(),
        name: "audio.level",
        level_ended: audio_component::system::level_ended,
    });

    // ── Settings ────────────────────────────────────────────────────────────

    // The project's `audio` settings (volumes, falloff, limits).
    p.add(pulsar_settings::project::ProjectSettingsRegistration {
        origin: p.origin(),
        name: "audio.mix",
        register: audio_component::settings::register,
    });

    #[cfg(feature = "gpu")]
    crate::rendering::build(p);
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
