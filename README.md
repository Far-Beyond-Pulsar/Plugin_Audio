# Audio (`pulsar.audio`)

| Component | What | Editor icon |
|---|---|---|
| `AudioSourceComponent` | a sound at its object: distance falloff and stereo pan from the view | blue speaker |
| `AmbientSoundComponent` | a looping bed, everywhere or within a radius that fades out | green speaker in rings |
| `SoundEffectComponent` | a sound with no position, played by `play` | gold speaker with a spark |

Each has `play` and `stop` Blueprint methods. A call queues a request in the world, which the `pulsar.audio.update`
system takes on the next tick, so a sound outlives an object destroyed by the same script. A registered service thread
(`Pulsar-Audio`) owns the output device and decodes WAV, Ogg Vorbis, MP3 and FLAC; the mixer pulls lock-free voices
(at most 64). Voices hold while the game does not tick. The listener is the session's `ViewPose`. The editor's own,
unplayed world is silent. A headless session opens no device.

Not yet: streaming of long files, buses and volume settings, editor preview, a free "play sound" node, occlusion.
