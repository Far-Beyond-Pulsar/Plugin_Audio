//! A column beside what an audio editor edits.

/// Makes `$name`, which has a `focus`, a panel of the editor's dock.
macro_rules! column {
    ([$($generics:tt)*] $name:ty, $id:literal, $title:literal) => {
        impl $($generics)* gpui::EventEmitter<ui::dock::PanelEvent> for $name {}

        impl $($generics)* gpui::Focusable for $name {
            fn focus_handle(&self, _: &gpui::App) -> gpui::FocusHandle {
                self.focus.clone()
            }
        }

        impl $($generics)* ui::dock::Panel for $name {
            fn panel_name(&self) -> &'static str {
                $id
            }

            /// There is no menu to open it again from.
            fn closable(&self, _: &gpui::App) -> bool {
                false
            }

            fn title(&self, _: &gpui::Window, _: &gpui::App) -> gpui::AnyElement {
                gpui::IntoElement::into_any_element(rust_i18n::t!($title).to_string())
            }
        }
    };
}
pub(crate) use column;

use gpui::{Context, WeakEntity};

/// Draw a column again whenever the editor it is `of` changes.
pub fn watch<P: 'static, C: 'static>(of: &WeakEntity<P>, cx: &mut Context<C>) {
    if let Some(of) = of.upgrade() {
        cx.observe(&of, |_, _, cx| cx.notify()).detach();
    }
}
