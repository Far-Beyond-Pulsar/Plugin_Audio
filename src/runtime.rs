//! What the audio plugin registers for a game (and the editor).

use audio_component::{
    AmbientSoundComponent, AudioSourceComponent, FootstepComponent, ImpactSoundComponent,
    MusicComponent, SoundEffectComponent, VoiceChatComponent, reach,
};
use engine_backend::scene::level_streaming::StreamingRole;
use engine_backend::scene::{ClassSpec, ComponentsBuilder};
use pulsar_component_lifecycle::ActorTable;
use pulsar_world_registry::System;
use pulsar_world_registry::systems::COMPONENTS;

/// How noises spread, for characters that listen: a server that plays nothing
/// has them too.
const NOISES: System =
    System::new("pulsar.audio.noises", audio_component::noises::update).after(&[COMPONENTS]);
/// Starts and mixes sounds, once a tick, after the component lifecycles.
#[cfg(feature = "playback")]
const SYSTEMS: &[System] = &[
    System::new("pulsar.audio.update", audio_component::system::update).after(&[COMPONENTS]),
    NOISES,
];
/// A dedicated server plays nothing. Its characters hear what would be played.
#[cfg(not(feature = "playback"))]
const SYSTEMS: &[System] = &[
    System::new("pulsar.audio.moves", audio_component::moves::update).after(&[COMPONENTS]),
    NOISES,
];

/// What a sound component's class does as an instance begins, changes and
/// ends. What plays is followed by the system, so an instance has no tick.
fn lifecycle<T: pulsar_component_lifecycle::WorldActor>() -> Option<ActorTable> {
    Some(ActorTable {
        tick: None,
        ..ActorTable::of_world::<T>()
    })
}

/// An Impact Sound component hears what hits its object.
fn impacts() -> Option<ActorTable> {
    Some(ActorTable {
        handler_events: &[audio_component::moves::HIT],
        event: Some(audio_component::moves::struck),
        ..lifecycle::<ImpactSoundComponent>()?
    })
}

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    p.components()
        .class::<AudioSourceComponent>(ClassSpec {
            systems: SYSTEMS,
            actor: lifecycle::<AudioSourceComponent>(),
            streams_metres: Some(reach::of_source),
            ..ClassSpec::default()
        })
        .class::<AmbientSoundComponent>(ClassSpec {
            actor: lifecycle::<AmbientSoundComponent>(),
            streams_metres: Some(reach::of_zone),
            ..ClassSpec::default()
        })
        .class::<SoundEffectComponent>(ClassSpec {
            actor: lifecycle::<SoundEffectComponent>(),
            role: Some(StreamingRole::Behaviour),
            ..ClassSpec::default()
        })
        .class::<MusicComponent>(ClassSpec {
            actor: lifecycle::<MusicComponent>(),
            role: Some(StreamingRole::Behaviour),
            ..ClassSpec::default()
        })
        .class::<ImpactSoundComponent>(ClassSpec {
            actor: impacts(),
            streams: Some(reach::nothing),
            ..ClassSpec::default()
        })
        .class::<FootstepComponent>(ClassSpec {
            actor: lifecycle::<FootstepComponent>(),
            streams: Some(reach::nothing),
            ..ClassSpec::default()
        })
        .class::<VoiceChatComponent>(ClassSpec {
            actor: lifecycle::<VoiceChatComponent>(),
            role: Some(StreamingRole::Behaviour),
            ..ClassSpec::default()
        });

    // A level switch stops what the old level was playing.
    #[cfg(feature = "playback")]
    p.add(engine_backend::scene::game_hooks::LevelEndRegistration {
        origin: p.origin(),
        name: "audio.level",
        level_ended: audio_component::system::level_ended,
    });
    p.add(engine_backend::scene::game_hooks::LevelEndRegistration {
        origin: p.origin(),
        name: "audio.moves",
        level_ended: audio_component::moves::level_ended,
    });
    p.add(engine_backend::scene::game_hooks::LevelEndRegistration {
        origin: p.origin(),
        name: "audio.noises",
        level_ended: audio_component::noises::level_ended,
    });
    // Play in the editor reads the mixer before the game starts ticking.
    #[cfg(feature = "playback")]
    p.add(engine_backend::scene::game_hooks::GameSessionPrepare {
        origin: p.origin(),
        name: "audio.mixer",
        prepare: |_| audio_component::mixer::load_project_ahead(),
    });
    // A paused game is silent at once.
    #[cfg(feature = "playback")]
    p.add(engine_backend::scene::game_hooks::PauseRegistration {
        origin: p.origin(),
        name: "audio.pause",
        paused: audio_component::system::paused,
    });

    // Sessions play a sound graph or music as it was saved last.
    #[cfg(feature = "playback")]
    p.add(
        engine_backend::scene::game_hooks::AssetChangedRegistration {
            origin: p.origin(),
            name: "audio.graph",
            on_changed: |_, path| usize::from(audio_component::graph::file_changed(path)),
        },
    );
    // Sessions play through a mixer file as it is saved.
    #[cfg(feature = "playback")]
    p.add(
        engine_backend::scene::game_hooks::AssetChangedRegistration {
            origin: p.origin(),
            name: "audio.mixer",
            on_changed: |_, path| usize::from(audio_component::mixer::file_changed(path)),
        },
    );

    // The clips on a sequence's audio tracks.
    #[cfg(feature = "playback")]
    p.add(pulsar_timeline::DriverRegistration {
        origin: p.origin(),
        name: audio_component::timeline::NAME,
        label: "Audio",
        extensions: audio_component::timeline::EXTENSIONS,
        driver: &audio_component::timeline::DRIVER,
    });
    // The sound of a rendered movie, mixed without a device.
    #[cfg(feature = "playback")]
    p.add(pulsar_movie::MovieSoundRegistration {
        origin: p.origin(),
        id: "pulsar.audio.movie",
        create: audio_component::capture::MovieAudio::create,
    });

    // A sound that was written is measured and drawn again.
    #[cfg(feature = "playback")]
    p.add(
        engine_backend::scene::game_hooks::AssetChangedRegistration {
            origin: p.origin(),
            name: "audio.timeline",
            on_changed: |_, path| usize::from(audio_component::timeline::file_changed(path)),
        },
    );

    // A sound file that was written is heard as it is now.
    #[cfg(feature = "playback")]
    p.add(
        engine_backend::scene::game_hooks::AssetChangedRegistration {
            origin: p.origin(),
            name: "audio.sound",
            on_changed: |_, path| usize::from(audio_component::engine::file_changed(path)),
        },
    );
    // The editor tells of the files above as they change on disk.
    #[cfg(feature = "editor")]
    p.add(engine_fs::watchers::AssetChangeKind {
        origin: p.origin(),
        id: "audio.files",
        kind_of: |path| {
            let extension = path.extension()?.to_str()?;
            let mut known = audio_component::SoundAssetPath::recordings().chain([
                audio_component::graph::EXTENSION,
                audio_component::music::EXTENSION,
                audio_component::mixer::EXTENSION,
            ]);
            known
                .any(|known| known.eq_ignore_ascii_case(extension))
                .then_some(ui_types_common::AssetKind::Audio)
        },
    });

    // The `audio::` functions of scripts and Blueprints.
    p.add(pulsar_world_registry::ScriptFunctionsRegistration {
        origin: p.origin(),
        namespace: "audio",
        functions: audio_component::natives::all,
    });

    // ── Settings ────────────────────────────────────────────────────────────

    // The project's `audio` settings (its mixer, falloff, limits).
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

    // An assistant reads, checks and writes sound graphs, music and mixers.
    #[cfg(feature = "editor")]
    for format in audio_editor::formats(p.origin()) {
        p.add(format);
    }

    // Phones and Macs ask the players of a game with voice chat.
    #[cfg(feature = "editor")]
    p.add(pulsar_platforms::DeviceUseRegistration {
        origin: p.origin(),
        name: "audio.microphone",
        uses: pulsar_platforms::DeviceUse::Microphone,
        reason: crate::microphone::reason,
    });

    // The mixer, and what plays through it.
    #[cfg(feature = "editor")]
    p.add(ui_shell::editor_tools::EditorToolRegistration {
        origin: p.origin(),
        id: "tool.audio_mixer",
        label: audio_editor::mixer::tool_label,
        icon: ui::IconName::ControlSlider,
        order: 55,
        open: audio_editor::mixer::open,
        is_open: Some(audio_editor::mixer::is_open),
        init: None,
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
            "MusicComponent",
            "ImpactSoundComponent",
            "FootstepComponent",
            "VoiceChatComponent",
        ] {
            assert!(
                ours.iter()
                    .any(|s| s.category == "component.class" && s.label.contains(class)),
                "{class} missing: {ours:?}"
            );
        }
        #[cfg(feature = "editor")]
        for title in ["Audio mixer", "Sound graph", "Music"] {
            let is_there = ours
                .iter()
                .any(|s| s.category == "editor.asset_format" && s.label == title);
            assert!(is_there, "{title} missing: {ours:?}");
        }
        #[cfg(feature = "playback")]
        {
            let driver = pulsar_timeline::driver_for("sounds/a.ogg");
            assert_eq!(driver.map(|driver| driver.name), Some("audio"));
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
