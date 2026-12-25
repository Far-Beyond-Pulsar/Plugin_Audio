//! What players say to each other in a multiplayer game.
//!
//! A [`VoiceChatComponent`] on a player's character says who may hear them:
//! its lifecycle puts that on the character ([`Speaker`]), where the server
//! reads it, a dedicated one too. On the machine of a player, their
//! microphone is open while they have such a character and are connected
//! (`crate::microphone`); what the others say is played at their characters
//! ([`played`]).

use pulsar_component_lifecycle::{ActorCx, WorldActor};
use pulsar_scene_model::attachments;
use pulsar_scene_model::talk::Speaker;
use pulsar_scenedb::{Entity, World};

use crate::component::VoiceChatComponent;

/// Say on its character who may hear the player of `instance`.
fn tell(world: &mut World, instance: Entity) {
    let Some(voice) = world.get::<VoiceChatComponent>(instance) else {
        return;
    };
    let speaker = Speaker {
        reach: voice.max_distance,
        channel: voice.channel.trim().to_owned(),
    };
    let character = attachments::object_of(world, instance);
    if world.get::<Speaker>(character) != Some(&speaker) {
        world.insert(character, speaker);
    }
}

impl WorldActor for VoiceChatComponent {
    fn enabled(&self) -> bool {
        self.enabled
    }

    fn construct(world: &mut World, cx: &mut ActorCx<'_>, instance: Entity) {
        if cx.kind().is_playing() {
            tell(world, instance);
        }
    }

    fn begin_play(world: &mut World, cx: &mut ActorCx<'_>, instance: Entity) {
        tell(world, instance);
        // The first word is heard at once.
        #[cfg(feature = "playback")]
        crate::system::opened(cx);
        #[cfg(not(feature = "playback"))]
        let _ = cx;
    }

    fn end_play(world: &mut World, cx: &mut ActorCx<'_>) {
        if world.is_alive(cx.entity) {
            world.remove::<Speaker>(cx.entity);
        }
    }
}

/// How the others are heard.
#[cfg(feature = "playback")]
pub mod played {
    use std::collections::{BTreeMap, BTreeSet};

    use pulsar_class::replication::{self, PlayerId};
    use pulsar_scene_model::talk::Heard;
    use pulsar_world_registry::ViewPose;
    use quasar_voice::{Hearing, Incoming};

    use super::*;
    use crate::asset::Asset;
    use crate::component::{Place, Sound, position_of};
    use crate::graph::Parameters;
    use crate::music::Time;
    use crate::spatial::distance;

    /// Seconds after somebody's last word that they are forgotten. What is
    /// known of how evenly their packets come is worth keeping for the next.
    const FORGOTTEN: f32 = 20.0;
    /// Somebody on the player's channel is heard from where they are within
    /// this share of their reach, and over the channel from the other on. In
    /// between nothing changes.
    const FROM_THERE: f32 = 0.4;
    const OVER_CHANNEL: f32 = 0.5;

    /// The voice chat component of `character`, if it has one that is enabled.
    pub fn voice_of(world: &World, character: Entity) -> Option<&VoiceChatComponent> {
        let voices = attachments::enabled_components_of::<VoiceChatComponent>(world, character);
        let mut voices = voices.into_iter().map(|(_, voice)| voice);
        voices.find(|voice| voice.enabled)
    }

    /// That of the player at this machine, while they have a character.
    pub fn own_voice(world: &World) -> Option<&VoiceChatComponent> {
        let me = replication::local_player(world);
        let mut voices = attachments::enabled_components::<VoiceChatComponent>(world);
        voices.find_map(|(_, character, voice)| {
            let is_mine = replication::owner_of(world, character) == Some(me);
            (voice.enabled && is_mine).then_some(voice)
        })
    }

    /// Another player who talked lately.
    struct Talker {
        incoming: Incoming,
        character: Option<Entity>,
        by_channel: bool,
        /// Heard over the channel, and not from where they are.
        is_flat: bool,
        /// Seconds since they last spoke.
        quiet: f32,
    }

    /// The other players who talk.
    #[derive(Default)]
    pub struct Talkers(BTreeMap<PlayerId, Talker>);

    impl Talkers {
        /// Take what was `heard`, but for the `silenced`. Who is new is
        /// returned, with what the mixer is to play.
        pub fn take(
            &mut self,
            heard: impl IntoIterator<Item = Heard>,
            silenced: &BTreeSet<PlayerId>,
        ) -> Vec<(PlayerId, Hearing)> {
            let mut new = Vec::new();
            for heard in heard {
                if silenced.contains(&heard.player) {
                    continue;
                }
                let talker = self.0.entry(heard.player).or_insert_with(|| {
                    let (incoming, hearing) = quasar_voice::hearing();
                    new.push((heard.player, hearing));
                    Talker {
                        incoming,
                        character: None,
                        by_channel: false,
                        is_flat: true,
                        quiet: 0.0,
                    }
                });
                talker.character = heard.character;
                talker.by_channel = heard.by_channel;
                talker.incoming.push(&heard.packet);
            }
            new
        }

        /// Go on for `seconds`. Whether `player` is still to be heard.
        pub fn go_on(
            &mut self,
            player: PlayerId,
            seconds: f32,
            silenced: &BTreeSet<PlayerId>,
        ) -> bool {
            let Some(talker) = self.0.get_mut(&player) else {
                return false;
            };
            talker.quiet = if talker.incoming.is_talking() {
                0.0
            } else {
                talker.quiet + seconds
            };
            let stays = talker.quiet < FORGOTTEN && !silenced.contains(&player);
            if !stays {
                self.0.remove(&player);
            }
            stays
        }

        /// Nobody is known any more.
        pub fn forget(&mut self) {
            self.0.clear();
        }

        /// How `player` is heard now.
        pub fn sound(
            &mut self,
            world: &World,
            player: PlayerId,
            listener: Option<&ViewPose>,
        ) -> Sound {
            let usual = VoiceChatComponent::default();
            let talker = self.0.get_mut(&player);
            let character = talker.as_ref().and_then(|talker| talker.character);
            let character = character.filter(|character| world.is_alive(*character));
            let voice = character.and_then(|character| voice_of(world, character));
            let voice = voice.unwrap_or(&usual);
            let position = character.map(|character| position_of(world, character));
            if let Some(talker) = talker {
                let far = position.zip(listener).map(|(at, ear)| distance(ear, at));
                talker.is_flat = talker.by_channel
                    && far.is_none_or(|far| {
                        let share = if talker.is_flat {
                            FROM_THERE
                        } else {
                            OVER_CHANNEL
                        };
                        far > share * voice.max_distance
                    });
            }
            let is_flat = self.0.get(&player).is_some_and(|talker| talker.is_flat);
            let place = match position {
                Some(position) if !is_flat => Some(Place::Point {
                    position,
                    min_distance: voice.min_distance,
                    max_distance: voice.max_distance,
                    ignores_walls: voice.ignores_walls,
                }),
                _ => None,
            };
            // Somebody who is not there, and not on the channel, is not heard.
            let is_heard = place.is_some() || is_flat;
            Sound {
                asset: Asset::Voice(player),
                channel: 0,
                volume: if is_heard { voice.volume } else { 0.0 },
                pitch: 1.0,
                priority: voice.priority,
                looping: false,
                fade_in: 0.0,
                place: place.unwrap_or(Place::Screen),
                bus: voice.bus.0.clone(),
                parameters: Parameters::new(),
                on: Time::Now,
            }
        }

        /// Those who speak now, and how loud.
        pub fn talking(&self) -> impl Iterator<Item = (PlayerId, f32)> + '_ {
            let talkers = self.0.iter();
            let talking = talkers.filter(|(_, talker)| talker.incoming.is_talking());
            talking.map(|(player, talker)| (*player, talker.incoming.level()))
        }

        pub fn character(&self, player: PlayerId) -> Option<Entity> {
            self.0.get(&player)?.character
        }
    }
}
