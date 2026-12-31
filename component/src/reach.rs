//! How far a sound matters around its object, in metres: a level that streams
//! takes the object out of the world where nobody hears it.
//!
//! Only what loops from the start leaves. A sound that plays once would play
//! again on each return, and one that a script starts would lose its place. A
//! noise stays: whoever listens for it may be far from every player.

use std::any::Any;

use crate::component::{AmbientSoundComponent, AudioSourceComponent};

/// As far as the players hear it. `None` for one that characters notice.
pub fn of_source(source: &dyn Any) -> Option<f32> {
    let source = source.downcast_ref::<AudioSourceComponent>()?;
    let returns = source.looping && source.play_on_start && source.noise_reach <= 0.0;
    returns.then_some(source.max_distance)
}

/// To where the zone has faded out. One without a radius is everywhere.
pub fn of_zone(zone: &dyn Any) -> Option<f32> {
    let zone = zone.downcast_ref::<AmbientSoundComponent>()?;
    (zone.play_on_start && zone.radius > 0.0).then_some(zone.radius + zone.zone_fade)
}

/// A sound that something else makes is heard as far as that says.
pub fn nothing(_: &dyn Any) -> Option<f32> {
    Some(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_loops_from_the_start_has_a_reach() {
        let hum = AudioSourceComponent {
            looping: true,
            play_on_start: true,
            max_distance: 60.0,
            noise_reach: 0.0,
            ..AudioSourceComponent::default()
        };
        assert_eq!(of_source(&hum), Some(60.0));
        let noticed = AudioSourceComponent {
            noise_reach: 30.0,
            ..hum.clone()
        };
        assert_eq!(of_source(&noticed), None, "a guard may be near it");
        let once = AudioSourceComponent {
            looping: false,
            ..hum.clone()
        };
        let started = AudioSourceComponent {
            play_on_start: false,
            ..hum
        };
        assert_eq!((of_source(&once), of_source(&started)), (None, None));
    }

    #[test]
    fn a_zone_reaches_to_the_end_of_its_fade() {
        let zone = |radius, play_on_start| AmbientSoundComponent {
            radius,
            play_on_start,
            zone_fade: 8.0,
            ..AmbientSoundComponent::default()
        };
        assert_eq!(of_zone(&zone(100.0, true)), Some(108.0));
        assert_eq!(of_zone(&zone(0.0, true)), None, "it is everywhere");
        assert_eq!(of_zone(&zone(100.0, false)), None);
    }
}
