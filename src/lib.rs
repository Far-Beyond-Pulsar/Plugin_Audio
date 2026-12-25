//! Audio (`pulsar.audio`): the plugin's root crate, the one place it registers
//! what it contributes.

pulsar_plugins::installed!("pulsar-plugin.toml", build);

pub use audio_component;
#[cfg(feature = "editor")]
mod microphone;
#[cfg(feature = "gpu")]
mod rendering;
mod runtime;

/// Everything the plugin registers.
pub fn build(p: &mut pulsar_plugins::PluginBuilder) {
    runtime::build(p);
}

// The plugin as a library of its own, loaded by the editor from `plugins/editor`
// (`cargo build -p <this package> --release --features dll`).
#[cfg(feature = "dll")]
plugin_editor_api::export_library_plugin!();
