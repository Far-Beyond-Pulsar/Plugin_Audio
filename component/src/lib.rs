//! Audio (`pulsar.audio`): the component crate of the plugin that owns sound.
//!
//! - The components ([`component`]): a positional source, an ambient bed or
//!   zone, and a placeless sound effect, with their `play` and `stop`; what an
//!   object sounds like when it hits something, and a character's steps.
//! - What players say to each other ([`talk`]), the microphone of the one
//!   here (`microphone`), and which there are (`microphones`).
//! - Sounds with no component ([`natives`]): the `audio::` functions of
//!   scripts and Blueprints.
//! - The system ([`system`]): once a tick, what to start and how loud each
//!   sound is from the view.
//! - Impacts and footsteps (`strikes`, `steps`): which are heard, and the
//!   engine's own recordings of them (`recorded`), by what things are of
//!   ([`surface`]).
//! - What characters hear of all that ([`moves`]). A server that plays nothing
//!   has it too.
//! - Sound graphs ([`graph`]): files that say which recordings make up a
//!   sound, and how one plays ([`cue`]).
//! - Music ([`music`]): files that say how a piece follows the game, and how
//!   one plays, on its beat ([`score`]).
//! - The engine ([`engine`]): the output device, loading and streaming, and
//!   which speaker each of its channels is (`channel_map`).
//! - The project's mixer ([`mixer`]): its buses, saved mixes and ducking, a
//!   file. What a running session makes of it is `mixing`'s.
//! - What plays and why it is not heard ([`live`]), for the editor.
//! - The project's audio settings ([`settings`]).
//! - The clips on a sequence's audio tracks (`timeline`).
//! - The sound of a rendered movie ([`capture`]).
//! - The editor's speaker icons ([`icons`]), one image per kind of source.
//! - The hearing model ([`spatial`]), and what walls and the place around
//!   the listener do to a sound (`space`, found by the `quasar_space` crate).
//! - The thunder of the weather's lightning (`thunder`).
//! - How noises spread, for characters that listen ([`noises`]). A server
//!   that plays nothing has it too.
//!
//! Playback itself is Quasar's. The plugin's root crate
//! (`audio_plugin`) submits the classes, the functions and the system.

pub mod asset;
#[cfg(feature = "playback")]
pub mod capture;
#[cfg(feature = "playback")]
mod channel_map;
#[cfg(all(feature = "playback", windows))]
mod cinema;
pub mod component;
#[cfg(feature = "playback")]
pub mod cue;
#[cfg(feature = "playback")]
pub mod engine;
pub mod graph;
mod ground;
#[cfg(feature = "gpu")]
pub mod icons;
#[cfg(feature = "playback")]
pub mod live;
#[cfg(feature = "playback")]
pub mod microphone;
#[cfg(feature = "playback")]
mod microphones;
pub mod mixer;
#[cfg(feature = "playback")]
mod mixing;
pub mod moves;
pub mod music;
pub mod natives;
pub mod noises;
#[cfg(feature = "playback")]
mod pace;
#[cfg(all(feature = "playback", any(target_os = "android", target_os = "ios")))]
mod phone;
pub mod reach;
#[cfg(feature = "playback")]
pub mod recorded;
#[cfg(feature = "playback")]
pub mod score;
pub mod settings;
#[cfg(feature = "playback")]
mod space;
#[cfg(feature = "playback")]
pub mod spatial;
mod steps;
mod strikes;
pub mod surface;
#[cfg(feature = "playback")]
pub mod system;
pub mod talk;
#[cfg(feature = "playback")]
mod thunder;
#[cfg(feature = "playback")]
pub mod timeline;
#[cfg(feature = "playback")]
mod worn;

pub use component::*;
