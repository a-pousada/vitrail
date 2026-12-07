pub mod diagnostics_popover;
pub mod display_dock;
pub mod filter_drawer;
pub mod inspector;
pub mod primitives;
pub mod property_controls;
pub mod shortcuts_modal;
pub mod sidebar;
pub mod topbar;
pub mod wallpaper_card;

use gpui_kit::component::Selectable;
use gpui_kit::*;

/// Minimal custom trigger wrapper implementing `Selectable` so any styled GPUI element
/// can open a `gpui_kit::component::popover::Popover` without default button chrome.
#[derive(IntoElement)]
pub struct PopoverTrigger {
    selected: bool,
    child: AnyElement,
}

impl PopoverTrigger {
    pub fn new(child: impl IntoElement) -> Self {
        Self {
            selected: false,
            child: child.into_any_element(),
        }
    }
}

impl Selectable for PopoverTrigger {
    fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.selected
    }
}

impl RenderOnce for PopoverTrigger {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        self.child
    }
}
