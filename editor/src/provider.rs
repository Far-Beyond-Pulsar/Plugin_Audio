//! The sound file types and the tab they open in.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, AppContext as _, Window};
use plugin_editor_api::file_types::copy_file_for_cook;
use plugin_editor_api::*;
use plugin_manager::{BuiltinEditorProvider, EditorContext};
use rust_i18n::t;
use ui::IconName;
use ui::dock::PanelView;

use crate::panel::SoundPanel;

/// The provider's id.
pub const PROVIDER: &str = "com.pulsar.audio";
const EDITOR: &str = "sound";

pub struct SoundProvider;

impl BuiltinEditorProvider for SoundProvider {
    fn provider_id(&self) -> &str {
        PROVIDER
    }

    fn file_types(&self) -> Vec<FileTypeDefinition> {
        audio_component::SoundAssetPath::EXTENSIONS
            .iter()
            .map(|extension| FileTypeDefinition {
                id: FileTypeId::new(*extension),
                extension: (*extension).to_string(),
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
            .collect()
    }

    fn editors(&self) -> Vec<EditorMetadata> {
        vec![EditorMetadata {
            id: EditorId::new(EDITOR),
            display_name: t!("Audio.Editor").to_string(),
            supported_file_types: audio_component::SoundAssetPath::EXTENSIONS
                .iter()
                .map(|extension| FileTypeId::new(*extension))
                .collect(),
        }]
    }

    fn can_handle(&self, editor_id: &EditorId) -> bool {
        editor_id.as_str() == EDITOR
    }

    fn create_editor(
        &self,
        file_path: PathBuf,
        _: &EditorContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Result<Arc<dyn PanelView>, PluginError> {
        Ok(Arc::new(cx.new(|cx| SoundPanel::new(file_path, cx))))
    }
}
