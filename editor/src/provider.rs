//! The sound, sound graph, music and mixer file types and the tabs they open in.

use std::path::PathBuf;
use std::sync::Arc;

use audio_component::graph::SoundGraph;
use audio_component::music::Music;
use gpui::{App, AppContext as _, Window};
use plugin_editor_api::file_types::copy_file_for_cook;
use plugin_editor_api::*;
use plugin_manager::{BuiltinEditorProvider, EditorContext};
use rust_i18n::t;
use ui::IconName;
use ui::dock::PanelView;

use crate::graph::GraphPanel;
use crate::mixer::MixerPanel;
use crate::music::MusicPanel;
use crate::panel::SoundPanel;

/// The provider's id.
pub const PROVIDER: &str = "com.pulsar.audio";
const EDITOR: &str = "sound";
const MIXER: &str = "audio-mixer";
const GRAPH: &str = "sound-graph";
const MUSIC: &str = "music";

pub struct SoundProvider;

impl BuiltinEditorProvider for SoundProvider {
    fn provider_id(&self) -> &str {
        PROVIDER
    }

    fn file_types(&self) -> Vec<FileTypeDefinition> {
        audio_component::SoundAssetPath::recordings()
            .map(|extension| FileTypeDefinition {
                id: FileTypeId::new(extension),
                extension: extension.to_string(),
                display_name: t!("Audio.File", format = extension.to_uppercase()).to_string(),
                icon: IconName::MusicNote,
                color: gpui::rgb(0x3AA7D9).into(),
                structure: FileStructure::Standalone,
                // Sounds are brought in, not made here.
                default_content: serde_json::json!(""),
                categories: vec![t!("Audio.Category").to_string()],
                creation_directory: None,
                cook: copy_file_for_cook,
            })
            .chain([FileTypeDefinition {
                id: FileTypeId::new(audio_component::mixer::EXTENSION),
                extension: audio_component::mixer::EXTENSION.to_string(),
                display_name: t!("Audio.Mixer.File").to_string(),
                icon: IconName::ControlSlider,
                color: gpui::rgb(0x3AA7D9).into(),
                structure: FileStructure::Standalone,
                default_content: serde_json::to_value(audio_component::mixer::MixerFile::default())
                    .unwrap_or_default(),
                categories: vec![t!("Audio.Category").to_string()],
                creation_directory: Some("audio".to_string()),
                cook: copy_file_for_cook,
            }])
            .chain([FileTypeDefinition {
                id: FileTypeId::new(audio_component::graph::EXTENSION),
                extension: audio_component::graph::EXTENSION.to_string(),
                display_name: t!("Audio.Graph.FileType").to_string(),
                icon: IconName::MusicNotePlus,
                color: gpui::rgb(0xC084FC).into(),
                structure: FileStructure::Standalone,
                default_content: crate::graph::new(),
                categories: vec![t!("Audio.Category").to_string()],
                creation_directory: Some("audio".to_string()),
                cook: crate::cook::cook::<SoundGraph>,
            }])
            .chain([FileTypeDefinition {
                id: FileTypeId::new(audio_component::music::EXTENSION),
                extension: audio_component::music::EXTENSION.to_string(),
                display_name: t!("Audio.Music.FileType").to_string(),
                icon: IconName::MusicNote,
                color: gpui::rgb(0xF472B6).into(),
                structure: FileStructure::Standalone,
                default_content: crate::music::new(),
                categories: vec![t!("Audio.Category").to_string()],
                creation_directory: Some("audio".to_string()),
                cook: crate::cook::cook::<Music>,
            }])
            .collect()
    }

    fn editors(&self) -> Vec<EditorMetadata> {
        let mixer = EditorMetadata {
            id: EditorId::new(MIXER),
            display_name: t!("Audio.Mixer.Editor").to_string(),
            supported_file_types: vec![FileTypeId::new(audio_component::mixer::EXTENSION)],
        };
        let sound = EditorMetadata {
            id: EditorId::new(EDITOR),
            display_name: t!("Audio.Editor").to_string(),
            supported_file_types: audio_component::SoundAssetPath::recordings()
                .map(FileTypeId::new)
                .collect(),
        };
        let graph = EditorMetadata {
            id: EditorId::new(GRAPH),
            display_name: t!("Audio.Graph.Editor").to_string(),
            supported_file_types: vec![FileTypeId::new(audio_component::graph::EXTENSION)],
        };
        let music = EditorMetadata {
            id: EditorId::new(MUSIC),
            display_name: t!("Audio.Music.Editor").to_string(),
            supported_file_types: vec![FileTypeId::new(audio_component::music::EXTENSION)],
        };
        vec![sound, mixer, graph, music]
    }

    fn can_handle(&self, editor_id: &EditorId) -> bool {
        [EDITOR, MIXER, GRAPH, MUSIC].contains(&editor_id.as_str())
    }

    fn create_editor(
        &self,
        file_path: PathBuf,
        _: &EditorContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Arc<dyn PanelView>, PluginError> {
        if audio_component::graph::is_graph(&file_path.to_string_lossy()) {
            let panel = cx.new(|cx| GraphPanel::new(&file_path, window, cx));
            return Ok(Arc::new(panel));
        }
        if audio_component::music::is_music(&file_path.to_string_lossy()) {
            let panel = cx.new(|cx| MusicPanel::new(&file_path, window, cx));
            return Ok(Arc::new(panel));
        }
        let is_mixer = file_path.extension().is_some_and(|extension| {
            extension.eq_ignore_ascii_case(audio_component::mixer::EXTENSION)
        });
        if is_mixer {
            let panel = cx.new(|cx| MixerPanel::of_file(&file_path, window, cx));
            return Ok(Arc::new(panel));
        }
        Ok(Arc::new(cx.new(|cx| SoundPanel::new(file_path, cx))))
    }
}
