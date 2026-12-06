//! Stop and end billing, confirmed once, stating that the runtime's data is wiped, and
//! cancel auto-stop, confirmed once (afterwards the runtime bills until stopped by hand).

use ely_gpui_component::{
    buttons::ButtonVariant,
    feedback::InlineMessage,
    primitives::{IconName, Severity},
    typography::Paragraph,
};
use gpui::{AnyElement, App, Entity, IntoElement, ParentElement};

use crate::{
    format,
    i18n::{keys, tr, tr_args},
    state::{AppState, StopPrompt},
    ui::{
        error_view,
        parts::{Layer, action_btn, dialog_action},
    },
};

pub const STOP_CONFIRM: &str = "stop-confirm";
pub const CANCEL_AUTO_STOP_CONFIRM: &str = "cancel-auto-stop-confirm";

pub(super) fn render(
    prompt: &StopPrompt,
    state: &AppState,
    handle: &Entity<AppState>,
    cx: &App,
) -> AnyElement {
    let email = format::email(cx, prompt.email.as_deref());
    let stopping = state.is_stopping(&prompt.target);
    Layer::Overlay
        .dialog("stop-runtime", tr(cx, keys::STOP_TITLE), handle)
        .child(Paragraph::new(tr_args(
            cx,
            keys::STOP_BODY,
            &[("name", &prompt.label), ("email", &email)],
        )))
        .child(InlineMessage::new(
            Severity::Warning,
            tr(cx, keys::STOP_WIPED),
        ))
        .children(
            prompt
                .error
                .as_ref()
                .map(|e| error_view::alert("stop", None, e, None, handle, cx)),
        )
        .action(Layer::Overlay.cancel_action(tr(cx, keys::ACTION_CANCEL), handle))
        .action(dialog_action(
            STOP_CONFIRM,
            action_btn(
                STOP_CONFIRM,
                tr(cx, keys::STOP_ACTION),
                handle,
                AppState::confirm_stop,
            )
            .variant(ButtonVariant::Danger)
            .icon(IconName::Square)
            .loading(stopping)
            .disabled(stopping),
        ))
        .into_any_element()
}

/// Cancel auto-stop, confirmed once: afterwards the runtime bills until stopped by hand.
pub(super) fn cancel_auto_stop(
    prompt: &StopPrompt,
    state: &AppState,
    handle: &Entity<AppState>,
    cx: &App,
) -> AnyElement {
    let busy = state.is_cancelling_auto_stop(&prompt.target);
    Layer::Overlay
        .dialog(
            "cancel-auto-stop",
            tr(cx, keys::CANCEL_AUTO_STOP_TITLE),
            handle,
        )
        .child(InlineMessage::new(
            Severity::Warning,
            tr_args(cx, keys::CANCEL_AUTO_STOP_BODY, &[("name", &prompt.label)]),
        ))
        .children(
            state
                .rearm_duration()
                .map(|_| Paragraph::new(tr(cx, keys::CANCEL_AUTO_STOP_REARM))),
        )
        .children(
            prompt
                .error
                .as_ref()
                .map(|e| error_view::alert("cancel-auto-stop", None, e, None, handle, cx)),
        )
        .action(Layer::Overlay.cancel_action(tr(cx, keys::CANCEL_AUTO_STOP_KEEP), handle))
        .action(dialog_action(
            CANCEL_AUTO_STOP_CONFIRM,
            action_btn(
                CANCEL_AUTO_STOP_CONFIRM,
                tr(cx, keys::RUNTIME_CANCEL_AUTO_STOP),
                handle,
                AppState::confirm_cancel_auto_stop,
            )
            .variant(ButtonVariant::Danger)
            .loading(busy)
            .disabled(busy),
        ))
        .into_any_element()
}
