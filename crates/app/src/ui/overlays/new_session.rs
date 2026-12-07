//! New session: the form, then live progress, then ready / failed / cancelled. Closing while
//! it provisions only hides the dialog (the Sessions page keeps the progress and Cancel).

use std::rc::Rc;

use colab_playground_core::ErrorKind;
use ely_gpui_component::{
    buttons::{Button, ButtonVariant},
    feedback::InlineMessage,
    forms::Input,
    overlays::Dialog,
    primitives::{IconName, Severity},
    typography::{Caption, Paragraph},
};
use gpui::{AnyElement, App, Entity, IntoElement, ParentElement, Styled};

use super::scrolled;
use crate::{
    format,
    i18n::{keys, tr, tr_args},
    route::Route,
    state::{AppState, LimitReached, ProvisionPhase},
    ui::{
        Inputs, error_view,
        parts::{Layer, action_btn, cancel_work_button, col, dialog_action, field, field_label},
        progress, provision_form, tagged,
    },
};

pub const NEW_SESSION_START: &str = "new-session-start";
pub const NEW_SESSION_FORM: &str = "new-session-form";
/// Selector of Cancel while provisioning.
pub const NEW_SESSION_CANCEL_RUN: &str = "new-session-cancel-run";
pub const NEW_SESSION_LIMIT: &str = "new-session-limit";

pub(super) fn render(
    state: &AppState,
    handle: &Entity<AppState>,
    inputs: &Inputs,
    cx: &App,
) -> Option<AnyElement> {
    let session = state.new_session()?;
    let dialog = Layer::Overlay.dialog("new-session", tr(cx, keys::NEW_TITLE), handle);
    let limit = state.session_limit_reached();
    Some(match &session.phase {
        ProvisionPhase::Editing if limit.is_some() => {
            limit_dialog(dialog, limit, state, handle, cx)
        }
        ProvisionPhase::Editing => {
            let edit: provision_form::SpecEdit = {
                let handle = handle.clone();
                Rc::new(move |cx, f| {
                    handle.update(cx, |state, cx| state.edit_new_session(|spec| f(spec), cx))
                })
            };
            let form = col()
                .gap_3()
                .child(field(
                    tr(cx, keys::NEW_NAME),
                    tagged("new-session-name", Input::new(&inputs.session_name)),
                    cx,
                ))
                .child(provision_form::render(
                    "new",
                    &session.spec,
                    state.expected_rates(&session.spec),
                    edit,
                    Some(&session.scroll),
                    cx,
                ))
                .children(
                    (!session.spec.max_wait.is_zero()
                        && session.spec.guard.max_runtime.is_none()
                        && session.spec.guard.idle_timeout.is_none())
                    .then(|| {
                        InlineMessage::new(
                            Severity::Warning,
                            tr(cx, keys::PROV_NO_AUTOSTOP_WAIT_WARN),
                        )
                    }),
                );
            // The intro scrolls with the form, so what stays around them has one height in
            // every language (the gap is the dialog's own).
            let body = col()
                .gap_5()
                .child(Paragraph::new(tr(cx, keys::NEW_INTRO)))
                .child(form);
            let (go, name) = (handle.clone(), inputs.session_name.clone());
            dialog
                .child(scrolled(NEW_SESSION_FORM, Some(&session.scroll), body))
                .action(Layer::Overlay.cancel_action(tr(cx, keys::ACTION_CANCEL), handle))
                .action(dialog_action(
                    NEW_SESSION_START,
                    Button::new(NEW_SESSION_START, tr(cx, keys::NEW_START))
                        .primary()
                        .icon(IconName::Play)
                        .on_click(move |_, _, cx| {
                            let name = name.read(cx).text().to_owned();
                            go.update(cx, |state, cx| state.start_provision(name, cx))
                        }),
                ))
                .into_any_element()
        }
        ProvisionPhase::Running => {
            let cancel_handle = handle.clone();
            let cancel = cancel_work_button(
                NEW_SESSION_CANCEL_RUN,
                state.is_cancelling_provision(),
                move |_, cx| cancel_handle.update(cx, |state, cx| state.cancel_provision(cx)),
                cx,
            );
            // Several starts can run: say which one this is.
            dialog
                .child(
                    col()
                        .child(field_label(
                            tr_args(cx, keys::SESSIONS_STARTING, &[("name", &session.spec.name)]),
                            cx,
                        ))
                        .child(Caption::new(progress::headline(&session.progress, cx))),
                )
                .child(progress::render(&session.progress, true, cx))
                .children(progress::no_answer_note(
                    &session.progress,
                    state.backend_now(),
                    cx,
                ))
                .child(InlineMessage::new(
                    Severity::Info,
                    tr(cx, keys::NEW_CANCEL_NOTE),
                ))
                .action(dialog_action(
                    "new-session-hide",
                    action_btn(
                        "new-session-hide",
                        tr(cx, keys::ACTION_HIDE),
                        handle,
                        AppState::close_overlay,
                    )
                    .variant(ButtonVariant::Ghost),
                ))
                .action(move |_| cancel)
                .into_any_element()
        }
        ProvisionPhase::Ready(outcome) => dialog
            .child(progress::render(&session.progress, false, cx))
            .child(InlineMessage::new(
                Severity::Success,
                tr_args(cx, keys::NEW_READY, &[("name", &outcome.name)]),
            ))
            .action(Layer::Overlay.cancel_action(tr(cx, keys::ACTION_CLOSE), handle))
            .action(dialog_action(
                "new-session-show",
                action_btn(
                    "new-session-show",
                    tr(cx, keys::NEW_SHOW_SESSIONS),
                    handle,
                    |state, cx| {
                        state.close_overlay(cx);
                        state.navigate(Route::Sessions, cx);
                    },
                )
                .primary(),
            ))
            .into_any_element(),
        ProvisionPhase::Failed(_) | ProvisionPhase::Cancelled => {
            let failed = match &session.phase {
                ProvisionPhase::Failed(error) => Some(error),
                _ => None,
            };
            if failed.is_some_and(|e| e.is(ErrorKind::SessionLimitReached)) {
                // The cap is this app's own setting: offer to change it or see what counts.
                return Some(limit_dialog(dialog, limit, state, handle, cx));
            }
            let mut dialog = dialog;
            if progress::has_lines(&session.progress, cx) {
                dialog = dialog.child(progress::render(&session.progress, false, cx));
            }
            dialog = match failed {
                Some(error) => dialog.child(error_view::alert(
                    "provision",
                    Some(tr_args(
                        cx,
                        keys::SESSIONS_START_FAILED,
                        &[("name", &session.spec.name)],
                    )),
                    error,
                    None,
                    handle,
                    cx,
                )),
                None => dialog.child(tagged(
                    "provision-cancelled",
                    InlineMessage::new(Severity::Info, tr(cx, keys::NEW_CANCELLED)),
                )),
            };
            dialog
                .action(Layer::Overlay.cancel_action(tr(cx, keys::ACTION_CLOSE), handle))
                .action(dialog_action(
                    "new-session-change",
                    action_btn(
                        "new-session-change",
                        tr(cx, keys::NEW_CHANGE),
                        handle,
                        AppState::edit_again,
                    )
                    .primary(),
                ))
                .into_any_element()
        }
    })
}

/// The session cap is reached (`limit` is what the app counted, `None` when only core
/// counted it): what counts, that it is this app's own setting, and the way to
/// change it or to see the runtimes that count.
fn limit_dialog(
    dialog: Dialog,
    limit: Option<LimitReached>,
    state: &AppState,
    handle: &Entity<AppState>,
    cx: &App,
) -> AnyElement {
    let max = limit
        .as_ref()
        .map_or(state.defaults().max_concurrent_sessions, |l| l.limit);
    let email = format::email(cx, state.active_email().as_deref());
    let counted = limit
        .as_ref()
        .map(|l| format::list(cx, &l.counted))
        .unwrap_or_default();
    let mut body = col().gap_2().child(InlineMessage::new(
        Severity::Warning,
        tr_args(
            cx,
            keys::NEW_LIMIT_BODY,
            &[("limit", &max.to_string()), ("email", &email)],
        ),
    ));
    if !counted.is_empty() {
        body = body.child(Paragraph::new(tr_args(
            cx,
            keys::NEW_LIMIT_COUNTED,
            &[("names", &counted)],
        )));
    }
    body = body.child(Caption::new(tr(cx, keys::NEW_LIMIT_HINT)));
    dialog
        .child(tagged(NEW_SESSION_LIMIT, body))
        .action(Layer::Overlay.cancel_action(tr(cx, keys::ACTION_CLOSE), handle))
        .action(dialog_action(
            "new-session-open-sessions",
            action_btn(
                "new-session-open-sessions",
                tr(cx, keys::NEW_SHOW_SESSIONS),
                handle,
                |state, cx| {
                    state.close_overlay(cx);
                    state.navigate(Route::Sessions, cx);
                },
            ),
        ))
        .action(dialog_action(
            "new-session-open-settings",
            action_btn(
                "new-session-open-settings",
                tr(cx, keys::NEW_OPEN_SETTINGS),
                handle,
                AppState::open_limit_setting,
            )
            .primary(),
        ))
        .into_any_element()
}
