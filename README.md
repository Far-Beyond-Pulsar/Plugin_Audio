# Audio (`pulsar.audio`)

| Component | What | Editor icon |
|---|---|---|
| `AudioSourceComponent` | a sound at its object: distance falloff and stereo pan from the view | blue speaker |
| `AmbientSoundComponent` | a looping bed, everywhere or within a radius that fades out | green speaker in rings |
| `SoundEffectComponent` | a sound with no position, played by `play` | gold speaker with a spark |

Each has `play` and `stop` Blueprint methods and a `priority` (default 1). A call queues a request in the world, which
the `pulsar.audio.update` system takes on the next tick, so a sound outlives an object destroyed by the same script.
The listener is the session's `ViewPose`. The editor's own, unplayed world is silent.

## Playing a sound without a component

| Node (`audio::`) | What |
|---|---|
| `play_sound` | a sound with no position; gives its handle |
| `play_sound_at` | a sound at a position, silent from `radius` on; gives its handle |
| `stop_sound` | stops it, fading out over `fade` seconds |
| `set_sound_volume`, `set_sound_pitch` | change it, also before it is first heard |
| `is_sound_playing` | whether it has yet to end |

An input a Blueprint leaves empty is 0, so the play nodes take only what means something at 0.

## How it plays

- **`mixer/` (`audio_mixer`)**: the sounds that play and the thread that mixes them, on Quasar's processing. It allocates,
  locks and waits for nothing while it mixes (`mixer/tests/realtime.rs`). Every sound keeps its place in time, however
  many there are (up to 4,096). Of them the loudest by volume and priority are heard, `Sounds Heard at Once` at most;
  the rest only advance, and come back where they would have been. A sound that is heard keeps its place until another
  is a quarter louder, so two alike do not take turns.
- **`component/src/engine.rs`**: the output device (`Pulsar-Audio`), files up to 10 s decoded whole into a cache with a
  budget (`Pulsar-Audio-Load-n`), and longer ones a second or so ahead of what is heard (`Pulsar-Audio-Stream`), each a
  registered service. WAV, Ogg Vorbis, MP3 and FLAC, read through `virtual_fs`, so a packaged game streams from its pak.
- **The device**: when it fails, is unplugged, or the system's default changes, the sounds move to the new one. While
  there is none they go on in silence. A headless session opens no device.
- **A dedicated server** builds without the feature `playback`: the components and the `audio::` nodes are there, and
  what asks for a sound asks nobody.
- **Pause**: sounds are held as the game is paused, and half a second after its ticks stop for another reason.
- **`editor/` (`audio_editor`, feature `editor`)**: the tab a sound file opens in: its wave, play, seek, loop, volume.

`cargo run --release -p audio_mixer --example crowd` measures 1,000 sounds with 256 heard: 4% of one core of a 2.3 GHz
Xeon at their own pitch, 7.5% when each has another.

Not yet: buses and volume groups, reverb, occlusion, sound cues, loudness.
