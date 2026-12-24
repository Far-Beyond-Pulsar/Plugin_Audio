//! How loud a sound is where the listener is, and from which side of them it
//! comes. What that is on speakers or headphones is the mixer's
//! ([`quasar_audio::stage`]).
//!
//! Pure functions of the listener and a source, so they are tested without a
//! device. Levels are linear amplitude.

use pulsar_world_registry::ViewPose;
use quasar_audio::Placed;

use crate::settings::{AudioConfig, Falloff};

/// How loud a source is at `distance`: full inside `min_distance`, then falling
/// as `falloff` says, and exactly zero from `max_distance` so a source can be
/// culled.
pub fn attenuation(distance: f32, min_distance: f32, max_distance: f32, falloff: Falloff) -> f32 {
    let min = min_distance.max(0.01);
    let max = max_distance.max(min + 0.01);
    if distance <= min {
        return 1.0;
    }
    if distance >= max {
        return 0.0;
    }
    // `min / distance`, brought down to exactly zero at the far end.
    let from_inverse = |inverse: f32, floor: f32| (inverse - floor) / (1.0 - floor);
    let (inverse, floor) = (min / distance, min / max);
    match falloff {
        Falloff::Inverse => from_inverse(inverse, floor),
        Falloff::InverseSquare => from_inverse(inverse * inverse, floor * floor),
        Falloff::Linear => (max - distance) / (max - min),
    }
}

/// How a source at `source` is heard by `listener`, with `config`'s falloff.
/// With no listener it plays centred at full `volume`, and centred too when
/// `config` wants no sides.
pub fn placed(
    listener: Option<&ViewPose>,
    source: [f64; 3],
    volume: f32,
    min_distance: f32,
    max_distance: f32,
    config: &AudioConfig,
) -> Placed {
    let Some(listener) = listener else {
        return Placed::centred(volume);
    };
    let to = towards(listener, source);
    let distance = length(to);
    let level = volume * attenuation(distance, min_distance, max_distance, config.falloff);
    if !config.stereo_panning || distance <= 1e-4 {
        return Placed::centred(level);
    }
    let right = normalized(cross(listener.forward, listener.up));
    let up = cross(right, listener.forward);
    let back = listener.forward.map(|side| -side);
    // Inside the minimum distance the source surrounds the listener, so its
    // direction eases in instead of jumping sides as it passes through the
    // head.
    let there = (distance / min_distance.max(0.01)).min(1.0) / distance;
    Placed {
        level,
        to: [right, up, back].map(|side| dot(to, side) * there),
    }
}

/// How much of an ambient zone is heard `distance` from its centre: all of it
/// within `radius`, none beyond `radius + fade`. A `radius` of zero or less is
/// heard everywhere.
pub fn zone_level(distance: f32, radius: f32, fade: f32) -> f32 {
    if radius <= 0.0 || distance <= radius {
        return 1.0;
    }
    let fade = fade.max(0.01);
    (1.0 - (distance - radius) / fade).clamp(0.0, 1.0)
}

/// Metres from `listener` to `source`.
pub fn distance(listener: &ViewPose, source: [f64; 3]) -> f32 {
    length(towards(listener, source))
}

fn towards(listener: &ViewPose, source: [f64; 3]) -> [f32; 3] {
    std::array::from_fn(|i| (source[i] - listener.position[i]) as f32)
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(v: [f32; 3]) -> f32 {
    dot(v, v).sqrt()
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalized(v: [f32; 3]) -> [f32; 3] {
    let length = length(v);
    if length > 1e-6 {
        v.map(|c| c / length)
    } else {
        [1.0, 0.0, 0.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// At the origin, looking down -Z with +Y up: +X is to the right.
    fn listener() -> ViewPose {
        ViewPose {
            position: [0.0; 3],
            forward: [0.0, 0.0, -1.0],
            up: [0.0, 1.0, 0.0],
        }
    }

    #[test]
    fn falloff_runs_from_full_to_silent() {
        assert_eq!(attenuation(0.5, 1.0, 20.0, Falloff::Inverse), 1.0);
        assert_eq!(attenuation(20.0, 1.0, 20.0, Falloff::Inverse), 0.0);
        assert_eq!(attenuation(200.0, 1.0, 20.0, Falloff::Inverse), 0.0);
        let near = attenuation(2.0, 1.0, 20.0, Falloff::Inverse);
        let far = attenuation(10.0, 1.0, 20.0, Falloff::Inverse);
        assert!(near > far && far > 0.0, "{near} {far}");
    }

    #[test]
    fn a_source_is_heard_from_where_it_is() {
        let from = |source| {
            let config = AudioConfig::default();
            placed(Some(&listener()), source, 0.8, 1.0, 50.0, &config)
        };
        for (source, to) in [
            ([4.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            ([0.0, 4.0, 0.0], [0.0, 1.0, 0.0]),
            ([0.0, 0.0, 4.0], [0.0, 0.0, 1.0]),
            // Through the head: less from there than all around.
            ([-0.25, 0.0, 0.0], [-0.25, 0.0, 0.0]),
        ] {
            let heard = from(source);
            let off: f32 = heard.to.iter().zip(to).map(|(a, b)| (a - b).abs()).sum();
            assert!(off < 1e-5, "{source:?}: {heard:?}");
        }
        let level = 0.8 * attenuation(4.0, 1.0, 50.0, Falloff::Inverse);
        assert!((from([4.0, 0.0, 0.0]).level - level).abs() < 1e-5);
    }

    #[test]
    fn a_tilted_head_hears_what_is_beside_it_from_above() {
        let tilted = ViewPose {
            up: [1.0, 0.0, 0.0],
            ..listener()
        };
        let config = AudioConfig::default();
        let heard = placed(Some(&tilted), [4.0, 0.0, 0.0], 1.0, 1.0, 50.0, &config);
        assert!(heard.to[1] > 0.999, "{heard:?}");
    }

    #[test]
    fn without_a_listener_a_source_is_centred() {
        assert_eq!(
            placed(
                None,
                [100.0, 0.0, 0.0],
                0.5,
                1.0,
                2.0,
                &AudioConfig::default()
            ),
            Placed::centred(0.5)
        );
    }

    #[test]
    fn a_zone_fades_out_past_its_radius() {
        assert_eq!(zone_level(500.0, 0.0, 1.0), 1.0);
        assert_eq!(zone_level(9.0, 10.0, 4.0), 1.0);
        assert_eq!(zone_level(12.0, 10.0, 4.0), 0.5);
        assert_eq!(zone_level(15.0, 10.0, 4.0), 0.0);
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn each_falloff_runs_from_full_to_silent_at_its_own_pace() {
        let at = |falloff| attenuation(4.0, 1.0, 20.0, falloff);
        let (inverse, square, linear) = (
            at(Falloff::Inverse),
            at(Falloff::InverseSquare),
            at(Falloff::Linear),
        );
        assert!(
            square < inverse && inverse < linear,
            "{square} {inverse} {linear}"
        );
        for falloff in [Falloff::Inverse, Falloff::InverseSquare, Falloff::Linear] {
            assert_eq!(attenuation(1.0, 1.0, 20.0, falloff), 1.0);
            assert_eq!(attenuation(20.0, 1.0, 20.0, falloff), 0.0);
        }
    }

    #[test]
    fn without_panning_a_source_to_the_side_is_centred() {
        let listener = ViewPose {
            position: [0.0; 3],
            forward: [0.0, 0.0, -1.0],
            up: [0.0, 1.0, 0.0],
        };
        let config = AudioConfig {
            stereo_panning: false,
            ..AudioConfig::default()
        };
        let gain = placed(Some(&listener), [5.0, 0.0, 0.0], 1.0, 1.0, 50.0, &config);
        assert_eq!(gain.to, [0.0; 3]);
        assert!(gain.level > 0.0);
    }
}
