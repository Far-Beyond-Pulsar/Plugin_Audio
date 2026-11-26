//! Where a sound is heard from: distance falloff and stereo placement.
//!
//! Pure functions of the listener and a source, so they are tested without a
//! device. Gains are linear amplitude.

use pulsar_world_registry::ViewPose;

/// A source's left and right gains.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StereoGain {
    pub left: f32,
    pub right: f32,
}

impl StereoGain {
    /// The same level in both ears (a sound with no place in the world).
    pub fn centred(volume: f32) -> Self {
        Self {
            left: volume,
            right: volume,
        }
    }

    /// The louder of the two, for ranking voices.
    pub fn peak(self) -> f32 {
        self.left.max(self.right)
    }
}

/// How loud a source is at `distance`: full inside `min_distance`, then
/// falling as `min / distance` (an object half as near is 6 dB louder),
/// brought down to exactly zero at `max_distance` so a source can be culled.
pub fn attenuation(distance: f32, min_distance: f32, max_distance: f32) -> f32 {
    let min = min_distance.max(0.01);
    let max = max_distance.max(min + 0.01);
    if distance <= min {
        return 1.0;
    }
    if distance >= max {
        return 0.0;
    }
    let inverse = min / distance;
    let floor = min / max;
    (inverse - floor) / (1.0 - floor)
}

/// Equal-power gains for a source at `source`, heard from `listener`. With no
/// listener the source plays centred at full `volume`.
pub fn positional_gain(
    listener: Option<&ViewPose>,
    source: [f64; 3],
    volume: f32,
    min_distance: f32,
    max_distance: f32,
) -> StereoGain {
    let Some(listener) = listener else {
        return StereoGain::centred(volume);
    };
    let to: [f32; 3] = std::array::from_fn(|i| (source[i] - listener.position[i]) as f32);
    let distance = (to[0] * to[0] + to[1] * to[1] + to[2] * to[2]).sqrt();
    let level = volume * attenuation(distance, min_distance, max_distance);
    let right = normalized(cross(listener.forward, listener.up));
    let sideways = if distance > 1e-4 {
        ((to[0] * right[0] + to[1] * right[1] + to[2] * right[2]) / distance).clamp(-1.0, 1.0)
    } else {
        0.0
    };
    // Inside the minimum distance the source surrounds the listener, so the
    // pan eases in instead of jumping sides as it passes through the head.
    let pan = sideways * (distance / min_distance.max(0.01)).min(1.0);
    let angle = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
    // Scaled so a centred source has gain 1 in both ears, as an unpanned one.
    let scale = std::f32::consts::SQRT_2;
    StereoGain {
        left: level * angle.cos() * scale,
        right: level * angle.sin() * scale,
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

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalized(v: [f32; 3]) -> [f32; 3] {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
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
        assert_eq!(attenuation(0.5, 1.0, 20.0), 1.0);
        assert_eq!(attenuation(20.0, 1.0, 20.0), 0.0);
        assert_eq!(attenuation(200.0, 1.0, 20.0), 0.0);
        let near = attenuation(2.0, 1.0, 20.0);
        let far = attenuation(10.0, 1.0, 20.0);
        assert!(near > far && far > 0.0, "{near} {far}");
    }

    #[test]
    fn a_source_to_the_right_is_louder_on_the_right() {
        let gain = positional_gain(Some(&listener()), [5.0, 0.0, 0.0], 1.0, 1.0, 50.0);
        assert!(gain.right > gain.left * 10.0, "{gain:?}");
        let mirrored = positional_gain(Some(&listener()), [-5.0, 0.0, 0.0], 1.0, 1.0, 50.0);
        assert!((mirrored.left - gain.right).abs() < 1e-5);
    }

    #[test]
    fn straight_ahead_is_centred_at_the_falloff_level() {
        let gain = positional_gain(Some(&listener()), [0.0, 0.0, -4.0], 0.8, 1.0, 50.0);
        assert!((gain.left - gain.right).abs() < 1e-5);
        assert!((gain.left - 0.8 * attenuation(4.0, 1.0, 50.0)).abs() < 1e-5);
    }

    #[test]
    fn without_a_listener_a_source_is_centred() {
        assert_eq!(
            positional_gain(None, [100.0, 0.0, 0.0], 0.5, 1.0, 2.0),
            StereoGain::centred(0.5)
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
