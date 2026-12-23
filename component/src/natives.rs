//! The `audio::` functions of scripts and Blueprints: sounds that need no
//! component, each known by the handle its play function returns until it
//! ends.
//!
//! A Blueprint's unset number is 0, so what a play function takes means
//! something sensible at 0; volume and pitch have functions of their own,
//! and called right after the play function they hold from its first sample.

use glam::Vec3;
use pulsar_script_vm::{Host, NativeBuilder, NativeFn, Obj, ScriptError};

use crate::component::{self, AudioRequest, AudioSourceComponent, Place, Player, Sound};
use crate::settings::Bus;

/// What the plugin's root registers.
pub fn all() -> Vec<NativeFn> {
    vec![
        play_sound(),
        play_sound_at(),
        stop_sound(),
        set_sound_volume(),
        set_sound_pitch(),
        is_sound_playing(),
    ]
}

fn node(name: &str, title: &str, doc: &str) -> NativeBuilder {
    NativeFn::builder(name)
        .doc(doc)
        .attr("category", "Audio")
        .attr("display_name", title)
}

/// Queue `request` for the audio system.
fn ask(host: &mut Host, request: AudioRequest) -> Result<(), ScriptError> {
    component::request(host.world_mut()?, request);
    Ok(())
}

/// Ask for `asset`. The handle is 0, which names no sound, without one.
fn play(
    host: &mut Host,
    asset: String,
    looping: bool,
    bus: Bus,
    place: Place,
) -> Result<i64, ScriptError> {
    if asset.trim().is_empty() {
        tracing::warn!("audio: a script played a sound without naming one");
        return Ok(0);
    }
    let sound = Sound {
        asset,
        volume: 1.0,
        pitch: 1.0,
        priority: 1.0,
        looping,
        fade_in: 0.0,
        place,
        bus,
    };
    Ok(component::play(host.world_mut()?, sound))
}

fn play_sound() -> NativeFn {
    node(
        "audio::play_sound",
        "Play Sound",
        "Play a sound file (project-relative) the same in both ears: an interface or pickup \
         sound, music. The result is the sound's handle, for the other sound functions. It \
         stops when the level ends; a sound that outlives a level belongs on a component of \
         the game instance.",
    )
    .attr("pin_type.sound", "SoundAssetPath")
    .params(["sound", "looping"])
    .build(|host: &mut Host, sound: String, looping: bool| {
        play(host, sound, looping, Bus::Effect, Place::Screen)
    })
}

fn play_sound_at() -> NativeFn {
    node(
        "audio::play_sound_at",
        "Play Sound At",
        "Play a sound file (project-relative) at a place in the world: quieter with distance, \
         from its side of the view, silent from `radius` metres on (0 is 30). The result is \
         the sound's handle. A sound that follows an object is an Audio Source component.",
    )
    .attr("pin_type.sound", "SoundAssetPath")
    .params(["sound", "position", "radius", "looping"])
    .build(
        |host: &mut Host, sound: String, position: Obj<Vec3>, radius: f64, looping: bool| {
            let usual = AudioSourceComponent::default();
            let radius = if radius > 0.0 {
                radius as f32
            } else {
                usual.max_distance
            };
            let place = Place::Point {
                position: position.0.as_dvec3().to_array(),
                min_distance: usual.min_distance.min(radius),
                max_distance: radius,
            };
            play(host, sound, looping, Bus::Source, place)
        },
    )
}

fn stop_sound() -> NativeFn {
    node(
        "audio::stop_sound",
        "Stop Sound",
        "Stop a sound by its handle, fading out over `fade` seconds. One that has ended is \
         left alone.",
    )
    .params(["handle", "fade"])
    .build(|host: &mut Host, handle: i64, fade: f64| {
        let (player, fade) = (Player::Handle(handle), fade as f32);
        ask(host, AudioRequest::Stop { player, fade })
    })
}

fn set_sound_volume() -> NativeFn {
    node(
        "audio::set_sound_volume",
        "Set Sound Volume",
        "How loud a playing sound is, by its handle: 1 is as its file.",
    )
    .params(["handle", "volume"])
    .build(|host: &mut Host, handle: i64, volume: f64| {
        let volume = volume as f32;
        ask(host, AudioRequest::SetVolume { handle, volume })
    })
}

fn set_sound_pitch() -> NativeFn {
    node(
        "audio::set_sound_pitch",
        "Set Sound Pitch",
        "How fast a playing sound plays, by its handle: 1 is as its file, 2 an octave up and \
         half as long.",
    )
    .params(["handle", "pitch"])
    .build(|host: &mut Host, handle: i64, pitch: f64| {
        let pitch = pitch as f32;
        ask(host, AudioRequest::SetPitch { handle, pitch })
    })
}

fn is_sound_playing() -> NativeFn {
    node(
        "audio::is_sound_playing",
        "Is Sound Playing",
        "Whether the sound of a handle has yet to end. One too far away to hear plays too.",
    )
    .params(["handle"])
    .side_effect_free()
    .build(|host: &mut Host, handle: i64| component::is_playing(host.world(), handle))
}
