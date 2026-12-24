//! The playback core of audio (`pulsar.audio`): what turns sound files and
//! the game's wishes into samples. It knows no engine type, opens no device
//! and starts no thread: its owner gives it all three.
//!
//! - [`decode`]: sound files, read whole ([`Clip`]) or piece by piece
//!   ([`SoundReader`]), always at the mixer's own rate ([`RATE`]).
//! - [`stream`]: a long sound's pieces on their way from the thread that
//!   decodes them to the mixer.
//! - [`reel`]: going through a sound at the speed it is played.
//! - [`voice`]: one playing sound, and the handle ([`VoiceControl`]) the game
//!   changes it through.
//! - [`feed`]: one reading of a sound for several voices, each with a channel
//!   of it.
//! - [`desk`]: the buses voices play into, saved mixes and ducking.
//! - [`loudness`]: how loud it sounds, by the broadcast standard.
//! - [`stage`]: where a sound with a direction goes, on speakers and on
//!   headphones.
//! - [`head`]: the measured head that headphones are heard through.
//! - [`mixer`]: every voice, heard or not, into what the listener hears.
//! - [`room`]: what is between a sound and the listener, and the room both
//!   are in.
//! - [`thrown`]: what the walls next to them throw back of the sounds that
//!   matter most.
//! - [`output`]: that signal at the device's rate, channels and buffer size.
//!
//! Sound processing itself is Quasar's.

pub mod clip;
pub mod decode;
pub mod desk;
pub mod feed;
pub mod head;
pub mod loudness;
pub mod mixer;
pub mod output;
pub mod reel;
pub mod room;
pub mod stage;
pub mod stream;
pub mod thrown;
pub mod voice;
mod wave;

pub use clip::Clip;
pub use decode::{Overview, SoundInfo, SoundReader};
pub use desk::{Bus, BusControl, Change, Compressor, Desk, Duck, Mix, MixControl, Range, Tone};
pub use feed::Feed;
pub use loudness::{Loudness, Reading};
pub use mixer::{Mixer, MixerHandle, MixerStats};
pub use output::Output;
pub use quasar_core::spsc::SpscConsumer;
pub use reel::Sound;
pub use room::Air;
pub use stage::{Placed, Stage, Surround};
pub use stream::{StreamFeeder, StreamStep, stream};
pub use thrown::{LATEST, MOST_THROWN, MOST_WITH_WALLS, Thrown};
pub use voice::{Start, Voice, VoiceControl};

/// The rate everything is mixed at, in frames per second. Files are brought
/// to it when they are decoded and the device's rate is served from it, so a
/// change of device leaves decoded sounds and playing voices as they are.
pub const RATE: u32 = 48_000;

/// Frames mixed at a time: 5.3 ms.
pub const BLOCK: usize = 256;
