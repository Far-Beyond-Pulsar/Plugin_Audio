//! Which file of the project a sound's path names. A package holds every
//! asset under `assets/`, and a script still names it as it was written.
#![cfg(feature = "playback")]

use std::path::Path;
use std::time::{Duration, Instant};

use audio_component::cue::Loading;
use audio_component::engine::{self, AudioEngine, Listening};
use engine_state::{EngineContext, ProjectContext};

/// Silence as a 16-bit mono WAV file.
fn silence(frames: u32) -> Vec<u8> {
    let bytes = frames * 2;
    let mut file = b"RIFF".to_vec();
    file.extend((36 + bytes).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16u32.to_le_bytes());
    file.extend([1, 0, 1, 0]);
    file.extend(48_000u32.to_le_bytes());
    file.extend(96_000u32.to_le_bytes());
    file.extend([2, 0, 16, 0]);
    file.extend(b"data");
    file.extend(bytes.to_le_bytes());
    file.resize(file.len() + bytes as usize, 0);
    file
}

/// One test: the open project is the process's.
#[test]
fn a_sound_is_found_as_written_and_then_under_assets() {
    let project = tempfile::tempdir().unwrap();
    let write = |path: &str, bytes: &[u8]| {
        let path = project.path().join(path);
        engine_fs::virtual_fs::create_dir_all(path.parent().unwrap()).unwrap();
        engine_fs::virtual_fs::write_file(&path, bytes).unwrap();
    };
    write("assets/audio/rain.wav", &silence(480));
    write("assets/audio/bell.wav", &silence(480));
    write("audio/bell.wav", &silence(960));
    write(
        "assets/audio/rain.sound",
        br#"{ "output": { "from": "a" }, "nodes": {
            "a": { "kind": "file", "file": "audio/rain.wav" } } }"#,
    );
    write(
        "assets/audio/calm.music",
        br#"{ "sections": [{ "name": "Calm", "bars": 2,
            "layers": [{ "files": ["audio/rain.wav"] }] }] }"#,
    );
    let context = EngineContext::new();
    context.set_project(ProjectContext::new(project.path().to_path_buf()));
    context.set_global();

    let frames = |asset: &str| engine::open(asset).map(|sound| sound.info().frames);
    assert_eq!(frames("audio/rain.wav"), Ok(Some(480)));
    assert_eq!(frames("assets/audio/rain.wav"), Ok(Some(480)));
    assert_eq!(frames("audio/bell.wav"), Ok(Some(960)), "as written first");
    assert!(frames("audio/gone.wav").is_err());
    // A name on another computer is refused without being looked for.
    #[cfg(windows)]
    for elsewhere in [
        r"\\example.invalid\share\rain.wav",
        "//example.invalid/share/rain.sound",
    ] {
        assert!(audio_component::mixer::find(elsewhere).is_none());
        let why = frames(elsewhere).expect_err(elsewhere);
        assert!(why.contains("not on the project's drive or share"), "{why}");
    }

    let engine = AudioEngine::start(Listening::Nobody);
    let give_up = Instant::now() + Duration::from_secs(20);
    for asset in ["audio/rain.sound", "audio/calm.music"] {
        let made = loop {
            match engine.made(&asset.into()) {
                Loading::Yet => assert!(Instant::now() < give_up, "{asset} is still read"),
                made => break made,
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        assert!(matches!(made, Loading::Done(_)), "{asset}");
    }
}
