//! Updating in place: the confirmation, saying what a restart affects; the live progress with
//! the steps still to come and Cancel; and what went wrong. The body carries the selector
//! `update-phase <name>`.

use colab_playground_core::{
    ErrorKind,
    updater::{Unsupported, UpdateProgress},
};
use ely_gpui_component::{
    buttons::ButtonVariant,
    feedback::InlineMessage,
    forms::Choice,
    motion::ProgressBar,
    navigation::Steps,
    primitives::{IconName, Severity},
    typography::{Caption, Paragraph},
};
use gpui::{AnyElement, App, Entity, IntoElement, ParentElement, SharedString, Styled};

use crate::{
    errors, format,
    i18n::{keys, tr, tr_args},
    state::{AppState, Op, UpdatePhase, UpdatePrompt},
    ui::{
        parts::{Layer, action_btn, col, dialog_action},
        tagged,
    },
};

pub const UPDATE_CONFIRM: &str = "update-confirm";
pub const UPDATE_CANCEL: &str = "update-cancel";
pub const UPDATE_RETRY: &str = "update-retry";
pub const UPDATE_OPEN_PAGE: &str = "update-open-page";
pub const UPDATE_QUIT: &str = "update-quit";

// Positions in the row of steps.
const STEP_DOWNLOAD: usize = 0;
const STEP_CHECK: usize = 1;
const STEP_INSTALL: usize = 2;
const STEP_RESTART: usize = 3;

/// Why this copy cannot replace itself, as a sentence.
pub fn unsupported_reason(reason: &Unsupported, cx: &App) -> SharedString {
    match reason {
        Unsupported::DevelopmentBuild => tr(cx, keys::UPDATE_WHY_DEVELOPMENT),
        Unsupported::NoDownload => tr(cx, keys::UPDATE_WHY_NO_DOWNLOAD),
        Unsupported::NotWritable { folder } => {
            tr_args(cx, keys::UPDATE_WHY_NOT_WRITABLE, &[("folder", folder)])
        }
        Unsupported::Translocated => tr(cx, keys::UPDATE_WHY_TRANSLOCATED),
        Unsupported::NotInBundle => tr(cx, keys::UPDATE_WHY_NOT_IN_BUNDLE),
        Unsupported::UnexpectedLayout => tr(cx, keys::UPDATE_WHY_LAYOUT),
    }
}

pub(super) fn render(
    prompt: &UpdatePrompt,
    state: &AppState,
    handle: &Entity<AppState>,
    cx: &App,
) -> AnyElement {
    match &prompt.phase {
        UpdatePhase::Confirm => confirm(prompt, state, handle, cx),
        UpdatePhase::Working(_) | UpdatePhase::Restarting => working(prompt, state, handle, cx),
        UpdatePhase::Failed(error) => failed(error, handle, cx),
        UpdatePhase::RestartFailed(error) => restart_failed(prompt, error, handle, cx),
    }
}

fn confirm(
    prompt: &UpdatePrompt,
    state: &AppState,
    handle: &Entity<AppState>,
    cx: &App,
) -> AnyElement {
    let version = [("version", prompt.version.as_str())];
    let block = state.update_block();
    let consequences = col()
        .gap_2()
        .child(tagged(
            "update-consequence forwards",
            InlineMessage::new(Severity::Warning, tr(cx, keys::UPDATE_CONSEQUENCE_FORWARDS)),
        ))
        .child(tagged(
            "update-consequence billing",
            InlineMessage::new(Severity::Info, tr(cx, keys::UPDATE_CONSEQUENCE_BILLING)),
        ))
        .child(tagged(
            "update-consequence auto-stop",
            InlineMessage::new(Severity::Info, tr(cx, keys::UPDATE_CONSEQUENCE_AUTO_STOP)),
        ));
    Layer::Overlay
        .dialog(
            "update",
            tr_args(cx, keys::UPDATE_CONFIRM_TITLE, &version),
            handle,
        )
        .child(tagged(
            "update-phase confirm",
            col()
                .gap_3()
                .child(Paragraph::new(tr_args(
                    cx,
                    keys::UPDATE_CONFIRM_BODY,
                    &version,
                )))
                .child(consequences)
                .children(block.map(|block| {
                    tagged(
                        "update-blocked",
                        InlineMessage::new(Severity::Warning, tr(cx, block)),
                    )
                })),
        ))
        .action(Layer::Overlay.cancel_action(tr(cx, keys::ACTION_CANCEL), handle))
        .action(dialog_action(
            UPDATE_CONFIRM,
            action_btn(
                UPDATE_CONFIRM,
                tr(cx, keys::UPDATE_INSTALL),
                handle,
                AppState::confirm_update,
            )
            .primary()
            .icon(IconName::Download)
            .disabled(block.is_some()),
        ))
        .into_any_element()
}

/// What the dialog shows while it works.
#[derive(Clone, Debug, PartialEq)]
pub struct ProgressLine {
    /// The step on show: download, check, install, restart.
    pub step: usize,
    /// Name in the selector `update-phase <name>`.
    pub name: &'static str,
    /// What happens now.
    pub text: SharedString,
    /// How much of the download has arrived (0 to 1), when the size is known.
    pub share: Option<f32>,
}

/// The [`ProgressLine`] for `phase`; `waiting` says a restart waits for a call to finish.
pub fn progress_line(phase: &UpdatePhase, waiting: bool, cx: &App) -> ProgressLine {
    let (step, name, text, share) = match phase {
        UpdatePhase::Working(UpdateProgress::Preparing) => (
            STEP_DOWNLOAD,
            "preparing",
            tr(cx, keys::UPDATE_PREPARING),
            None,
        ),
        UpdatePhase::Working(UpdateProgress::Downloading { received, total }) => {
            let received_text = format::bytes(cx, *received);
            let (text, share) = match total.filter(|total| *total > 0) {
                Some(total) => (
                    tr_args(
                        cx,
                        keys::UPDATE_DOWNLOADING,
                        &[
                            ("received", &received_text),
                            ("total", &format::bytes(cx, total)),
                        ],
                    ),
                    Some((*received as f64 / total as f64).clamp(0.0, 1.0) as f32),
                ),
                None => (
                    tr_args(
                        cx,
                        keys::UPDATE_DOWNLOADING_UNSIZED,
                        &[("received", &received_text)],
                    ),
                    None,
                ),
            };
            (STEP_DOWNLOAD, "downloading", text, share)
        }
        UpdatePhase::Working(UpdateProgress::Verifying) => (
            STEP_CHECK,
            "verifying",
            tr(cx, keys::UPDATE_VERIFYING),
            None,
        ),
        UpdatePhase::Working(UpdateProgress::Installing) => (
            STEP_INSTALL,
            "installing",
            tr(cx, keys::UPDATE_INSTALLING),
            None,
        ),
        _ if waiting => (
            STEP_RESTART,
            "waiting",
            tr(cx, keys::UPDATE_RESTART_WAITING),
            None,
        ),
        _ => (
            STEP_RESTART,
            "restarting",
            tr(cx, keys::UPDATE_RESTARTING),
            None,
        ),
    };
    ProgressLine {
        step,
        name,
        text,
        share,
    }
}

fn working(
    prompt: &UpdatePrompt,
    state: &AppState,
    handle: &Entity<AppState>,
    cx: &App,
) -> AnyElement {
    let ProgressLine {
        step,
        name,
        text: line,
        share,
    } = progress_line(&prompt.phase, state.restart_waiting(), cx);
    let cancellable = state.update_cancellable();
    let cancelling = state.is_cancelling(Op::UpdateInstall);
    let line = if cancelling {
        tr(cx, keys::UPDATE_CANCELLING)
    } else {
        line
    };
    let steps = Steps::new(
        "update-steps",
        [
            Choice::new("download", tr(cx, keys::UPDATE_STEP_DOWNLOAD)),
            Choice::new("check", tr(cx, keys::UPDATE_STEP_CHECK)),
            Choice::new("install", tr(cx, keys::UPDATE_STEP_INSTALL)),
            Choice::new("restart", tr(cx, keys::UPDATE_STEP_RESTART)),
        ],
        step,
    );
    let bar = match share {
        Some(share) => ProgressBar::new("update-progress", share),
        None => ProgressBar::indeterminate("update-progress"),
    };
    let body = col()
        .gap_3()
        .child(tagged("update-steps", steps))
        .child(col().gap_2().child(Paragraph::new(line)).child(bar))
        .children(
            (cancellable && !cancelling).then(|| Caption::new(tr(cx, keys::UPDATE_CANCEL_NOTE))),
        );
    Layer::Overlay
        .dialog(
            "update",
            tr_args(
                cx,
                keys::UPDATE_WORKING_TITLE,
                &[("version", &prompt.version)],
            ),
            handle,
        )
        // A click outside is easily made by accident, or only to bring the window forward, and as
        // a cancel it would throw the download away. Cancel and Escape still cancel.
        .held()
        .child(tagged(format!("update-phase {name}"), body))
        .action(dialog_action(
            UPDATE_CANCEL,
            action_btn(
                UPDATE_CANCEL,
                tr(cx, keys::ACTION_CANCEL),
                handle,
                AppState::cancel_update,
            )
            .variant(ButtonVariant::Ghost)
            .loading(cancelling)
            .disabled(!cancellable || cancelling),
        ))
        .into_any_element()
}

fn failed(error: &colab_playground_core::Error, handle: &Entity<AppState>, cx: &App) -> AnyElement {
    let explained = errors::explain(error, false, cx);
    let (name, key) = failure(error);
    let message = match name {
        FAILED_KEPT => tr_args(
            cx,
            key,
            &[
                ("why", &explained.message),
                ("previous", error.param("previous").unwrap_or_default()),
                ("path", error.param("path").unwrap_or_default()),
            ],
        ),
        FAILED_OTHER => tr_args(cx, key, &[("why", &explained.message)]),
        _ => tr(cx, key),
    };
    // A download that failed its check is never offered again by hand: that would skip the
    // check. Trying again fetches the same files only when the failure was elsewhere, and not
    // while this version is out of its place.
    let unverified = error.is(ErrorKind::UpdateUnverified);
    let can_retry = name == FAILED_OTHER;
    let mut dialog = Layer::Overlay
        .dialog("update", tr(cx, keys::UPDATE_FAILED_INSTALL_TITLE), handle)
        .child(tagged(
            format!("update-phase failed {name}"),
            col()
                .gap_2()
                .child(InlineMessage::new(Severity::Danger, message))
                .children(explained.detail.map(Caption::new)),
        ))
        .action(Layer::Overlay.cancel_action(tr(cx, keys::ACTION_CLOSE), handle));
    if !unverified {
        dialog = dialog.action(dialog_action(
            UPDATE_OPEN_PAGE,
            action_btn(
                UPDATE_OPEN_PAGE,
                tr(cx, keys::UPDATE_OPEN_PAGE),
                handle,
                |state, cx| state.open_update_page(cx),
            )
            .icon(IconName::ExternalLink),
        ));
    }
    if can_retry {
        dialog = dialog.action(dialog_action(
            UPDATE_RETRY,
            action_btn(
                UPDATE_RETRY,
                tr(cx, keys::UPDATE_TRY_AGAIN),
                handle,
                AppState::confirm_update,
            )
            .primary(),
        ));
    }
    dialog.into_any_element()
}

const FAILED_KEPT: &str = "kept";
const FAILED_OTHER: &str = "error";

/// The failure the dialog names (its selector suffix) and the message key for it.
fn failure(error: &colab_playground_core::Error) -> (&'static str, &'static str) {
    if error.param("previous").is_some() {
        // The new version could not be put in place and the undo failed too.
        return (FAILED_KEPT, keys::UPDATE_INSTALL_FAILED_KEPT);
    }
    match error.kind {
        ErrorKind::UpdateUnverified => ("unverified", keys::UPDATE_UNVERIFIED),
        ErrorKind::UpdateUnavailable => ("unavailable", keys::UPDATE_UNAVAILABLE),
        _ => (FAILED_OTHER, keys::UPDATE_INSTALL_FAILED),
    }
}

fn restart_failed(
    prompt: &UpdatePrompt,
    error: &colab_playground_core::Error,
    handle: &Entity<AppState>,
    cx: &App,
) -> AnyElement {
    let explained = errors::explain(error, false, cx);
    let message = tr_args(
        cx,
        keys::UPDATE_RESTART_FAILED,
        &[("version", &prompt.version), ("why", &explained.message)],
    );
    Layer::Overlay
        .dialog("update", tr(cx, keys::UPDATE_RESTART_FAILED_TITLE), handle)
        .child(tagged(
            "update-phase restart-failed",
            col()
                .gap_2()
                .child(InlineMessage::new(Severity::Warning, message))
                .children(explained.detail.map(Caption::new)),
        ))
        .action(Layer::Overlay.cancel_action(tr(cx, keys::ACTION_CLOSE), handle))
        .action(dialog_action(
            UPDATE_QUIT,
            action_btn(
                UPDATE_QUIT,
                tr(cx, keys::UPDATE_QUIT),
                handle,
                AppState::request_quit,
            )
            .primary(),
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use colab_playground_core::{Error, ErrorKind};

    use super::{FAILED_KEPT, FAILED_OTHER, failure};
    use crate::i18n::keys;

    #[test]
    fn a_failed_undo_is_told_apart_from_every_other_failure() {
        let swap = Error::new(ErrorKind::Io).with("path", "/Applications/Colab Playground.app");
        assert_eq!(failure(&swap), (FAILED_OTHER, keys::UPDATE_INSTALL_FAILED));
        let kept = swap.with(
            "previous",
            "/Applications/.colab-playground-update-0/previous.app",
        );
        assert_eq!(
            failure(&kept),
            (FAILED_KEPT, keys::UPDATE_INSTALL_FAILED_KEPT)
        );
        let unverified = Error::new(ErrorKind::UpdateUnverified);
        assert_eq!(
            failure(&unverified),
            ("unverified", keys::UPDATE_UNVERIFIED)
        );
    }
}
