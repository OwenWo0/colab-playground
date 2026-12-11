//! Views. The root view draws the title strip, the shell and the account dialogs; pages are
//! functions of the app state (plus the few text fields the root view owns).

pub mod dialogs;
pub mod duration_field;
pub mod error_view;
pub mod metrics;
pub mod overlays;
pub mod pages;
pub mod parts;
pub mod progress;
pub mod provision_form;
pub mod root;
pub mod runtime_options;
pub mod sidebar;
pub mod titlebar;
pub mod usage;

use ely_gpui_component::forms::TextInput;
use gpui::{App, Div, Entity, InteractiveElement, IntoElement, ParentElement, div};

/// Wraps `element` in a plain `div` that carries `selector` for
/// `VisualTestContext::debug_bounds` in test builds (gpui records selectors only with its
/// `test-support` feature in debug builds; elsewhere this is a bare `div`). Use it around Ely
/// components that do not expose a selector of their own (`NavItem`, `Button`, `Select`, ...)
/// so headless tests can find and click them.
pub fn tagged(selector: impl Into<String>, element: impl IntoElement) -> Div {
    let selector = selector.into();
    div().debug_selector(move || selector).child(element)
}

/// Text fields the root view owns (a `TextInput` needs a window to be made). State fills
/// them through `AppState::set_input`; the root view applies that before drawing.
#[derive(Clone)]
pub struct Inputs {
    pub code: Entity<TextInput>,
    /// Settings: path of `colab`.
    pub colab_path: Entity<TextInput>,
    /// Settings: path of its Python interpreter.
    pub colab_python: Entity<TextInput>,
    /// New session: its name.
    pub session_name: Entity<TextInput>,
    /// Forward: the optional health path.
    pub health: Entity<TextInput>,
    /// Forward: the port on the runtime (digits only).
    pub forward_remote: Entity<TextInput>,
    /// Forward: the port on this computer (digits only).
    pub forward_local: Entity<TextInput>,
}

impl Inputs {
    pub fn slot(&self, slot: &crate::state::InputSlot) -> Option<Entity<TextInput>> {
        use crate::state::InputSlot;
        match slot {
            InputSlot::SessionName => Some(self.session_name.clone()),
            InputSlot::ForwardRemote => Some(self.forward_remote.clone()),
            InputSlot::ForwardLocal => Some(self.forward_local.clone()),
            InputSlot::Health => Some(self.health.clone()),
            InputSlot::Code => Some(self.code.clone()),
            InputSlot::ColabPath => Some(self.colab_path.clone()),
            InputSlot::ColabPython => Some(self.colab_python.clone()),
        }
    }

    /// What every field but the masked ones shows now: the fields go with their window, so a
    /// window closing into the tray hands this to the next one.
    pub fn texts(&self, cx: &App) -> Vec<(crate::state::InputSlot, String)> {
        use crate::state::InputSlot;
        let fixed = [
            InputSlot::SessionName,
            InputSlot::ForwardRemote,
            InputSlot::ForwardLocal,
            InputSlot::Health,
            InputSlot::Code,
            InputSlot::ColabPath,
            InputSlot::ColabPython,
        ];
        fixed
            .into_iter()
            .filter_map(|slot| {
                let input = self.slot(&slot)?;
                let input = input.read(cx);
                (!input.is_masked()).then(|| (slot, input.text().to_owned()))
            })
            .collect()
    }
}
