//! Audio (`pulsar.audio`) in the editor: a sound file opens in a tab that
//! shows its wave and plays it ([`panel`]), a sound graph in one that edits it
//! ([`graph`]), music in one that does so by its sections ([`music`]), and a
//! mixer in one that mixes ([`mixer`]). The properties offer the channels of a
//! source's file (`channel`). An assistant reads and writes the three files that
//! are edited here by what [`formats`] says of them. It registers nothing itself: the plugin's root crate does.

rust_i18n::i18n!("locales", fallback = "en");

mod channel;
mod column;
mod cook;
mod document;
mod fields;
mod form;
mod format;
pub mod graph;
pub mod mixer;
pub mod music;
pub mod panel;
mod parameters;
mod preview;
mod provider;
mod tab;

pub use format::formats;
pub use provider::{PROVIDER, SoundProvider};
