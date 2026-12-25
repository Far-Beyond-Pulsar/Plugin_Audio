//! Which sound is played: a file, a recording of the engine's own, or what a
//! player says.

use std::fmt;

#[cfg(feature = "playback")]
use crate::recorded::Recording;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Asset {
    /// As it is authored: project-relative, or absolute.
    File(String),
    #[cfg(feature = "playback")]
    Own(Recording),
    /// Of the player with this number.
    #[cfg(feature = "playback")]
    Voice(i64),
}

impl Asset {
    /// It names nothing.
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::File(file) if file.trim().is_empty())
    }
}

impl From<&str> for Asset {
    fn from(file: &str) -> Self {
        Self::File(file.to_owned())
    }
}

impl From<String> for Asset {
    fn from(file: String) -> Self {
        Self::File(file)
    }
}

impl fmt::Display for Asset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(file) => file.fmt(f),
            #[cfg(feature = "playback")]
            Self::Own(recording) => recording.fmt(f),
            #[cfg(feature = "playback")]
            Self::Voice(player) => write!(f, "Voice of player {player}"),
        }
    }
}
