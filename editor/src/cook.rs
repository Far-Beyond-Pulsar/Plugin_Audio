//! A sound graph or music in a packaged game: the file, naming its recordings
//! where the package puts them.

use std::collections::BTreeSet;
use std::path::PathBuf;

use audio_component::graph::SoundGraph;
use audio_component::music::Music;
use pulsar_nebula::proto::LaneKind;
use pulsar_nebula::{Builder, JobContext, Resources};
use serde::{Deserialize, Serialize};

use plugin_editor_api::CookContext;
use plugin_editor_api::file_types::{CookOutput, CookedFile};

use crate::document::Content;

/// What is made of recordings that are files of the project.
pub trait MadeOfFiles: Content {
    fn files(&self) -> BTreeSet<&str>;
    /// Point every file at where `to` puts it.
    fn move_files(&mut self, to: fn(&str) -> String);
    /// The content of a file's text.
    fn parse_text(text: &str) -> Result<Self, String>;
    /// The builder that cooks it.
    fn builder() -> &'static Builder;
}

/// Where the package holds the project file `relative`: under `assets/`, the
/// project's own `assets/` folder flattened into it.
fn shipped(relative: &str) -> String {
    let relative = relative.replace('\\', "/");
    format!("assets/{}", relative.trim_start_matches("assets/"))
}

/// A file's text and where the package holds it.
#[derive(Serialize, Deserialize)]
struct Input {
    content_path: PathBuf,
    text: String,
}

/// The builder `id` that cooks a `C`.
pub const fn builder<C: MadeOfFiles>(origin: &'static str, id: &'static str) -> Builder {
    Builder {
        origin,
        id,
        version: 1,
        lane: LaneKind::Cpu,
        build: build::<C>,
    }
}

/// The builders of this crate, as the plugin's root registers them.
pub fn builders(origin: &'static str) -> [Builder; 2] {
    [
        builder::<SoundGraph>(origin, SOUND_GRAPH_BUILDER),
        builder::<Music>(origin, MUSIC_BUILDER),
    ]
}

pub const SOUND_GRAPH_BUILDER: &str = "audio.cook_sound_graph";
pub const MUSIC_BUILDER: &str = "audio.cook_music";

fn build<C: MadeOfFiles>(
    _: &JobContext<'_>,
    _: &Resources,
    input: &[u8],
) -> Result<Vec<u8>, String> {
    let input: Input = pulsar_nebula::decode(input)?;
    pulsar_nebula::encode(&transform::<C>(input)?)
}

/// The file, naming its recordings where the package puts them, and what they
/// are.
fn transform<C: MadeOfFiles>(input: Input) -> Result<CookOutput, String> {
    let mut content = C::parse_text(&input.text)?;
    let files = content.files().into_iter().map(str::to_owned).collect();
    content.move_files(shipped);
    let file = CookedFile {
        path: input.content_path,
        bytes: content.to_text().into_bytes(),
    };
    Ok(CookOutput::new(vec![file], files))
}

/// The recordings go with it. A Nebula job, here or on the cluster.
pub fn cook<C: MadeOfFiles>(context: &CookContext<'_>) -> Result<CookOutput, String> {
    let path = context.source_path;
    let failed = |error: String| format!("{}: {error}", path.display());
    let text = engine_fs::virtual_fs::read_to_string(path).map_err(|e| failed(e.to_string()))?;
    let input = Input {
        content_path: context.content_path.to_path_buf(),
        text,
    };
    let title = format!("Cook {}", context.content_path.display());
    pulsar_nebula::call(C::builder(), title, &input).map_err(failed)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::*;

    /// Cook `content` as the file `name`, and give what is in the package.
    fn cooked<C: MadeOfFiles>(name: &str, content: serde_json::Value) -> (Vec<String>, C) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        engine_fs::virtual_fs::write_file(&path, content.to_string().as_bytes()).unwrap();
        let content_path = Path::new("assets").join(name);
        let cooked = cook::<C>(&CookContext {
            project_root: dir.path(),
            source_path: &path,
            content_path: &content_path,
            optimization: Default::default(),
        })
        .unwrap();
        assert_eq!(cooked.files[0].path, content_path);
        let shipped = dir.path().join("shipped");
        engine_fs::virtual_fs::write_file(&shipped, &cooked.files[0].bytes).unwrap();
        (cooked.dependencies, C::read(&shipped).unwrap())
    }

    #[test]
    fn a_packaged_file_names_its_recordings_where_the_package_has_them() {
        let graph = json!({"output": {"from": "a"}, "nodes": {
            "a": {"kind": "file", "file": "audio/rain.ogg"},
            "b": {"kind": "file", "file": "assets/audio/wind.ogg"},
            "c": {"kind": "recording", "recording": "step_wood"},
        }});
        let music = json!({"sections": [{"name": "Calm", "layers": [
            {"files": ["audio/rain.ogg", ""]}, {"files": ["assets/audio/wind.ogg"]},
        ]}]});
        let want = ["assets/audio/wind.ogg", "audio/rain.ogg"];
        let shipped = ["assets/audio/rain.ogg", "assets/audio/wind.ogg"];
        let (files, graph) = cooked::<SoundGraph>("Rain.sound", graph);
        assert_eq!(files, want);
        assert!(MadeOfFiles::files(&graph).into_iter().eq(shipped));
        let (files, music) = cooked::<Music>("Rain.music", music);
        assert_eq!(files, want);
        assert!(MadeOfFiles::files(&music).into_iter().eq(shipped));
    }
}
