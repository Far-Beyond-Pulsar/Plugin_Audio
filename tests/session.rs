//! The plugin's classes in a running session: when a level's sounds start and
//! stop. Nobody listens (a headless session), so every sound takes its time
//! with no device.

use std::path::Path;
use std::time::{Duration, Instant};

use audio_component::component::{self, Player};
use audio_component::{AmbientSoundComponent, AudioRequest, AudioSourceComponent, system};
use audio_plugin as _;
use engine_backend::scene::{SceneWorldExt, SpawnObject};
use pulsar_events::EventHub;
use pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_scenedb::{Component, Entity, SharedChangeTracker, World};
use pulsar_world_registry::{ComponentPayload, ComponentRuntimeState, tick_live_components};

/// Seconds of silence as a 16-bit mono WAV file.
fn sound(dir: &Path, name: &str, seconds: f32) -> String {
    let bytes = (seconds * 48_000.0) as u32 * 2;
    let mut file = b"RIFF".to_vec();
    file.extend((36 + bytes).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16u32.to_le_bytes());
    file.extend([1, 0, 1, 0]);
    file.extend(48_000u32.to_le_bytes());
    file.extend(96_000u32.to_le_bytes());
    file.extend([2, 0, 16, 0]);
    file.extend(b"data");
    file.extend(bytes.to_le_bytes());
    file.resize(file.len() + bytes as usize, 0);
    let path = dir.join(name);
    engine_fs::virtual_fs::write_file(&path, &file).unwrap();
    path.to_string_lossy().into_owned()
}

struct Game {
    world: World,
    events: EventHub,
    state: ComponentRuntimeState,
}

impl Game {
    fn new() -> Self {
        let mut world = World::new();
        world.attach_change_tracker(SharedChangeTracker::new());
        Self {
            world,
            events: EventHub::new(),
            state: ComponentRuntimeState::default(),
        }
    }

    /// An object with a `T`, as `set` makes it.
    fn object<T: Component>(
        &mut self,
        id: &str,
        class: &str,
        set: impl FnOnce(&mut T),
    ) -> (Entity, Entity) {
        let owner = self
            .world
            .spawn_object(SpawnObject::new(id).with_id(id))
            .unwrap();
        let instance = pulsar_world_registry::place_component(
            &mut self.world,
            owner,
            NewInstance::new(class),
            ComponentPayload::Default,
        )
        .unwrap();
        set(&mut self.world.get_mut::<T>(instance).unwrap());
        (owner, instance)
    }

    fn source(
        &mut self,
        id: &str,
        set: impl FnOnce(&mut AudioSourceComponent),
    ) -> (Entity, Entity) {
        self.object(id, "AudioSourceComponent", set)
    }

    fn tick(&mut self) {
        tick_live_components(&mut self.world, &self.events, 0.016, 1, &mut self.state);
    }

    /// Tick until `playing` sounds play.
    fn until(&mut self, playing: usize) {
        self.until_it(&format!("{playing} play"), |game| game.playing() == playing);
    }

    fn until_it(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let give_up = Instant::now() + Duration::from_secs(20);
        loop {
            self.tick();
            if done(self) {
                return;
            }
            assert!(Instant::now() < give_up, "never: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn playing(&self) -> usize {
        system::stats(self.state.scope()).map_or(0, |stats| stats.playing)
    }

    /// Tick for a while: nothing starts or stops.
    fn stays(&mut self, playing: usize) {
        for _ in 0..20 {
            self.tick();
            std::thread::sleep(Duration::from_millis(5));
            assert_eq!(self.playing(), playing);
        }
    }
}

#[test]
fn a_loop_plays_from_its_beginning_to_its_end_in_the_world() {
    let dir = tempfile::tempdir().unwrap();
    let asset = sound(dir.path(), "hum.wav", 0.5);
    let mut game = Game::new();
    let (_, hum) = game.source("hum", |c| c.sound_asset = asset.as_str().into());
    game.object::<AmbientSoundComponent>("wind", "AmbientSoundComponent", |c| {
        c.sound_asset = asset.as_str().into();
    });
    let (quiet, quiet_sound) = game.source("quiet", |c| {
        c.sound_asset = asset.as_str().into();
        c.play_on_start = false;
    });
    game.until(2);
    game.stays(2);

    // Disabled and enabled again: it ends, and starts anew.
    attachments::set_enabled(&mut game.world, hum, false);
    game.until(1);
    attachments::set_enabled(&mut game.world, hum, true);
    game.until(2);

    // Told to start with the game while it runs, and then destroyed.
    game.world
        .get_mut::<AudioSourceComponent>(quiet_sound)
        .unwrap()
        .play_on_start = true;
    game.until(3);
    game.world.despawn_tree(quiet);
    game.until(2);
}

#[test]
fn what_was_stopped_is_silent_after_a_load_until_it_is_played() {
    let dir = tempfile::tempdir().unwrap();
    let asset = sound(dir.path(), "song.wav", 1.5);
    let mut game = Game::new();
    let (_, radio) = game.source("radio", |c| c.sound_asset = asset.as_str().into());
    let saved = |game: &Game| {
        let radio = game.world.get::<AudioSourceComponent>(radio);
        radio.unwrap().clone()
    };
    let load = |saved: AudioSourceComponent| {
        let mut game = Game::new();
        let (_, radio) = game.source("radio", |c| *c = saved);
        (game, radio)
    };
    game.until(1);
    AudioSourceComponent::stop(&mut game.world, radio).unwrap();
    game.until(0);
    let stopped = saved(&game);
    AudioSourceComponent::play(&mut game.world, radio).unwrap();
    game.until(1);
    let played = saved(&game);

    let (mut game, _) = load(played);
    game.until(1);
    // One that plays once would be heard twice if both the change and the
    // request started it.
    for looping in [true, false] {
        let saved = AudioSourceComponent {
            looping,
            ..stopped.clone()
        };
        let (mut game, radio) = load(saved);
        game.stays(0);
        AudioSourceComponent::play(&mut game.world, radio).unwrap();
        game.until(1);
        game.stays(1);
    }
}

#[test]
fn a_one_shot_plays_out_after_its_object_is_gone_but_not_after_its_level() {
    let dir = tempfile::tempdir().unwrap();
    let asset = sound(dir.path(), "boom.wav", 1.5);
    let mut game = Game::new();
    let boom = |game: &mut Game| {
        let (bomb, _) = game.source("bomb", |c| {
            c.sound_asset = asset.as_str().into();
            c.looping = false;
        });
        bomb
    };
    let bomb = boom(&mut game);
    game.until(1);
    game.world.despawn_tree(bomb);
    game.stays(1);
    game.until(0);

    let bomb = boom(&mut game);
    game.until(1);
    game.world.despawn_tree(bomb);
    system::level_ended(&mut game.world, game.state.scope_mut());
    let began = Instant::now();
    game.until(0);
    assert!(began.elapsed() < Duration::from_millis(1000));
}

#[test]
fn a_level_end_drops_what_scripts_play_and_ask_for() {
    let dir = tempfile::tempdir().unwrap();
    let asset = sound(dir.path(), "song.wav", 0.5);
    let mut game = Game::new();
    let (_, instance) = game.source("radio", |c| {
        c.sound_asset = asset.as_str().into();
        c.play_on_start = false;
    });
    let song = |game: &Game| {
        let radio = game.world.get::<AudioSourceComponent>(instance).unwrap();
        radio.sound(&game.world, instance)
    };
    let asked = song(&game);
    let first = component::play(&mut game.world, asked.clone());
    game.until(1);
    let second = component::play(&mut game.world, asked.clone());
    // The radio stays (as an object of the game instance would).
    let player = Player::Component(instance);
    component::request(
        &mut game.world,
        AudioRequest::Play {
            player,
            sound: asked,
        },
    );
    system::level_ended(&mut game.world, game.state.scope_mut());
    game.until_it("the first song ends", |game| {
        !component::is_playing(&game.world, first)
    });
    assert!(!component::is_playing(&game.world, second));
    game.stays(1);
}

#[test]
fn the_editors_own_world_makes_no_sound() {
    let mut game = Game::new();
    game.state
        .set_kind(pulsar_world_registry::SessionKind::Editor);
    game.source("hum", |c| c.sound_asset = "hum.wav".into());
    game.tick();
    assert!(system::stats(game.state.scope()).is_none());
}
