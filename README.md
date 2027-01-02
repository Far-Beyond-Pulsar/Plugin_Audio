# Audio (`pulsar.audio`)

Put sound in your level: sounds that come from a place, ambient beds, sound effects, music that follows the game, impacts, footsteps and voice chat, mixed through your project's own buses.

## Getting started

1. Open your project in the Pulsar editor.
2. Select an object and use **Add Component** to add an `AudioSourceComponent`.
3. Choose a WAV, Ogg Vorbis, MP3 or FLAC file for it.
4. Play the level. The editor is silent until the level plays.

## What you need

- [Pulsar-Native](https://github.com/Far-Beyond-Pulsar/Pulsar-Native). The plugin comes with its source (`plugins/vendor/audio`), so there is nothing else to download. It is on by default. To turn it off for a project, add `"pulsar.audio" = false` under `[plugins]` in the project's `Pulsar.toml`.
- A sound output device to hear anything.
- Optional: the physics plugin for impact sounds and footsteps, and the viewport icons plugin for the speaker icons.

## Components

| Component | What | Editor icon |
|---|---|---|
| `AudioSourceComponent` | a sound at its object: distance falloff and stereo pan from the view | blue speaker |
| `AmbientSoundComponent` | a looping bed, everywhere or within a radius that fades out | green speaker in rings |
| `SoundEffectComponent` | a sound with no position, played by `play` | gold speaker with a spark |
| `MusicComponent` | music, the same in both ears: a piece that follows the game (`.music`), or a file that repeats | none |
| `ImpactSoundComponent` | what its object sounds like when it hits something | none |
| `FootstepComponent` | the steps of a character | none |
| `VoiceChatComponent` | what a player says to the others, at their character | none |

Each of the first four has `play` and `stop` Blueprint methods (the first also `set_source_channel`), a `priority` (default 1, music 20) and the `bus` of the mixer it plays into. A call queues a request in the world, which
the `pulsar.audio.update` system takes on the next tick, so a sound outlives an object destroyed by the same script.
An Audio Source or Ambient Sound that was stopped stays silent until it is played, also when the player comes back to it
in a level that streams, or loads the game.
The listener is the session's `ViewPose`. The editor's own, unplayed world is silent.

## Speakers in the world

An Audio Source picks three things: the file, the **Source Channel** of it (one, or all of them) and the **Bus** it
plays into, which is its output: the list is that of the project's mixer. So a file of eight channels plays from eight
speakers, or from any number of them, each into the bus its author gives it.

- Sources that start in the same tick with the same file, loop and pitch share one reading of it and stay in time to the
  sample: those that start with the game, and those a script plays one after the other. A channel can be changed while it
  plays, and fades to the next in 15 ms. A source that is given another pitch goes its own way from where it is.
- A file is loaded once, with all its channels, whatever plays it, once or in a loop. One longer than 10 s is read while
  it plays, once for all the sources that share the reading. Two that play it from different places read it twice.
- All the channels of a file with more than two are mixed as its layout asks (5.1, 7.1).
- A channel the file lacks is silent, and **Playing now** says so.

## Impacts and footsteps

Both are added to an object and need nothing else set. The **surface type** of the physics materials says which
recordings are played: 16 surfaces to walk on, and 9 kinds of thing that hit or are hit.

- **Impact Sound** needs a collider, and a body on one of the two things that meet. Each thing plays its own sound, and
  the ground is heard too, though it has no component. A sound is louder the faster the two meet and lower the larger
  the object is. `Surface` says what the object is made of when its physics material does not.
- **Footstep** goes on a character. A step is due each `Stride` it has walked, longer in a run, and when it lands.
  Steps are louder the faster it goes. One that is carried, by a lift or a train, or put elsewhere makes none.
- In snow, mud or sand, and on ice, that lies on the ground (`pulsar_treads::soft`), a step sounds of that, whatever is
  below it. In a puddle it sounds as on the dry ground: there is no recording of a splash.
- **Whose feet**: steps are heard where `pulsar_treads` is told that a foot came down. The character controller of the
  physics plugin tells of its feet, and an animation can do the same at the exact frame. A character of neither is
  followed here by its `Stride`, and told of to everyone else. The ground can be in any direction: planets work.
- No recording is played twice in a row by one character, and each time the pitch is a little different.
- `Sound Asset` on either plays a file of the game's instead, whatever the surface is, or a sound graph, which is told
  the surface.
- Of all that hits something in one tick, the 8 that are heard best are played: `Min Speed` and the distance decide
  first.

The recordings come with the plugin (`component/sounds`, 1 MB, public domain): `component/sounds/SOURCES.md` says where
each is from and how to replace one. What an object is made of comes from `physics_api`: the `Hit` event says how fast
two things met and their surfaces, `Physics::bulk` how large an object is, and a ray what a character stands on.

## Sound graphs

A `.sound` file (JSON, `component/src/graph.rs`) says which recordings a sound is made of, anew each time it is played.
It can be chosen wherever a sound file can: on every component above and in the play nodes. The file manager creates one,
and it opens in an editor of its own.

| Node | What it plays |
|---|---|
| Sound file | a file of the project, once or in a loop |
| Recording | one of the recordings that come with the engine, another take each time |
| Random | one of its branches by chance, each as often as it says, and not the same twice in a row. An empty branch is silence |
| Take turns | the next of its branches each time |
| Switch | the branch that a text names as it starts: a step by its surface |
| Layers | all its branches at once |
| In a row | one after the other, without a gap: each begins at the exact sample at which the one before it ends |
| Blend | all at once, each as loud as a number says at any time: an engine by its speed |
| Vary | its input a little quieter, higher or lower each time |
| Follow | its input, whose volume and pitch follow a number at any time |
| Delay, Repeat | its input later, or again and again with a pause between |

**Parameters** are the values of the game that a graph goes by, known by their names in any case. These the engine sets
by itself, and a graph only has to name them:

| Parameter | Of | What |
|---|---|---|
| `Distance` | every sound with a place | metres to the view |
| `Surface`, `Speed` | impacts, footsteps | what the thing or the ground is made of, as physics materials name it, and metres a second |
| `Other Surface`, `Size` | impacts | what it met, and how large it is in metres |

A game sets any other, or the same ones: `Set Parameter` and `Set Text Parameter` on a component, `Set Sound Parameter`
and `Set Sound Text Parameter` by the handle of a play node, `Set Audio Parameter` and `Set Audio Text Parameter` for
every graph. The nearest one wins: what the sound was told, then what all were told, then the graph's own value. One
that is told as the sound starts also holds for what it picks first.

- **The editor** (`editor/src/graph/`) plays a graph without a game (Space), as the game would: it is the same `Cue`. The
  parameters on the left are for trying out and are not saved. What is heard lights up. A double click plays one node
  alone. Recordings can be dropped on the canvas, and a wire that is let go over nothing offers what fits.
- **What is wrong** is marked on its node: nothing connected, no file chosen, a parameter that does not exist. Such a
  part is silent and the rest plays.
- **`component/src/cue.rs`** plays it: what starts next is chosen 0.25 s ahead and handed to Quasar to begin at an exact
  sample, so a slow frame is not heard in it. Several that start together do so in one block.
- **Packaging** takes the files a graph names with it.
- A graph plays recordings, not another graph. All of one sound comes from one place and into one bus.

## Music

A `.music` file (JSON, `component/src/music.rs`) is a piece that follows the game: sections such as calm, fight and
victory, the layers of each, and how it goes from one to another. The file manager creates one, and it opens in an
editor of its own. The `MusicComponent` plays it, and so does anything else that plays a sound.

- **Sections** have a tempo, beats in a bar and a length in bars, their own or the piece's. `when` says at which value of
  a parameter the game calls for one; a section without it is only led to. One plays until another is called for, or so
  many `times` and `then` what follows. `pickup` is what its recordings have before the first bar, `tail` how long they
  may ring on after the last.
- **Layers** all begin with their section and stay in step to the sample. One with a `when` is heard at those values
  only, and `beyond` lets it fade over a stretch of numbers around them. With several files one plays each time.
- **Changes** wait for the next beat, bar, so many of them, or the end of the section, with fades, a section that plays
  once in between, or on at the same bar. The first of the `rules` that fits says how, and the piece's own `change`
  where none does. Layers wait for theirs (`layers`).
- **Parameters** are those of [sound graphs](#sound-graphs), told in the same ways. The text parameter `Section` sends
  any piece to a section by its name; `go_to_section` of the component does that.

| Event of `MusicComponent` | When |
|---|---|
| `beat` (beat, bar) | each beat, both from 1 on |
| `bar` (bar, section) | the first beat of each bar |
| `section` (section) | another section begins |

`play_sound_in_time` starts a sound exactly on the next beat, bar or end of the section, and events are told on the first
tick after their beat: what is seen may be a frame late, what is heard is not.

- **`component/src/score.rs`** plays it. A silent voice of Quasar's is the clock. What comes next is planned a second
  ahead, for its sample on that clock, and planned anew when the game changes its mind before then. While the files of a
  section are still read, the one before goes on.
- **The editor** (`editor/src/music/`) plays a piece without a game (Space). The parameters on the left try out what the
  game would do, and the button on a section goes there. What is edited while it plays is heard at once. A recording
  that is dropped on a section is a new layer, on a layer another take of it, and beside them a new section.
- **What is wrong** is marked and said: no file, two sections with one name, a section or parameter that does not exist.
- Layers of up to 10 s are decoded whole, and longer ones stream from disk as other sounds do.

## Playing a sound without a component

| Node (`audio::`) | What |
|---|---|
| `play_sound` | a sound with no position; gives its handle |
| `play_sound_at` | a sound at a position, silent from `radius` on; gives its handle |
| `play_sound_in_time` | a sound with no position, on the next beat, bar or section end of the music; at once when none plays |
| `stop_sound` | stops it, fading out over `fade` seconds |
| `set_sound_volume`, `set_sound_pitch` | change it, also before it is first heard |
| `is_sound_playing` | whether it has yet to end |
| `set_sound_bus` | the bus it plays into; it fades out before it changes, so nothing clicks |
| `set_sound_parameter`, `set_sound_text_parameter` | tells its sound graph a value of the game |
| `set_parameter`, `set_text_parameter` | tells every sound graph a value of the game, until the game ends |

An input a Blueprint leaves empty is 0, so the play nodes take only what means something at 0.

## Sounds another plugin drives

A plugin whose sounds follow its own numbers, such as an engine that turns faster, tells them to the voices of
`audio_api` (`voices::is_answered`, then `voices::tell`), and only what changed: `Told::Loop` starts a loop or sets
how loud and how high it goes on, `Told::Stop` ends it and `Told::Once` plays a file once. A voice is a component
instance and a number for its part. It follows that object, on the bus and with the distances of the object's Audio
Source if it has one, whose volume and pitch multiply what is told. Without the audio plugin, and on a server that
plays nothing, nobody answers.

## The mixer

A `.mixer` file (JSON, `component/src/mixer.rs`) named by the project's `Mixer` audio setting. A project with none has
the default one: Master with Music, Effects, Ambience, Voice and Interface playing into it, speech that lowers music, and
the saved mix `Paused`. The **Audio Mixer** window makes the project's own from it, and edits it.

- **Buses** play into another, down to the first. Each has a fader (-80 to 12 dB), mute, a cut below and above, three
  bands of tone and a compressor. What is left at its default costs nothing.
- **Saved mixes** change buses while the game has them on: volume, cuts, or a pause. Any number can be on, and they add
  up. `Pause its sounds` holds a bus and what plays into it once the mix has faded in: a pause menu that stops the world
  and not its own music.
- **Ducking** lowers one bus while another is heard.

| Node (`audio::`) | What |
|---|---|
| `start_mix`, `stop_mix`, `is_mix_on` | saved mixes; they end with the level |
| `set_bus_volume`, `bus_volume` | a player's own volume for a bus, times its fader; it stays until the game ends |

A bus or mix is known by its name, in any case. A sound on a bus the mixer lacks is heard through the first, with one
warning.

In the editor, a change is heard in the running game as it is made, before it is saved. The window also shows each
bus's level, what ducking and compression take from it, the loudness of the whole game (ITU-R BS.1770 / EBU R 128:
platforms ask for about -24 LUFS on a television), and under **Playing now** every sound with why it is heard or not:
too far, muted, held by a mix, still loading, a channel its file lacks, or crowded out by louder ones. A game with Rust code of its own plays in a
library with its own copy of the plugin, so the window neither shows nor changes what it plays.

## Walls and places

A positional sound is heard as it would reach the view: straight, or around corners and through doorways, from the last
opening it comes by. Each corner makes it quieter and duller, and a little comes through the wall itself. The place the
view is in echoes: how large it is, and how much of it is wall, doorway or sky, says how loud and for how long, so a hall
rings and a field does not.

What gets through a wall depends on what it is made of and how thick it is, and what a room echoes on what its walls, floor
and ceiling are made of: the **surface type** of each collider's physics material (concrete, wood, glass, cloth and so on)
says it. So a curtain dulls a voice, a window takes most of it, and a tiled bathroom rings where a carpeted room does not.
A wall with no material is something between brick and a light partition.

What is solid comes from `pulsar_solids`: terrain, voxels and the colliders that stand still. Nothing is baked, so a wall
that is dug away or built is heard within a fraction of a second.

A door shuts its opening bit by bit as it swings or slides, and the sound goes by another one if that is near. Any thin
thing on a body that moves is a door: a gate, a shutter, a wall that slides away. One that is a collider with no body is
a wall that is built somewhere else each time, which is heard just as well and costs more. A door across a corridor needs no
frame around it: how much of the way from wall to wall it fills says how far it is shut. One that stands alone in a room
shuts nothing.

A portal (or anything else that registers a `pulsar_solids::Passage`) is a doorway to where it leads: what is seen through
it is heard from where it is seen, and what is around the corner from it comes from its edge. The view's own place echoes
only the part of the sound that comes in, and nothing breaks off as one walks through. Sounds come by the 6 closest
portals within 64 m, from up to 32 m behind each, through one portal and not through a second one after it.

- Project settings, page **Spatial**: `Walls Block Sound` and `Reverb` (0 is none, 1 is natural).
- `Ignores Walls` on an Audio Source: it is heard as if nothing were in between.
- **Playing now** says how much quieter the walls make each sound, and when nothing of one gets through.

Thin walls count however thin they are and wherever they stand: a pane, a plank fence, a curtain, or the walls of one mesh
with its doorways left open.

What a sound does not notice: posts, trunks and furniture up to 1.25 m wide, and thin things that lean more than 20
degrees. Voxels sound of what they are made of; a voxel world's own materials count as a wall with no material.

- Quasar's **`quasar-space`** is the method, with no engine and no thread. The open space is cut into boxes, joined at
  their openings, and one search goes out from the listener through every opening it sees and around every corner. What
  a sound's way is, is then read off. See its `lib.rs` for the published work it follows. `tests/ways.rs` compares it
  with the exact shortest ways through random rooms: of 1,945 sounds none is missed, and 95% come from within half a
  degree of where they should. `src/beyond.rs` searches on from where a portal leads, once while it stays where it is;
  `tests/portals.rs` compares it with a doorway in the same place. `src/shut.rs` compares what moves with the openings
  around it, so nothing is cut again for it.
- **`component/src/space.rs`** reads the level around the listener (64 m) and searches it on a thread of its own
  (`Pulsar-Audio-Space`), which rests three times as long as it works. The game takes the last answer and never waits.
- Quasar's **`quasar/src/room.rs`**: what makes a sound duller, and the one reverberation all sounds share.
- Quasar's **`quasar-space/src/stuff.rs`**: what each kind of wall lets through and takes, by the mass law and published
  tables.

In Quasar, `cargo run --release -p quasar-space --example cost` on that machine: 2 to 3 ms to cut a tile of 16 m, 6 ms
to join 100 of them, 13 ms for a search through 400 rooms, 0.02 to 0.07 ms for each sound, 0.5 ms for what the place
echoes, and 3 ms to compare 4,000 things that move with the openings. A portal adds 2 ms once, and 0.012 ms for each
sound.

### The walls next to one

The loudest sounds are also heard from the walls, the floor and the ceiling near them: each a few thousandths of a second
later, as dull as the wall is, and from its own side. That is how one hears that a wall is close, and where it is. The
rest of the echo is as loud as without them, all together.

- Project settings, page **Spatial**: `Sounds with Reflections`, 8 of them by default, up to 16, or none. Which ones they
  are goes by how loud they are and their priority. `Reverb` sets how loud the walls are too.
- Quasar's **`quasar-space/src/bounce.rs`** finds them: a flat wall is a mirror to sound, so what it throws back comes
  from the sound's image behind it. One bounce is kept of each wall, up to 7 for a sound, within 30 m of the view and 16
  m of a wall. A wall counts by how much of the piece of it that is needed is there, so walking past its end is not
  heard as a step. `tests/bounces.rs` compares it with the exact images in a room.
- Quasar's **`quasar/src/thrown.rs`** plays them, from what each of these sounds was in the last eighth of a second. As
  one walks, their ways get longer and shorter evenly; another wall fades in where one fades out.
- Not heard: what is thrown back twice before it arrives (the echo has it), leaning walls, closed doors, and the walls
  behind a portal.

Finding them takes 0.05 ms for a sound, and up to 0.15 ms between many thin walls, on the thread that searches the level.
Mixing the walls of 16 sounds is about 1% of a core.

## Thunder

The lightning of the simulated weather is heard, with nothing to place. The audio system asks `pulsar_air::lightning` for
the flashes within 22 km of the view and plays each when its sound arrives, 3 seconds later for each kilometre. It comes
from where the lightning is, through the walls of the house one is in, on the bus `Ambience`.

There is no recording. **`component/src/thunder.rs`** makes each one, on the loaders' threads, while the sound is on its
way: a crooked way through the air in pieces of 3 m, of which each sends out the same short shock, added up as they arrive
(Ribner and Roy, "Acoustics of thunder", 1982). It rolls for some seconds,
because its pieces are kilometres apart. A close bolt cracks before it does so, and a far one is lower, because the air
takes the treble. It is made for the place the view had when the lightning
was seen.

- Project settings, page **Spatial**: `Thunder` (0 is none, 1 is natural).
- Not heard: what hills throw back.
- A script that wants a sound of its own for a strike listens to the sky's `lightning_struck`.

## On headphones and on speakers around the room

Sounds with a place in the world are heard from all around on headphones: behind, above and below as well as from the
sides. Each ear gets a sound when it would reach it and as the head colours it on the way. The echo of a room comes from
all around too. Music and sounds with no place in the world are played as they were made.

- Project settings, page **Spatial**: `Listening On` is `Automatic`, `Speakers` or `Headphones`. Automatic goes by what
  the system says its output is. Windows, Android and iPhones say so for headsets and most headphones; elsewhere it means
  speakers.
- **Set Listening On** (`audio::set_listening_on`) is for the settings of a player and wins over the project's.
  **Listening On** says what is chosen. A change is heard at once, with a fade of two hundredths of a second.
- On two speakers sounds are placed between them. On 4, 5.1 or 7.1 speakers a sound comes from the ones next to where it
  is (the panner again), and from all of them when it is overhead. Music and sounds with no place stay on the front
  two, the echo of a room comes from all but the centre, and the bass speaker is left to the system.
- **Which channel is which.** Windows has one order. Linux (ALSA's channel map) and macOS (the preferred channel layout)
  are asked; one that does not say is taken to have its audio interface's usual order, and one whose answer does not
  fit plays on the front two. Project settings, page **Output**: `Speaker Layout` says how many speakers the output
  is opened with (`Automatic`, `Stereo`, `Four speakers`, `5.1`, `7.1`), and `Channel Order` names the speaker of
  each channel by hand (`FL FR RL RR FC LFE`) where the system is wrong. Linux opens stereo, so `Automatic` asks the
  device there which speakers it names; a sound card may name more than are plugged in, and a sound server none.
  **Speaker test** in the Audio Mixer, while the game runs, plays a tone on one speaker
  after another. None of this has been heard on real 5.1 or 7.1 speakers on Linux or macOS.
- The Audio Mixer also shows the **latency**: what is mixed ahead, and the device's own buffer where its stream says.
- **Home cinema.** When the player has turned on spatial sound in Windows (Dolby Atmos or DTS:X for a home cinema, a
  soundbar or a TV; Windows Sonic, Dolby Atmos or DTS for headphones), Windows places the sounds, by itself and within
  two seconds of the switch. Sounds overhead then come from the speakers overhead. Listening On `Headphones` does without
  it and uses this mixer's own. `Speaker Layout` and `Channel Order`
  do not apply to such an output, and the mixer's latency is then only what is mixed ahead.
- A headset with a surround mode of its own that Windows does not know of should have it off: sounds would be placed
  twice.

How it works:

- Quasar's **`quasar/src/head.rs`**: 26 speakers stand around the head, and a sound is added to the three closest to
  where it comes from (the panner), for each ear at its own time. One filter for each speaker and ear then makes two
  signals of them all, so the filters cost the same for one sound or for a thousand.
- Quasar's **`quasar/src/stage.rs`** is the one place that says what a direction becomes, on speakers or around the
  head, and what each channel of the device gets.
- **`component/src/cinema.rs`** hands the mix to Windows as sounds in places. Not each sound of the game: a home cinema
  takes twenty, and one that skips the buses has none of their filters and ducking. Instead the mix is played on the
  speakers of a 9.1.6 room, the most that home cinemas commonly have, and each speaker is one sound that stands still:
  twelve in the places every system has, and the two wides and the two overhead at the sides as sounds of their own.
  Whatever the room has, any number of sounds are placed in it, with everything the buses do. Headphones get four more
  below. When Windows says no, its channels are played on as before.
- Buses hold what the speakers play until the end of the mix, so a bus's filters, compressor and volume work the same.
- Quasar's **`quasar/head/`** is the head, a measured one: where it is from, its licence, and how close this comes to
  it.

In Quasar, `cargo run --release -p quasar-audio --example crowd 1000 256 0 0 0 1` measures it: 10% of one core for 256
sounds heard, against 3% to 4% on speakers. The filters are 0.5% of that whatever plays. A bus with every effect on
costs about 1%.

## Voice chat

A **Voice Chat** component on the class of a player's character lets the players of a multiplayer game talk to each
other. Nothing else needs to be set up: the microphone opens while the player has such a character in a session with
others, and only speech is sent.

- **From where they are.** Up to `Max Distance`, a voice is a sound at its character: walls dull it, corners and portals
  lead it, and the place echoes it.
- **Over a channel.** Players with the same `Channel` hear each other wherever they are, as over a radio: a team. Set it
  on the server, which decides who hears whom. Two on one channel who are near each other hear each other from where
  they are. A `Max Distance` of 0 leaves only the channel.
- **When.** `Talks` is `When Speaking`, or `Push To Talk`: while the game says so, between Start Talking and Stop Talking.
- A player hears at most eight others at once, the nearest, and those of the channel first.

| Node (`audio::`) | What |
|---|---|
| `start_talking`, `stop_talking` | the key of push to talk is pressed and let go |
| `set_microphone_on`, `is_microphone_on` | a player's own setting; off, the microphone is closed |
| `microphones`, `set_microphone`, `microphone` | the names of those there are, and the one the player chose; empty: the system's default |
| `open_microphone` | the name of the one that listens now |
| `try_microphone`, `microphone_level` | the player hears themself, for a settings screen with a bar that moves |
| `mute_player` | do not hear one player, by their number |
| `is_player_talking`, `player_voice_level` | for a sign over a head, and to move a mouth |

- Project settings, page **Voice Chat**: `Clean Up Voices` takes out noise and makes quiet microphones and loud ones the
  same loudness. The game's own sound, which a microphone hears from speakers, is always taken out, but not on headphones.
- The microphone is the system's default one, and the next one when that changes or is pulled out. A player can choose
  another by its name. While theirs is not plugged in the default one is used, and theirs again within 10 s of its
  return. With no microphone at all, the first one plugged in is used within 10 s too. The choice holds until the game
  ends: a game keeps the name with its other settings and gives it back at the start.
- **Trying it.** With `Try Microphone` on, the microphone is open without a Voice Chat component, other players or a
  held key. What it takes goes the whole way a voice goes, but back to the player and to nobody else, so they hear what
  others would. `Set Microphone On` off still wins.
- Quasar's **`quasar-voice`** does the work on the sound: cleaning, telling speech from noise, Opus at 24 kbit/s, and
  playing late, lost and doubled packets evenly. It knows neither device nor network.
- **`component/src/microphones.rs`** asks the system for the names, never on the game's thread: only the first who asks
  waits, up to 0.2 s, and later ones get what was known and have it asked again.
- **`component/src/microphone.rs`** opens the device on a thread of its own (`Pulsar-Audio-Microphone`) and cleans and
  packs on the device's. **`component/src/talk.rs`** plays the others. Both meet the network at
  `pulsar_scene_model::talk`: the game's session (`pulsar_game`, `net/voices.rs`) passes packets on and never opens one.
- A dedicated server opens no device and has none of this but the component, which tells it who may hear whom.
- **On phones and Macs** the player is asked for the microphone, the first time it would open. A packaged game says that
  it uses one when any of its classes, levels or code has a Voice Chat component (`src/microphone.rs`), and Apple's
  systems show the reason from the project settings (`Reason to Ask for the Microphone`). A player who refuses hears the
  others and is not heard; on Android they are heard as soon as they allow it in the system's settings.
  **`component/src/phone.rs`** does the asking.

Not built: a microphone in a browser.

## Characters hear as the player does

What an NPC hears comes the same ways: around corners, through doorways, doors and portals, and through walls by what
they are made of. A noise that carries 20 m is heard where it sounds as loud as it would 20 m away with nothing in
between: corners and walls that make it half as loud (10 dB) make it carry half as far. One that comes through a portal
is heard from the portal, so whoever goes to look goes there.

They hear the level by themselves, with nothing to call. **Noise Reach** says how many metres each thing carries, and 0
that nobody minds it:

| Component | Noise Reach | What is heard |
|---|---|---|
| Footstep | 12 | each step and landing: that far in a fast run, half as far in a walk, less for one who creeps |
| Impact Sound | 20 | each hit from `Min Speed` on: that far from 5 m/s, less for softer ones; the 32 loudest in a tick |
| Audio Source | 0 | as it starts, and each second while it loops: an alarm, a dropped radio |

An Audio Source with a Noise Reach stays in a level that streams, however far the players are: a guard may be near it.
Its whole object stays with it, so give a Noise Reach only to what NPCs should notice, and put the sound on an object of
its own if the rest is heavy.
Whose noises an NPC minds is up to the NPC plugin: those of its own team it does not.

- **`component/src/moves.rs`** follows all that for those who play it and for those who listen, on a dedicated server too.
  Steps that only characters may hear are followed for 256 of the walking at a time, in turns, and not at all in a level
  where nobody listens.
- **`api/` (`audio_api`)** is what a plugin with characters asks: it keeps a `Noises` in the world, asks there with a
  place and how far the noise carries, and gets its `Ways` some frames later, to read from any thread. Without the audio
  plugin nobody answers, and `Noises::is_answered` says so. `Noises::take_made` gives what the level's sounds made.
  Driven voices (`voices`) make no noise for those who listen yet.
- **`component/src/noises.rs`** answers, on a thread of its own (`Pulsar-Audio-Noises`) that the first noise starts. One
  search from the noise serves everyone, and a noise from where one just was needs none. A dedicated server has it too.
- A noise is followed around corners for up to 64 m of straight distance; further away it is heard by the straight line.

In Quasar, `cargo run --release -p quasar-space --example cost` through 400 rooms: a noise that carries 15 m takes 0.8
ms off the frame, and 0.02 ms for each who listens; one that carries 48 m 21 ms and 0.08 ms.

## For developers

Pulsar-Native vendors this repository as a git submodule at `plugins/vendor/audio`. It builds only inside a Pulsar-Native checkout.

### How it plays

The mixing and the ways of sound are [Quasar](https://github.com/Far-Beyond-Pulsar/Quasar)'s, the audio engine this
plugin is Pulsar's side of; its crates are under `crates/` there. What is the level's, the project's and the device's is
here.

- Quasar's **`quasar-audio`**: the sounds that play and what mixes them. It allocates, locks and waits for nothing while
  it mixes (`quasar/tests/realtime.rs`). Every sound keeps its place in time, however many there are (up to 4,096). Of
  them the loudest by volume and priority are heard, `Sounds Heard at Once` at most; the rest only advance, and come
  back where they would have been. A sound that is heard keeps its place until another is a quarter louder, so two alike
  do not take turns. The buses are a `Desk` (Quasar's `quasar/src/desk.rs`) that the game thread makes whole and hands
  over; levels and filters glide from the old one to the new. The sources that share a file hear a `Feed` (Quasar's
  `quasar/src/feed.rs`): it goes through the sound once a block, reading only the channels somebody hears, and the patch
  bay gives each its own.
- **`component/src/engine.rs`**: the output device (`Pulsar-Audio`), files up to 10 s decoded whole into a cache with a
  budget (`Pulsar-Audio-Load-n`), and longer ones a second or so ahead of what is heard (`Pulsar-Audio-Stream`), each a
  registered service. WAV, Ogg Vorbis, MP3 and FLAC, read through `virtual_fs`, so a packaged game streams from its pak.
- **The device**: when it fails, is unplugged, or the system's default changes, the sounds move to the new one. While
  there is none they go on in silence, and the first one plugged in is used within 10 s. A headless session opens no
  device.
- **A dedicated server** builds without the feature `playback`: the components and the `audio::` nodes are there, and
  what asks for a sound asks nobody. Characters there hear as they do everywhere.
- **Pause**: sounds are held as the game is paused, and half a second after its ticks stop for another reason.
- **`editor/` (`audio_editor`, feature `editor`)**: the tab a sound file opens in (its wave, loudness, play, seek,
  loop, volume), the sound graph and music editors (`editor/src/graph`, `editor/src/music`), and the mixer (`editor/src/mixer`): one panel, shown by
  the Audio Mixer window and by a `.mixer` file's tab. All who show one file share its document
  (`editor/src/document.rs`), which keeps what can be undone and what a shared session edits.
- **A sound file that is written** (imported again, or saved by another program) is read again when it is next played,
  in every engine (`engine::file_changed`). What plays goes on as it was, and an open sound tab draws the new wave.

In Quasar, `cargo run --release -p quasar-audio --example crowd` measures 1,000 sounds with 256 heard: 4% of one core of
a 2.3 GHz Xeon at their own pitch, 7.5% when each has another. A third argument adds buses with every effect on: 6 of
them cost about 1.5% more, 64 about 17%.

With `shared` 8 as a fifth argument (`0 0 8` after the counts) every 8 sounds are speakers of one file, which costs about
2.5% more for the 256 that are heard.

With `walls` as a fourth argument every sound is muffled and echoes: about 0.03% more for each, and 2.5% for the echo
itself.
