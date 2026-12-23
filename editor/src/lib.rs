//! Audio (`pulsar.audio`) in the editor: a sound file opens in a tab that
//! shows its wave and plays it ([`panel`]). It registers nothing itself: the
//! plugin's root crate does.

rust_i18n::i18n!("locales", fallback = "en");

pub mod panel;
mod provider;

pub use provider::{PROVIDER, SoundProvider};
