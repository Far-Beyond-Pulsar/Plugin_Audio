//! The `audio::` functions of scripts and Blueprints: sounds that need no
//! component, each known by the handle its play function returns until it
//! ends.
//!
//! A Blueprint's unset number is 0, so what a play function takes means
//! something sensible at 0; volume and pitch have functions of their own,
//! and called right after the play function they hold from its first sample.

use glam::Vec3;
use pulsar_class::replication::local_player;
use pulsar_script_vm::{Host, NativeBuilder, NativeFn, Obj, ScriptError};

use crate::component::{self, AudioRequest, AudioSourceComponent, Place, Player, Sound};
use crate::graph::{Parameters, Value, key};
use crate::mixer::{EFFECTS, INTERFACE};
use crate::music::Time;
use crate::settings::{AudioConfig, HeardOn};

/// What the plugin's root registers.
pub fn all() -> Vec<NativeFn> {
    vec![
        play_sound(),
        play_sound_at(),
        play_sound_in_time(),
        stop_sound(),
        set_sound_volume(),
        set_sound_pitch(),
        set_sound_bus(),
        is_sound_playing(),
        set_sound_parameter(),
        set_sound_text_parameter(),
        set_parameter(),
        set_text_parameter(),
        set_bus_volume(),
        bus_volume(),
        start_mix(),
        stop_mix(),
        is_mix_on(),
        set_listening_on(),
        listening_on(),
        start_talking(),
        stop_talking(),
        set_microphone_on(),
        is_microphone_on(),
        microphones(),
        set_microphone(),
        microphone(),
        open_microphone(),
        try_microphone(),
        microphone_level(),
        mute_player(),
        is_player_talking(),
        player_voice_level(),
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
    bus: &str,
    place: Place,
    on: Time,
) -> Result<i64, ScriptError> {
    if asset.trim().is_empty() {
        tracing::warn!("audio: a script played a sound without naming one");
        return Ok(0);
    }
    let sound = Sound {
        asset: asset.into(),
        channel: 0,
        volume: 1.0,
        pitch: 1.0,
        priority: 1.0,
        looping,
        fade_in: 0.0,
        place,
        bus: bus.to_owned(),
        parameters: Parameters::new(),
        on,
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
        play(host, sound, looping, INTERFACE, Place::Screen, Time::Now)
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
                ignores_walls: false,
            };
            play(host, sound, looping, EFFECTS, place, Time::Now)
        },
    )
}

fn play_sound_in_time() -> NativeFn {
    node(
        "audio::play_sound_in_time",
        "Play Sound In Time",
        "Play a sound file (project-relative) the same in both ears, exactly on the next beat of \
         the music that plays: `on` is Beat, Bar or Section End. Without music it plays at once. \
         The result is the sound's handle.",
    )
    .attr("pin_type.sound", "SoundAssetPath")
    .attr("pin_type.on", "TimeName")
    .params(["sound", "on"])
    .build(|host: &mut Host, sound: String, on: String| {
        // An unset pin is empty.
        let on = match Time::named(&on) {
            Some(on) => on,
            None if on.trim().is_empty() => Time::Beat,
            None => {
                tracing::warn!(
                    "audio: a script played a sound on '{on}', which is none of Beat, Bar and \
                     Section End"
                );
                Time::Beat
            }
        };
        play(host, sound, false, INTERFACE, Place::Screen, on)
    })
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

fn set_sound_bus() -> NativeFn {
    node(
        "audio::set_sound_bus",
        "Set Sound Bus",
        "The bus of the project's mixer a playing sound goes through, by the sound's handle.",
    )
    .attr("pin_type.bus", "BusName")
    .params(["handle", "bus"])
    .build(|host: &mut Host, handle: i64, bus: String| {
        ask(host, AudioRequest::SetBus { handle, bus })
    })
}

fn tell_sound(host: &mut Host, handle: i64, name: &str, value: Value) -> Result<(), ScriptError> {
    let (player, name) = (Player::Handle(handle), key(name));
    ask(
        host,
        AudioRequest::SetParameter {
            player,
            name,
            value,
        },
    )
}

fn set_sound_parameter() -> NativeFn {
    node(
        "audio::set_sound_parameter",
        "Set Sound Parameter",
        "Tell a playing sound graph or music a number of the game, by the sound's handle and the \
         parameter's name: the speed of an engine, how near a fight is.",
    )
    .params(["handle", "name", "value"])
    .build(|host: &mut Host, handle: i64, name: String, value: f64| {
        tell_sound(host, handle, &name, Value::Number(value as f32))
    })
}

fn set_sound_text_parameter() -> NativeFn {
    node(
        "audio::set_sound_text_parameter",
        "Set Sound Text Parameter",
        "Tell a playing sound graph or music a text of the game, by the sound's handle and the \
         parameter's name: what something is made of. Called right after the play function it \
         holds as the sound starts. The parameter `section` of any music names a section to go \
         to.",
    )
    .params(["handle", "name", "value"])
    .build(
        |host: &mut Host, handle: i64, name: String, value: String| {
            tell_sound(host, handle, &name, Value::Text(value))
        },
    )
}

fn tell_all(host: &mut Host, name: &str, value: Value) -> Result<(), ScriptError> {
    component::want(host.world_mut()?, |wanted| {
        wanted.parameters.insert(key(name), value);
    });
    Ok(())
}

fn set_parameter() -> NativeFn {
    node(
        "audio::set_parameter",
        "Set Audio Parameter",
        "Tell every sound graph and all music a number of the game, by the parameter's name: the time of \
         day, the health of the player. A sound that was told its own keeps that. It holds \
         until the game ends.",
    )
    .params(["name", "value"])
    .build(|host: &mut Host, name: String, value: f64| {
        tell_all(host, &name, Value::Number(value as f32))
    })
}

fn set_text_parameter() -> NativeFn {
    node(
        "audio::set_text_parameter",
        "Set Audio Text Parameter",
        "Tell every sound graph and all music a text of the game, by the parameter's name: the weather, the \
         kind of place the player is in. A sound that was told its own keeps that. It holds \
         until the game ends.",
    )
    .params(["name", "value"])
    .build(|host: &mut Host, name: String, value: String| tell_all(host, &name, Value::Text(value)))
}

fn set_bus_volume() -> NativeFn {
    node(
        "audio::set_bus_volume",
        "Set Bus Volume",
        "How loud a bus of the project's mixer is, on top of its fader: 1 leaves it as it was \
         made, 0 is silent. For the volume settings of a player. It holds until the game ends.",
    )
    .attr("pin_type.bus", "BusName")
    .params(["bus", "volume"])
    .build(|host: &mut Host, bus: String, volume: f64| {
        let volume = bus_gain(volume);
        component::want(host.world_mut()?, |wanted| {
            wanted.volumes.insert(key(&bus), volume);
        });
        Ok::<_, ScriptError>(())
    })
}

/// What a script's number is as a bus's volume: a large `f64` is infinite as
/// an `f32`, so it is looked at after the cast.
fn bus_gain(volume: f64) -> f32 {
    let volume = volume as f32;
    if volume.is_finite() {
        volume.max(0.0)
    } else {
        1.0
    }
}

#[cfg(test)]
#[test]
fn a_bus_volume_that_is_none_leaves_the_bus() {
    for bad in [f64::NAN, f64::INFINITY, 1e300] {
        assert_eq!(bus_gain(bad), 1.0, "{bad}");
    }
    assert_eq!(bus_gain(-1.0), 0.0);
}

fn bus_volume() -> NativeFn {
    node(
        "audio::bus_volume",
        "Bus Volume",
        "The volume Set Bus Volume gave a bus, or 1.",
    )
    .attr("pin_type.bus", "BusName")
    .params(["bus"])
    .side_effect_free()
    .build(|host: &mut Host, bus: String| {
        let wanted = component::wanted(host.world());
        wanted
            .and_then(|wanted| wanted.volumes.get(&key(&bus)))
            .map_or(1.0, |volume| f64::from(*volume))
    })
}

fn start_mix() -> NativeFn {
    node(
        "audio::start_mix",
        "Start Mix",
        "Fade in a saved mix of the project's mixer, such as the one of a pause menu. Mixes \
         that are on together add up. It is on until Stop Mix, or the end of the level.",
    )
    .attr("pin_type.mix", "MixName")
    .params(["mix"])
    .build(|host: &mut Host, mix: String| {
        component::want(host.world_mut()?, |wanted| {
            wanted.mixes.insert(key(&mix));
        });
        Ok::<_, ScriptError>(())
    })
}

fn stop_mix() -> NativeFn {
    node(
        "audio::stop_mix",
        "Stop Mix",
        "Fade out a saved mix that Start Mix switched on.",
    )
    .attr("pin_type.mix", "MixName")
    .params(["mix"])
    .build(|host: &mut Host, mix: String| {
        component::want(host.world_mut()?, |wanted| {
            wanted.mixes.remove(&key(&mix));
        });
        Ok::<_, ScriptError>(())
    })
}

fn is_mix_on() -> NativeFn {
    node(
        "audio::is_mix_on",
        "Is Mix On",
        "Whether a saved mix is switched on.",
    )
    .attr("pin_type.mix", "MixName")
    .params(["mix"])
    .side_effect_free()
    .build(|host: &mut Host, mix: String| {
        component::wanted(host.world()).is_some_and(|wanted| wanted.mixes.contains(&key(&mix)))
    })
}

fn set_listening_on() -> NativeFn {
    node(
        "audio::set_listening_on",
        "Set Listening On",
        "What the player listens with: Headphones, Speakers, or Automatic to go by what the \
         system says is plugged in. For the settings of a player. On headphones, sounds in the \
         world are heard all around. It holds until the game ends.",
    )
    .attr("pin_type.with", "HeardOnName")
    .params(["with"])
    .build(|host: &mut Host, with: String| {
        let Some(heard_on) = HeardOn::named(&with) else {
            tracing::warn!(
                "audio: a script chose to listen on '{with}', which is none of Automatic, \
                 Speakers and Headphones"
            );
            return Ok(());
        };
        component::want(host.world_mut()?, |wanted| {
            wanted.heard_on = Some(heard_on);
        });
        Ok::<_, ScriptError>(())
    })
}

fn listening_on() -> NativeFn {
    node(
        "audio::listening_on",
        "Listening On",
        "What the player listens with: what Set Listening On chose, or the project's setting.",
    )
    .side_effect_free()
    .build(|host: &mut Host| {
        let chosen = component::wanted(host.world()).and_then(|wanted| wanted.heard_on);
        let heard_on = chosen.unwrap_or_else(|| {
            AudioConfig::from_config(engine_state::settings::global_config()).heard_on
        });
        heard_on.name().to_owned()
    })
}

fn talk(name: &str, title: &str, doc: &str, talks: bool) -> NativeFn {
    node(name, title, doc).build(move |host: &mut Host| {
        component::want(host.world_mut()?, |wanted| wanted.talks = talks);
        Ok::<_, ScriptError>(())
    })
}

fn start_talking() -> NativeFn {
    talk(
        "audio::start_talking",
        "Start Talking",
        "Send what the player here says to the others, until Stop Talking: for the key of a Voice \
         Chat component that is set to Push To Talk.",
        true,
    )
}

fn stop_talking() -> NativeFn {
    talk(
        "audio::stop_talking",
        "Stop Talking",
        "Stop sending what the player here says, after Start Talking.",
        false,
    )
}

fn set_microphone_on() -> NativeFn {
    node(
        "audio::set_microphone_on",
        "Set Microphone On",
        "Whether the microphone of the player here may be used at all, for their settings. Off, \
         it is closed. It holds until the game ends.",
    )
    .params(["on"])
    .build(|host: &mut Host, on: bool| {
        component::want(host.world_mut()?, |wanted| wanted.is_mute = !on);
        Ok::<_, ScriptError>(())
    })
}

fn is_microphone_on() -> NativeFn {
    node(
        "audio::is_microphone_on",
        "Is Microphone On",
        "Whether the player here lets their microphone be used (Set Microphone On).",
    )
    .side_effect_free()
    .build(|host: &mut Host| !component::wanted(host.world()).is_some_and(|wanted| wanted.is_mute))
}

fn microphones() -> NativeFn {
    node(
        "audio::microphones",
        "Get Microphones",
        "The names of the microphones the player here has, for them to choose one in their \
         settings (Set Microphone). Call it again to see one that was plugged in.",
    )
    .build(|host: &mut Host| Ok::<_, ScriptError>(component::microphones(host.world_mut()?)))
}

fn set_microphone() -> NativeFn {
    node(
        "audio::set_microphone",
        "Set Microphone",
        "Use the microphone of this name (Get Microphones). While it is not plugged in the \
         system's default one is used, and always with an empty name. It holds until the game \
         ends: keep the name with the player's other settings.",
    )
    .params(["name"])
    .build(|host: &mut Host, name: String| {
        component::want(host.world_mut()?, |wanted| wanted.microphone = name);
        Ok::<_, ScriptError>(())
    })
}

fn microphone() -> NativeFn {
    node(
        "audio::microphone",
        "Get Microphone",
        "The name Set Microphone was given; empty for the system's default one.",
    )
    .side_effect_free()
    .build(|host: &mut Host| {
        component::wanted(host.world()).map_or_else(String::new, |wanted| wanted.microphone.clone())
    })
}

fn open_microphone() -> NativeFn {
    node(
        "audio::open_microphone",
        "Get Open Microphone",
        "The name of the microphone that listens now; empty while none does.",
    )
    .side_effect_free()
    .build(|host: &mut Host| component::open_microphone(host.world()).to_owned())
}

fn try_microphone() -> NativeFn {
    node(
        "audio::try_microphone",
        "Try Microphone",
        "Let the player here hear themselves as others would, to choose and place their \
         microphone. The others do not hear them meanwhile. It needs no Voice Chat component and \
         no other players, and is on until switched off, or the end of the level.",
    )
    .params(["on"])
    .build(|host: &mut Host, on: bool| {
        component::want(host.world_mut()?, |wanted| wanted.tries_microphone = on);
        Ok::<_, ScriptError>(())
    })
}

fn microphone_level() -> NativeFn {
    node(
        "audio::microphone_level",
        "Get Microphone Level",
        "How loud the player here is, from 0 to 1, while they are sent or try their microphone: \
         for a bar in their settings.",
    )
    .side_effect_free()
    .build(|host: &mut Host| {
        let me = local_player(host.world());
        voice_level(host, me).map_or(0.0, f64::from)
    })
}

fn mute_player() -> NativeFn {
    node(
        "audio::mute_player",
        "Mute Player",
        "Do not hear what a player says, by their number, or hear them again. Only for the player \
         here. It holds until the game ends.",
    )
    .params(["player", "muted"])
    .build(|host: &mut Host, player: i64, muted: bool| {
        component::want(host.world_mut()?, |wanted| {
            if muted {
                wanted.silenced.insert(player);
            } else {
                wanted.silenced.remove(&player);
            }
        });
        Ok::<_, ScriptError>(())
    })
}

/// How loud `player` speaks, while they do.
fn voice_level(host: &Host, player: i64) -> Option<f32> {
    let mut talking = component::talking(host.world());
    let of = talking.find(|(talker, _)| *talker == player);
    of.map(|(_, level)| level)
}

fn is_player_talking() -> NativeFn {
    node(
        "audio::is_player_talking",
        "Is Player Talking",
        "Whether a player says something the player here may hear, by their number: for a sign \
         over their head. The player here too, while they are sent.",
    )
    .params(["player"])
    .side_effect_free()
    .build(|host: &mut Host, player: i64| voice_level(host, player).is_some())
}

fn player_voice_level() -> NativeFn {
    node(
        "audio::player_voice_level",
        "Player Voice Level",
        "How loud a player speaks now, from 0 to 1, by their number: to move the mouth of their \
         character by. 0 while they do not.",
    )
    .params(["player"])
    .side_effect_free()
    .build(|host: &mut Host, player: i64| f64::from(voice_level(host, player).unwrap_or(0.0)))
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
