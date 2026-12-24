//! A sound graph in a packaged game: the file, naming its recordings where
//! the package puts them.

use audio_component::graph::SoundGraph;
use plugin_editor_api::CookContext;
use plugin_editor_api::file_types::{CookOutput, CookedFile};

/// Where the package holds the project file `relative`: under `assets/`, the
/// project's own `assets/` folder flattened into it.
fn shipped(relative: &str) -> String {
    let relative = relative.replace('\\', "/");
    format!("assets/{}", relative.trim_start_matches("assets/"))
}

/// The recordings go with it.
pub fn cook(context: &CookContext<'_>) -> Result<CookOutput, String> {
    let path = context.source_path;
    let mut graph =
        SoundGraph::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let files = graph.files().into_iter().map(str::to_owned).collect();
    graph.move_files(shipped);
    let file = CookedFile {
        path: context.content_path.to_path_buf(),
        bytes: graph.to_text().into_bytes(),
    };
    Ok(CookOutput::new(vec![file], files))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::*;

    #[test]
    fn a_packaged_graph_names_its_recordings_where_the_package_has_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Rain.sound");
        let graph = json!({"output": {"from": "a"}, "nodes": {
            "a": {"kind": "file", "file": "audio/rain.ogg"},
            "b": {"kind": "file", "file": "assets/audio/wind.ogg"},
            "c": {"kind": "recording", "recording": "step_wood"},
        }});
        engine_fs::virtual_fs::write_file(&path, graph.to_string().as_bytes()).unwrap();
        let cooked = cook(&CookContext {
            project_root: dir.path(),
            source_path: &path,
            content_path: Path::new("assets/Rain.sound"),
            optimization: Default::default(),
        })
        .unwrap();
        assert_eq!(
            cooked.dependencies,
            ["assets/audio/wind.ogg", "audio/rain.ogg"]
        );
        assert_eq!(cooked.files[0].path, Path::new("assets/Rain.sound"));
        let text = String::from_utf8(cooked.files[0].bytes.clone()).unwrap();
        let files = SoundGraph::parse(&text).unwrap();
        let files: Vec<&str> = files.files().into_iter().collect();
        assert_eq!(files, ["assets/audio/rain.ogg", "assets/audio/wind.ogg"]);
    }
}
