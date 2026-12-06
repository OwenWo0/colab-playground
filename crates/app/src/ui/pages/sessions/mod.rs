//! The Sessions page: every runtime on every saved account, grouped by account, with the
//! actions each allows; provisioning in progress; per-account listing errors; runtimes that
//! ended and why.

mod card;

use colab_playground_core::backend::Runtime;
use ely_gpui_component::{
    buttons::{ButtonVariant, IconButton},
    feedback::{EmptyState, InlineMessage},
    layout::{Card, CardHeader, Page},
    primitives::{IconName, Severity},
    theme::{ActiveTheme, TextSize},
    typography::Caption,
};
use gpui::{AnyElement, App, Entity, IntoElement, ParentElement, Styled, div};

use crate::{
    errors, format,
    i18n::{keys, tr, tr_args, tr_count},
    route::Route,
    state::{AppState, EndReason, Load, Op, Overlay, ProvisionPhase, Start},
    ui::{
        error_view,
        parts::{
            action_btn, busy_line, cancel_work_button, col, field_label, figure, on_state, row,
            step_icon,
        },
        progress, tagged,
    },
};

pub use card::{
    cancel_auto_stop_selector, extend_selector, forward_selector, runtime_selector,
    set_auto_stop_selector, stop_selector, switch_selector,
};

pub const NEW_SESSION_SELECTOR: &str = "sessions-new";
/// Selector of the cards of the starts that the dialog does not show.
pub const PROVISIONING_SELECTOR: &str = "sessions-provisioning";
pub const ENDED_SELECTOR: &str = "sessions-ended";
/// Selector of the empty state when every account was listed and nothing runs.
pub const EMPTY_SELECTOR: &str = "sessions-empty";
/// Selector of the empty state when some accounts could not be listed.
pub const EMPTY_PARTIAL_SELECTOR: &str = "sessions-empty-partial";

/// Selector of the card of the start of `name`.
pub fn start_selector(name: &str) -> String {
    format!("start {name}")
}
pub fn start_show_selector(name: &str) -> String {
    format!("start-show {name}")
}
pub fn start_cancel_selector(name: &str) -> String {
    format!("start-cancel {name}")
}
/// Selector of Close on the card of a start that failed.
pub fn start_dismiss_selector(name: &str) -> String {
    format!("start-dismiss {name}")
}

pub fn render(state: &AppState, handle: &Entity<AppState>, cx: &App) -> Page {
    let ready = state.cli_installed() && state.has_saved_accounts();
    let page = super::page(Route::Sessions, keys::SESSIONS_SUBTITLE, cx).action(
        row()
            .gap_2()
            .child(tagged(
                "sessions-refresh",
                IconButton::new("sessions-refresh", IconName::RefreshCw)
                    .tooltip(tr(cx, keys::SESSIONS_REFRESH))
                    .variant(ButtonVariant::Ghost)
                    .disabled(!ready || state.is_busy(Op::Runtimes))
                    .on_click(on_state(handle, AppState::after_runtime_change)),
            ))
            .child(tagged(
                NEW_SESSION_SELECTOR,
                action_btn(
                    NEW_SESSION_SELECTOR,
                    tr(cx, keys::NEW_TITLE),
                    handle,
                    AppState::open_new_session,
                )
                .icon(IconName::Plus)
                .primary()
                .disabled(!ready),
            )),
    );
    if !ready {
        return page.child(
            EmptyState::new(
                "sessions-setup",
                IconName::Server,
                tr(cx, keys::SESSIONS_SETUP_TITLE),
            )
            .body(tr(cx, keys::SESSIONS_SETUP_BODY))
            .action(action_btn(
                "sessions-setup",
                tr(cx, keys::SESSIONS_SETUP_ACTION),
                handle,
                |s, cx| s.navigate(Route::Overview, cx),
            )),
        );
    }
    let mut page = page.children(provisioning(state, handle, cx));
    if let Some(error) = state.guard_error() {
        page = page.child(InlineMessage::new(
            Severity::Warning,
            tr_args(
                cx,
                keys::GUARD_ROUND_FAILED,
                &[("why", &errors::explain(error, false, cx).message)],
            ),
        ));
    }
    page = match state.runtimes() {
        Load::Idle | Load::Loading => page.child(busy_line(
            "sessions-loading",
            tr(cx, keys::SESSIONS_LOADING),
        )),
        Load::Failed(error) => {
            let retry = error_view::retry(handle, AppState::load_runtimes);
            page.child(error_view::alert(
                "sessions",
                Some(tr(cx, keys::SESSIONS_FAILED)),
                error,
                Some(retry),
                handle,
                cx,
            ))
        }
        Load::Ready(view) => {
            for failure in &view.errors {
                let email = format::email(cx, state.email_of(&failure.account).as_deref());
                page = page.child(error_view::alert(
                    &format!("sessions-account-{}", failure.account),
                    Some(tr_args(
                        cx,
                        keys::SESSIONS_ACCOUNT_FAILED,
                        &[("email", &email)],
                    )),
                    &failure.error,
                    None,
                    handle,
                    cx,
                ));
            }
            if view.runtimes.is_empty() {
                // "Nothing is running" only when every account was listed; otherwise it covers
                // just the accounts that were (the ones that were not are reported above).
                let (selector, title) = if view.errors.is_empty() {
                    (EMPTY_SELECTOR, keys::SESSIONS_EMPTY_TITLE)
                } else {
                    (EMPTY_PARTIAL_SELECTOR, keys::SESSIONS_EMPTY_PARTIAL_TITLE)
                };
                page.child(tagged(
                    selector,
                    EmptyState::new("sessions-empty", IconName::Server, tr(cx, title))
                        .body(tr(cx, keys::SESSIONS_EMPTY_BODY))
                        .action(
                            action_btn(
                                "sessions-empty-new",
                                tr(cx, keys::NEW_TITLE),
                                handle,
                                AppState::open_new_session,
                            )
                            .icon(IconName::Plus),
                        ),
                ))
            } else {
                page.child(Caption::new(tr(cx, keys::SESSIONS_ESTIMATE_NOTE)))
                    .children(groups(&view.runtimes, state, handle, cx))
            }
        }
    };
    page.children(ended(state, handle, cx))
}

/// Runtimes grouped by account, the active account first.
fn groups(
    runtimes: &[Runtime],
    state: &AppState,
    handle: &Entity<AppState>,
    cx: &App,
) -> Vec<AnyElement> {
    // By account, not by email: two accounts can both have none.
    let mut accounts: Vec<Vec<&Runtime>> = Vec::new();
    for runtime in runtimes {
        match accounts
            .iter_mut()
            .find(|list| list[0].id.account == runtime.id.account)
        {
            Some(list) => list.push(runtime),
            None => accounts.push(vec![runtime]),
        }
    }
    accounts.sort_by_key(|list| !list[0].on_active_account);
    accounts
        .into_iter()
        .map(|list| {
            let email = format::email(cx, list[0].account_email.as_deref());
            let heading = tr_args(
                cx,
                if list[0].on_active_account {
                    keys::SESSIONS_GROUP_ACTIVE
                } else {
                    keys::SESSIONS_GROUP
                },
                &[("email", &email)],
            );
            let count = tr_count(
                cx,
                list.len(),
                keys::SESSIONS_COUNT_ONE,
                keys::SESSIONS_COUNT_MANY,
                &[],
            );
            col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_2()
                        .child(figure(heading, TextSize::Base, cx))
                        .child(Caption::new(count)),
                )
                .children(
                    list.into_iter()
                        .map(|runtime| card::render(runtime, state, handle, cx)),
                )
                .into_any_element()
        })
        .collect()
}

/// The starts that the dialog does not show: those under way with their progress, Show and
/// Cancel, and those that failed meanwhile with why, Show and Close.
fn provisioning(state: &AppState, handle: &Entity<AppState>, cx: &App) -> Option<AnyElement> {
    let in_dialog = match state.overlay() {
        Some(Overlay::NewSession) => state.shown_start(),
        _ => None,
    };
    let cards: Vec<AnyElement> = state
        .starts()
        .iter()
        .filter(|start| Some(start.id) != in_dialog)
        .filter_map(|start| start_card(start, state, handle, cx))
        .collect();
    if cards.is_empty() {
        return None;
    }
    Some(
        tagged(
            PROVISIONING_SELECTOR,
            col().gap_3().w_full().children(cards),
        )
        .w_full()
        .into_any_element(),
    )
}

fn start_card(
    start: &Start,
    state: &AppState,
    handle: &Entity<AppState>,
    cx: &App,
) -> Option<AnyElement> {
    let (id, session) = (start.id, &start.session);
    let name = session.spec.name.as_str();
    let show_button = tagged(
        start_show_selector(name),
        action_btn(
            format!("start-show-{id}"),
            tr(cx, keys::ACTION_SHOW),
            handle,
            move |s, cx| s.show_start(id, cx),
        )
        .variant(ButtonVariant::Ghost),
    );
    let card = match &session.phase {
        ProvisionPhase::Running => {
            let cancel = handle.clone();
            Card::new()
                .header(
                    CardHeader::new(tr_args(cx, keys::SESSIONS_STARTING, &[("name", name)]))
                        .description(progress::headline(&session.progress, cx)),
                )
                .child(progress::render(&session.progress, true, cx))
                .children(progress::no_answer_note(
                    &session.progress,
                    state.backend_now(),
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(show_button)
                        .child(cancel_work_button(
                            start_cancel_selector(name),
                            state.is_cancelling_start(id),
                            move |_, cx| cancel.update(cx, |s, cx| s.cancel_start(id, cx)),
                            cx,
                        )),
                )
        }
        ProvisionPhase::Failed(error) => Card::new()
            .header(CardHeader::new(tr_args(
                cx,
                keys::SESSIONS_START_FAILED,
                &[("name", name)],
            )))
            .child(InlineMessage::new(
                Severity::Danger,
                errors::explain(error, false, cx).message,
            ))
            .child(
                div().flex().gap_2().child(show_button).child(tagged(
                    start_dismiss_selector(name),
                    action_btn(
                        format!("start-dismiss-{id}"),
                        tr(cx, keys::ACTION_CLOSE),
                        handle,
                        move |s, cx| s.dismiss_start(id, cx),
                    )
                    .variant(ButtonVariant::Ghost),
                )),
            ),
        ProvisionPhase::Editing | ProvisionPhase::Ready(_) | ProvisionPhase::Cancelled => {
            return None;
        }
    };
    Some(
        tagged(start_selector(name), card)
            .w_full()
            .into_any_element(),
    )
}

/// Runtimes that ended while the app watched, with the reason.
fn ended(state: &AppState, handle: &Entity<AppState>, cx: &App) -> Option<AnyElement> {
    let ended = state.ended();
    if ended.is_empty() {
        return None;
    }
    let theme = cx.theme();
    let rows = ended.iter().map(|item| {
        let email = format::email(cx, item.email.as_deref());
        let (icon, color, why) = match &item.reason {
            EndReason::User => (
                IconName::Square,
                theme.colors.fg_muted,
                tr(cx, keys::ENDED_USER),
            ),
            EndReason::CommandLine => (
                IconName::Square,
                theme.colors.fg_muted,
                tr(cx, keys::ENDED_COMMAND_LINE),
            ),
            EndReason::Guard(concern) => (
                IconName::Shield,
                theme.colors.danger,
                tr_args(
                    cx,
                    keys::ENDED_GUARD,
                    &[("why", &format::concern(cx, concern))],
                ),
            ),
            EndReason::Vanished => (
                IconName::CircleStop,
                theme.colors.fg_muted,
                tr(cx, keys::ENDED_VANISHED),
            ),
        };
        div()
            .flex()
            .items_start()
            .gap_2()
            .py_1()
            .child(div().pt_0p5().child(step_icon(icon, color)))
            .child(
                col()
                    .child(field_label(
                        tr_args(
                            cx,
                            keys::ENDED_LINE,
                            &[("name", &item.label), ("email", &email)],
                        ),
                        cx,
                    ))
                    .child(Caption::new(why)),
            )
    });
    Some(
        tagged(
            ENDED_SELECTOR,
            Card::new()
                .header(
                    CardHeader::new(tr(cx, keys::ENDED_TITLE)).action(
                        action_btn(
                            "ended-clear",
                            tr(cx, keys::ACTION_CLEAR),
                            handle,
                            AppState::clear_ended,
                        )
                        .variant(ButtonVariant::Ghost),
                    ),
                )
                .child(col().children(rows)),
        )
        .w_full()
        .into_any_element(),
    )
}
