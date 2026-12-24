//! Plays a sound file on the system's output, and says each second what the
//! mixer does: for a look at a real device, or at one that is unplugged or
//! switched while it plays.
//!
//! `cargo run -p audio_component --example play -- <file> [volume] [seconds]`,
//! built and run with the implementation libraries as `just test-crate` does.

use std::sync::Arc;
use std::time::Duration;

use audio_component::engine::{AudioEngine, Listening, PlayCommand};
use quasar_audio::{Placed, Start, VoiceControl};

fn main() {
    tracing_subscriber::fmt().init();
    let mut args = std::env::args().skip(1);
    let Some(asset) = args.next() else {
        println!("play <file> [volume] [seconds]");
        return;
    };
    let mut number = |or: f32| args.next().and_then(|arg| arg.parse().ok()).unwrap_or(or);
    let (volume, seconds) = (number(1.0), number(10.0));

    let engine = AudioEngine::start(Listening::Device);
    let control = VoiceControl::new(Placed::centred(volume), 1.0, 1.0);
    engine.play(PlayCommand {
        asset: std::path::absolute(&asset)
            .map_or(asset, |path| path.to_string_lossy().into_owned())
            .into(),
        control: Arc::clone(&control),
        start: Start::default(),
        after: None,
    });
    for _ in 0..seconds as u32 {
        if control.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
        let stats = engine.stats();
        println!(
            "{:.2} s played, loudest sample {:.5}, mixing takes {:.2}% of the time",
            control.seconds(),
            stats.peak,
            stats.load * 100.0
        );
    }
}
