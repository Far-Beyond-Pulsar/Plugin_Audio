//! Sound runs at the game's time: slow motion is heard slow and low. Voice
//! chat does not, since people talk in real time.

use pulsar_scenedb::World;
use quasar_audio::voice::PITCH;

/// Steps of the factor, so a ramp does not change the pitch every tick: voices
/// that share a reading of a file start again when it does.
const STEPS: f32 = 64.0;

/// The factor the game's time runs at in `world`.
pub(crate) fn time_scale(world: &World) -> f32 {
    pulsar_scene_model::presentation::get(world).map_or(1.0, |p| p.time_scale())
}

/// What a sound's pitch is multiplied by at time factor `scale`.
pub(crate) fn pitch_of(scale: f32) -> f32 {
    ((scale * STEPS).round() / STEPS).clamp(*PITCH.start(), *PITCH.end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pitch_follows_time_within_what_a_voice_can_do() {
        assert_eq!(pitch_of(1.0), 1.0);
        assert_eq!(pitch_of(0.5), 0.5);
        assert_eq!(pitch_of(0.0001), *PITCH.start());
        assert_eq!(pitch_of(100.0), *PITCH.end());
        assert_eq!(pitch_of(0.501), pitch_of(0.5));
    }
}
