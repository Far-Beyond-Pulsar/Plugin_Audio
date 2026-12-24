//! Audio (`pulsar.audio`): the component crate of the plugin that owns sound.
//!
//! - The components ([`component`]): a positional source, an ambient bed or
//!   zone, and a placeless sound effect, with their `play` and `stop`.
//! - Sounds with no component ([`natives`]): the `audio::` functions of
//!   scripts and Blueprints.
//! - The system ([`system`]): once a tick, what to start and how loud each
//!   sound is from the view.
//! - The engine ([`engine`]): the output device, loading and streaming.
//! - The project's mixer ([`mixer`]): its buses, saved mixes and ducking, a
//!   file. What a running session makes of it is `mixing`'s.
//! - What plays and why it is not heard ([`live`]), for the editor.
//! - The project's audio settings ([`settings`]).
//! - The editor's speaker icons ([`icons`]), one image per kind of source.
//! - The hearing model ([`spatial`]), and what walls and the place around
//!   the listener do to a sound (`space`, found by the `audio_space` crate).
//! - How noises spread, for characters that listen ([`noises`]). A server
//!   that plays nothing has it too.
//!
//! Playback itself is the `audio_mixer` crate's. The plugin's root crate
//! (`audio_plugin`) submits the classes, the functions and the system.

pub mod component;
#[cfg(feature = "playback")]
pub mod engine;
mod ground;
#[cfg(feature = "gpu")]
pub mod icons;
#[cfg(feature = "playback")]
pub mod live;
pub mod mixer;
#[cfg(feature = "playback")]
mod mixing;
pub mod natives;
pub mod noises;
pub mod settings;
#[cfg(feature = "playback")]
mod space;
#[cfg(feature = "playback")]
pub mod spatial;
#[cfg(feature = "playback")]
pub mod system;
#[cfg(feature = "playback")]
mod worn;

pub use component::*;
