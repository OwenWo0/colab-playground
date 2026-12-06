//! Small pieces that more than one view draws the same way.

use std::rc::Rc;

use ely_gpui_component::{
    buttons::{Button, ButtonVariant},
    motion::Spinner,
    overlays::Dialog,
    primitives::{Icon, IconName},
    theme::{ActiveTheme, IconSize, TextSize},
    typography::Caption,
};
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Entity, FontWeight, Hsla, IntoElement,
    ParentElement, SharedString, Styled, Window, div,
};

use crate::{
    i18n::{keys, tr},
    state::AppState,
    ui::tagged,
};

type DialogClose = Rc<dyn Fn(&mut Window, &mut App)>;

/// What is drawn over the window and closed by its own buttons.
#[derive(Clone, Copy)]
pub enum Layer {
    /// An account dialog (`ui::dialogs`).
    Dialog,
    /// Any other dialog (`ui::overlays`).
    Overlay,
}

impl Layer {
    fn cancel_selector(self) -> &'static str {
        match self {
            Layer::Dialog => "dialog-cancel",
            Layer::Overlay => "overlay-cancel",
        }
    }

    pub fn close(self, handle: &Entity<AppState>) -> impl Fn(&mut Window, &mut App) + 'static {
        let handle = handle.clone();
        move |_, cx| {
            handle.update(cx, |state, cx| match self {
                Layer::Dialog => state.close_dialog(cx),
                Layer::Overlay => state.close_overlay(cx),
            })
        }
    }

    pub fn dialog(
        self,
        id: &'static str,
        title: impl Into<SharedString>,
        handle: &Entity<AppState>,
    ) -> Dialog {
        Dialog::new(id, title, self.close(handle))
    }

    pub fn cancel_button_when(
        self,
        label: SharedString,
        handle: Entity<AppState>,
        enabled: bool,
    ) -> Div {
        let close = self.close(&handle);
        tagged(
            self.cancel_selector(),
            Button::new(self.cancel_selector(), label)
                .variant(ButtonVariant::Ghost)
                .disabled(!enabled)
                .on_click(move |_, window, cx| close(window, cx)),
        )
    }

    pub fn cancel_action(
        self,
        label: SharedString,
        handle: &Entity<AppState>,
    ) -> impl FnOnce(DialogClose) -> Div + 'static {
        self.cancel_action_when(label, handle, true)
    }

    pub fn cancel_action_when(
        self,
        label: SharedString,
        handle: &Entity<AppState>,
        enabled: bool,
    ) -> impl FnOnce(DialogClose) -> Div + 'static {
        let handle = handle.clone();
        move |_| self.cancel_button_when(label, handle, enabled)
    }
}

pub fn col() -> Div {
    div().flex().flex_col()
}

pub fn row() -> Div {
    div().flex().items_center()
}

pub fn wrap_row() -> Div {
    div().flex().flex_wrap().items_center()
}

pub fn menu_box(child: impl IntoElement, cx: &App) -> Div {
    div().w(cx.theme().menu_width()).child(child)
}

pub fn on_state(
    handle: &Entity<AppState>,
    act: impl Fn(&mut AppState, &mut Context<AppState>) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let handle = handle.clone();
    move |_, _, cx| handle.update(cx, |state, cx| act(state, cx))
}

pub fn action_btn(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    handle: &Entity<AppState>,
    act: impl Fn(&mut AppState, &mut Context<AppState>) + 'static,
) -> Button {
    Button::new(id.into(), label).on_click(on_state(handle, act))
}

pub fn dialog_action(
    selector: &'static str,
    button: Button,
) -> impl FnOnce(DialogClose) -> Div + 'static {
    move |_| tagged(selector, button)
}

pub fn busy_line(id: impl Into<ElementId>, text: SharedString) -> Div {
    row()
        .gap_2()
        .child(Spinner::new(id).size(IconSize::Sm))
        .child(Caption::new(text))
}

pub fn field_label(label: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(cx.theme().text_size(TextSize::Sm))
        .font_weight(FontWeight::MEDIUM)
        .child(label.into())
}

pub fn field(label: impl Into<SharedString>, control: impl IntoElement, cx: &App) -> Div {
    col().gap_1().child(field_label(label, cx)).child(control)
}

/// Has no width and no gap: the views that share it differ in both.
pub fn captioned(label: SharedString, value: impl IntoElement) -> Div {
    col().child(Caption::new(label)).child(value)
}

pub fn figure(value: impl Into<SharedString>, size: TextSize, cx: &App) -> Div {
    div()
        .text_size(cx.theme().text_size(size))
        .font_weight(FontWeight::SEMIBOLD)
        .child(value.into())
}

pub fn step_icon(icon: IconName, color: Hsla) -> AnyElement {
    Icon::new(icon)
        .size(IconSize::Sm)
        .color(color)
        .into_any_element()
}

pub fn step_spinner(id: impl Into<ElementId>) -> AnyElement {
    Spinner::new(id).size(IconSize::Sm).into_any_element()
}

pub fn cancel_work_button(
    selector: impl Into<SharedString>,
    cancelling: bool,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let selector = selector.into();
    let label = tr(
        cx,
        if cancelling {
            keys::NEW_CANCELLING
        } else {
            keys::ACTION_CANCEL
        },
    );
    tagged(
        selector.to_string(),
        Button::new(selector, label)
            .variant(ButtonVariant::Danger)
            .loading(cancelling)
            .disabled(cancelling)
            .on_click(move |_, window, cx| on_click(window, cx)),
    )
}
