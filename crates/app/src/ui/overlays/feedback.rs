//! Asking for a star or feedback (when it comes: `state::feedback`). The two choices sit in
//! the body, side by side, which leaves their labels room in every language; the row of
//! actions keeps only the way out.

use ely_gpui_component::{
    primitives::IconName,
    typography::{Caption, Paragraph},
};
use gpui::{AnyElement, App, Entity, IntoElement, ParentElement, Styled, div};

use crate::{
    i18n::{keys, tr},
    state::AppState,
    ui::{
        parts::{Layer, action_btn},
        tagged,
    },
};

/// Selector of the prompt's text.
pub const FEEDBACK_PROMPT: &str = "feedback-prompt";
pub const FEEDBACK_STAR: &str = "feedback-star";
pub const FEEDBACK_GIVE: &str = "feedback-give";

pub(super) fn render(state: &AppState, handle: &Entity<AppState>, cx: &App) -> AnyElement {
    let dismiss = tr(
        cx,
        if state.feedback_asked_for_the_last_time() {
            keys::FEEDBACK_DONT_ASK_AGAIN
        } else {
            keys::FEEDBACK_NOT_NOW
        },
    );
    let choices = div()
        .flex()
        .gap_2()
        .child(
            tagged(
                FEEDBACK_STAR,
                action_btn(
                    FEEDBACK_STAR,
                    tr(cx, keys::FEEDBACK_STAR),
                    handle,
                    AppState::star_from_prompt,
                )
                .primary()
                .icon(IconName::Star)
                .full_width(),
            )
            .flex_1()
            .min_w_0(),
        )
        .child(
            tagged(
                FEEDBACK_GIVE,
                action_btn(
                    FEEDBACK_GIVE,
                    tr(cx, keys::FEEDBACK_GIVE),
                    handle,
                    AppState::give_feedback_from_prompt,
                )
                .icon(IconName::MessageSquare)
                .full_width(),
            )
            .flex_1()
            .min_w_0(),
        );
    Layer::Overlay
        .dialog("feedback", tr(cx, keys::FEEDBACK_TITLE), handle)
        .child(tagged(
            FEEDBACK_PROMPT,
            Paragraph::new(tr(cx, keys::FEEDBACK_BODY)),
        ))
        .child(choices)
        .child(Caption::new(tr(cx, keys::FEEDBACK_ALSO_IN_ABOUT)))
        .action(Layer::Overlay.cancel_action(dismiss, handle))
        .into_any_element()
}
