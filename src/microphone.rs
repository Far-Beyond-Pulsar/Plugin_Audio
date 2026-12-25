//! Whether a project's game uses its players' microphones, for the platforms
//! that ask them.

use std::path::Path;

use audio_component::component::VOICE_CHAT_CLASS_NAME;
use engine_fs::virtual_fs;

/// What a project keeps its classes and levels in, and its own code.
const KINDS: [&str; 3] = ["json", "level", "rs"];
/// Folders of a project that are made, or that no game is made of.
const NOT_OF_THE_GAME: [&str; 2] = ["target", "node_modules"];

/// Why the game of `project` uses a microphone; `None` without a Voice Chat
/// component in any of its classes, levels or code.
pub(crate) fn reason(project: &Path) -> Option<String> {
    has_voice_chat(project).then(audio_component::settings::microphone_reason)
}

fn has_voice_chat(project: &Path) -> bool {
    let name = VOICE_CHAT_CLASS_NAME.as_bytes();
    let names_it = |path: &Path| {
        let bytes = virtual_fs::read_file(path).unwrap_or_default();
        bytes.windows(name.len()).any(|part| part == name)
    };
    let is_of_kind = |path: &Path| {
        let kind = path.extension().and_then(|kind| kind.to_str());
        kind.is_some_and(|kind| KINDS.contains(&kind))
    };
    let entries = virtual_fs::list_dir(project).unwrap_or_default();
    entries.into_iter().any(|entry| {
        let path = project.join(&entry.name);
        if !entry.is_dir {
            return is_of_kind(&path) && names_it(&path);
        }
        let is_made = entry.name.starts_with('.') || NOT_OF_THE_GAME.contains(&&*entry.name);
        !is_made
            && KINDS.iter().any(|kind| {
                let files = virtual_fs::find_by_extension(&path, kind);
                files.iter().any(|file| names_it(file))
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_whose_character_talks_uses_the_microphone() {
        let folder = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = folder.path().join(path);
            virtual_fs::create_dir_all(path.parent().unwrap()).unwrap();
            virtual_fs::write_file(&path, text.as_bytes()).unwrap();
        };
        write("classes/Hero.class/prefab.json", r#"{"class_name":"X"}"#);
        write("target/made/a.json", VOICE_CHAT_CLASS_NAME);
        write(".pulsar/cache/a.json", VOICE_CHAT_CLASS_NAME);
        assert!(!has_voice_chat(folder.path()));
        let hero = format!(r#"{{"class_name":"{VOICE_CHAT_CLASS_NAME}"}}"#);
        write("classes/Hero.class/prefab.json", &hero);
        assert!(has_voice_chat(folder.path()));
    }
}
