//! Audio (`pulsar.audio`): the component crate of the plugin that owns sound.
//!
//! - The components ([`component`]): a positional source, an ambient bed or
//!   zone, and a placeless sound effect, with their `play` and `stop`.
//! - The system ([`system`]): once a tick, what to start and how loud each
//!   voice is from the view.
//! - The audio thread ([`engine`]): the output device, loading and decoding.
//! - The project's audio settings ([`settings`]).
//! - The editor's speaker icons ([`icons`]), one image per kind of source.
//! - The mixer's voice ([`voice`]) and the hearing model ([`spatial`]).
//!
//! The plugin's root crate (`audio_plugin`) submits the classes and the
//! system.

pub mod component;
#[cfg(feature = "playback")]
pub mod engine;
#[cfg(feature = "gpu")]
pub mod icons;
pub mod settings;
#[cfg(feature = "playback")]
pub mod spatial;
#[cfg(feature = "playback")]
pub mod system;
#[cfg(feature = "playback")]
pub mod voice;

pub use component::*;
