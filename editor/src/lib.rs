//! Audio (`pulsar.audio`) in the editor: a sound file opens in a tab that
//! shows its wave and plays it ([`panel`]), and a mixer in one that mixes
//! ([`mixer`]). The properties offer the channels of a source's file
//! (`channel`). It registers nothing itself: the plugin's root crate does.

rust_i18n::i18n!("locales", fallback = "en");

mod channel;
pub mod mixer;
pub mod panel;
mod provider;

pub use provider::{PROVIDER, SoundProvider};
