//! A sound graph or music in a packaged game: the file, naming its recordings
//! where the package puts them.

use std::collections::BTreeSet;

use plugin_editor_api::CookContext;
use plugin_editor_api::file_types::{CookOutput, CookedFile};

use crate::document::Content;

/// What is made of recordings that are files of the project.
pub trait MadeOfFiles: Content {
    fn files(&self) -> BTreeSet<&str>;

    /// Point every file at where `to` puts it.
    fn move_files(&mut self, to: fn(&str) -> String);
}

/// Where the package holds the project file `relative`: under `assets/`, the
/// project's own `assets/` folder flattened into it.
fn shipped(relative: &str) -> String {
    let relative = relative.replace('\\', "/");
    format!("assets/{}", relative.trim_start_matches("assets/"))
}

/// The recordings go with it.
pub fn cook<C: MadeOfFiles>(context: &CookContext<'_>) -> Result<CookOutput, String> {
    let path = context.source_path;
    let mut content = C::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let files = content.files().into_iter().map(str::to_owned).collect();
    content.move_files(shipped);
    let file = CookedFile {
        path: context.content_path.to_path_buf(),
        bytes: content.to_text().into_bytes(),
    };
    Ok(CookOutput::new(vec![file], files))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use audio_component::graph::SoundGraph;
    use audio_component::music::Music;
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
