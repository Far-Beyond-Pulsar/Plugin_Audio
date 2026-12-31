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

/// Metres a second sound goes in air.
pub const SPEED_OF_SOUND: f32 = 343.0;

/// Faster than this, between two ticks, is a jump (a camera cut, a teleport,
/// a portal) and not a movement.
const JUMP: f32 = SPEED_OF_SOUND / 2.0;

/// What the pitch of a source is multiplied by because it and the listener
/// moved in the last `seconds`: higher while they close, lower while they
/// part. `amount` scales the effect, 0 for none and 1 as it would be.
pub fn doppler(listener: [[f64; 3]; 2], source: [[f64; 3]; 2], seconds: f32, amount: f32) -> f32 {
    if !(seconds > 0.0) || amount <= 0.0 {
        return 1.0;
    }
    let velocity = |[before, now]: [[f64; 3]; 2]| -> [f32; 3] {
        std::array::from_fn(|i| (now[i] - before[i]) as f32 / seconds)
    };
    let (ears, moving) = (velocity(listener), velocity(source));
    if length(ears) > JUMP || length(moving) > JUMP {
        return 1.0;
    }
    // From the source to the listener.
    let to: [f32; 3] = std::array::from_fn(|i| (listener[1][i] - source[1][i]) as f32);
    if length(to) <= 1e-3 {
        return 1.0;
    }
    let to = normalized(to);
    let factor = (SPEED_OF_SOUND - dot(ears, to)) / (SPEED_OF_SOUND - dot(moving, to));
    (1.0 + (factor - 1.0) * amount).clamp(0.5, 2.0)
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

    /// Numbers of a level are `f64`, and a listener far from its middle hears
    /// what they would hear there: on the other side of a planet, or of the way
    /// to its moon.
    #[test]
    fn a_sound_far_from_the_middle_of_the_level_is_heard_the_same() {
        let config = AudioConfig::default();
        for far in [6_371_000.0, -384_400_000.0] {
            let middle = [far, 0.5 * far, -far];
            for source in [[4.0, 0.25, -1.0], [-0.25, 0.0, 0.0], [0.001, 30.0, 7.0]] {
                let moved = |at: [f64; 3]| [0, 1, 2].map(|axis| at[axis] + middle[axis]);
                let there = ViewPose {
                    position: moved(listener().position),
                    ..listener()
                };
                let near = placed(Some(&listener()), source, 0.8, 1.0, 50.0, &config);
                let heard = placed(Some(&there), moved(source), 0.8, 1.0, 50.0, &config);
                let sides = heard.to.iter().zip(near.to);
                let off: f32 = sides.map(|(a, b)| (a - b).abs()).sum();
                assert!(
                    off < 1e-5 && (heard.level - near.level).abs() < 1e-5,
                    "{source:?} at {far}: {heard:?}, not {near:?}"
                );
            }
        }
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

    /// A source that keeps its place beside the listener is heard the same
    /// wherever in a large world the two are.
    #[test]
    fn far_from_the_world_origin_a_source_is_heard_as_at_it() {
        let config = AudioConfig::default();
        let near = placed(Some(&listener()), [3.0, 1.0, -2.0], 0.8, 1.0, 50.0, &config);
        for offset in [1.0e7, -4.0e7, 1.5e11] {
            let moved = ViewPose {
                position: [offset; 3],
                ..listener()
            };
            let source = [offset + 3.0, offset + 1.0, offset - 2.0];
            let heard = placed(Some(&moved), source, 0.8, 1.0, 50.0, &config);
            assert!(
                (heard.level - near.level).abs() < 1e-4,
                "{offset}: {heard:?}"
            );
            let off: f32 = heard
                .to
                .iter()
                .zip(near.to)
                .map(|(a, b)| (a - b).abs())
                .sum();
            assert!(off < 1e-4, "{offset}: {heard:?}");
            assert!((distance(&moved, source) - 14.0f32.sqrt()).abs() < 1e-4);
        }
    }

    /// Around the listener and past them, and as the listener turns: the
    /// direction follows without jumps, and the level only the distance.
    #[test]
    fn a_source_and_a_head_on_the_move_are_heard_where_they_are() {
        let config = AudioConfig::default();
        let at =
            |listener: &ViewPose, source| placed(Some(listener), source, 1.0, 1.0, 100.0, &config);
        let steps = 360;
        let angle = |step: i32| (step as f64 / steps as f64) * std::f64::consts::TAU;
        let (mut last, level) = (None::<Placed>, at(&listener(), [0.0, 0.0, -10.0]).level);
        for step in 0..=steps {
            let (sin, cos) = angle(step).sin_cos();
            // Ahead, then to the right, behind, to the left.
            let heard = at(&listener(), [10.0 * sin, 0.0, -10.0 * cos]);
            assert!((heard.level - level).abs() < 1e-5, "{step}: {heard:?}");
            assert!((heard.to[0] - sin as f32).abs() < 1e-5, "{step}: {heard:?}");
            assert!((heard.to[2] + cos as f32).abs() < 1e-5, "{step}: {heard:?}");
            // The head turned right by the same angle hears it go left.
            let turned = ViewPose {
                forward: [sin as f32, 0.0, -cos as f32],
                ..listener()
            };
            let ahead = at(&turned, [0.0, 0.0, -10.0]);
            assert!((ahead.to[0] + sin as f32).abs() < 1e-5, "{step}: {ahead:?}");
            assert!((ahead.to[2] + cos as f32).abs() < 1e-5, "{step}: {ahead:?}");
            if let Some(last) = last {
                let jump: f32 = heard
                    .to
                    .iter()
                    .zip(last.to)
                    .map(|(a, b)| (a - b).abs())
                    .sum();
                assert!(jump < 0.05, "{step}: {jump}");
            }
            last = Some(heard);
        }
        // Past the listener on a straight line: loudest abreast of them.
        let levels: Vec<f32> = (-200..=200)
            .map(|x| at(&listener(), [x as f64 * 0.25, 0.0, -5.0]).level)
            .collect();
        let loudest = levels.iter().copied().fold(0.0, f32::max);
        assert_eq!(levels[200], loudest);
        assert!(levels[..=200].windows(2).all(|p| p[0] <= p[1]));
        assert!(levels[200..].windows(2).all(|p| p[0] >= p[1]));
    }

    #[test]
    fn closing_raises_the_pitch_and_parting_lowers_it() {
        let still = [[0.0; 3]; 2];
        // 34.3 m/s is a tenth of the speed of sound, over a 0.1 s tick.
        let closing = [[103.43, 0.0, 0.0], [100.0, 0.0, 0.0]];
        let parting = [[100.0, 0.0, 0.0], [103.43, 0.0, 0.0]];
        let near = |a: f32, b: f32| assert!((a - b).abs() < 1e-4, "{a} {b}");
        near(doppler(still, closing, 0.1, 1.0), 1.0 / 0.9);
        near(doppler(still, parting, 0.1, 1.0), 1.0 / 1.1);
        // The listener going towards a still source.
        near(
            doppler(
                [[0.0; 3], [3.43, 0.0, 0.0]],
                [[100.0, 0.0, 0.0]; 2],
                0.1,
                1.0,
            ),
            1.1,
        );
        // Passing abreast, or going the same way at the same speed.
        near(
            doppler(still, [[-1.0, 10.0, 0.0], [1.0, 10.0, 0.0]], 0.1, 1.0),
            (343.0) / (343.0 + 20.0 * 1.0 / 101.0_f32.sqrt()),
        );
        near(
            doppler(parting, [[110.0, 0.0, 0.0], [113.43, 0.0, 0.0]], 0.1, 1.0),
            1.0,
        );
        // Half the effect, none, and a jump across the level.
        near(
            doppler(still, closing, 0.1, 0.5),
            1.0 + (1.0 / 0.9 - 1.0) * 0.5,
        );
        near(doppler(still, closing, 0.1, 0.0), 1.0);
        near(
            doppler(still, [[900.0, 0.0, 0.0], [100.0, 0.0, 0.0]], 0.1, 1.0),
            1.0,
        );
        near(doppler(still, closing, 0.0, 1.0), 1.0);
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
