//! The Plugins page: the installed list (built-in ones marked), enable / disable / remove, the
//! folders that failed to load, install from a folder or Git URL, the Hugging Face token, and —
//! in place of the list — the run form and the run view.

mod form;
mod run;

use colab_playground_core::plugins::{PluginFailure, PluginInfo, PluginSource};
use ely_gpui_component::{
    buttons::{Button, ButtonVariant},
    data_display::{Badge, Tone},
    feedback::InlineMessage,
    forms::{Input, Switch},
    layout::{Card, CardHeader, Page},
    primitives::{IconName, Severity, Tooltip},
    theme::{ActiveTheme, ControlSize, TextSize},
    typography::Caption,
};
use gpui::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div,
};

use crate::{
    errors,
    i18n::{keys, tr, tr_args},
    route::Route,
    state::{AppState, Load, Op, PluginView, RunPhase, failed_op},
    ui::{
        Inputs, error_view,
        parts::{action_btn, figure, row, wrap_row},
        tagged,
    },
};

pub use form::{RUN_DRIVE, RUN_START, RUN_TARGET_DRIVE, hf_result_selector};
pub use run::{
    DRIVE_CONTINUE, DRIVE_OPEN, ENDPOINT_SELECTOR, RUN_CANCEL, RUN_DRIVE_STEP,
    RUN_SESSION_UNKNOWN_SELECTOR, RUN_STOP,
};

/// Selector of the install source's Check button.
pub const INSTALL_CHECK: &str = "plugin-check";
/// Selector of the link to the list of community plugins.
pub const COMMUNITY_LINK: &str = "plugin-community";
/// Released apps keep opening this path on `main`, so the list must stay where it is.
pub const COMMUNITY_PLUGINS_PAGE: &str = concat!(
    env!("CARGO_PKG_REPOSITORY"),
    "/blob/main/docs/COMMUNITY_PLUGINS.md"
);

/// Selector of a plugin's card: `plugin <id>`.
pub fn plugin_selector(id: &str) -> String {
    format!("plugin {id}")
}
pub fn run_selector(id: &str) -> String {
    format!("plugin-run {id}")
}
pub fn remove_selector(id: &str) -> String {
    format!("plugin-remove {id}")
}
pub fn enable_selector(id: &str) -> String {
    format!("plugin-enabled {id}")
}
/// Selector of a plugin's "Show on Overview" switch: `plugin-overview <id>`.
pub fn overview_selector(id: &str) -> String {
    format!("plugin-overview {id}")
}
/// Selector of the card of a folder that failed to load: `plugin-failed <folder>`.
pub fn failed_selector(folder: &str) -> String {
    format!("plugin-failed {folder}")
}
pub fn check_failed_selector(folder: &str) -> String {
    format!("plugin-failed-check {folder}")
}
pub fn remove_failed_selector(folder: &str) -> String {
    format!("plugin-failed-remove {folder}")
}

pub fn render(state: &AppState, handle: &Entity<AppState>, inputs: &Inputs, cx: &App) -> Page {
    match state.plugin_view() {
        PluginView::Form if state.run_form().is_some() => form::render(state, handle, inputs, cx),
        PluginView::Run if state.plugin_run().is_some() => run::render(state, handle, cx),
        _ => list(state, handle, inputs, cx),
    }
}

fn list(state: &AppState, handle: &Entity<AppState>, inputs: &Inputs, cx: &App) -> Page {
    let mut page = super::page(Route::Plugins, keys::PLUGINS_SUBTITLE, cx);
    if let Some(run) = state.plugin_run() {
        let name = state
            .plugin(&run.plugin)
            .map(|info| state.plugin_name(info))
            .unwrap_or_else(|| run.plugin.clone());
        let (severity, key) = match &run.phase {
            RunPhase::Running => (Severity::Info, keys::RUN_BANNER_RUNNING),
            RunPhase::Ready(_) => (Severity::Success, keys::RUN_BANNER_READY),
            RunPhase::Failed(_) => (Severity::Danger, keys::RUN_BANNER_FAILED),
            RunPhase::Cancelled => (Severity::Info, keys::RUN_BANNER_CANCELLED),
        };
        let text = tr_args(cx, key, &[("name", &name)]);
        page = page.child(
            row()
                .gap_2()
                .child(div().flex_1().child(InlineMessage::new(severity, text)))
                .child(
                    action_btn(
                        "plugin-run-show",
                        tr(cx, keys::ACTION_SHOW),
                        handle,
                        AppState::show_plugin_run,
                    )
                    .size(ControlSize::Sm),
                ),
        );
    }
    page = match state.plugins() {
        Load::Ready(list) => page
            .children(list.iter().map(|info| plugin_card(info, state, handle, cx)))
            .children(
                state
                    .failed_plugins()
                    .iter()
                    .map(|failure| failed_card(failure, state, handle, cx)),
            ),
        Load::Failed(error) => {
            page.child(error_view::alert("plugins", None, error, None, handle, cx))
        }
        Load::Idle | Load::Loading => page.child(Caption::new(tr(cx, keys::PLUGINS_LOADING))),
    };
    page.child(install_card(state, handle, inputs, cx))
        .child(token_card(state, handle, inputs, cx))
}

fn labeled_switch(
    selector: String,
    switch: Switch,
    label: SharedString,
    cx: &App,
) -> impl IntoElement {
    row().gap_2().child(tagged(selector, switch)).child(
        div()
            .text_size(cx.theme().text_size(TextSize::Sm))
            .child(label),
    )
}

fn plugin_card(
    info: &PluginInfo,
    state: &AppState,
    handle: &Entity<AppState>,
    cx: &App,
) -> AnyElement {
    let id = info.manifest.id.clone();
    let tag = state.language().tag();
    let bundled = info.source == PluginSource::Bundled;
    let busy = state.is_busy(Op::PluginChange(crate::state::key_of(&id)));
    let mut title = row()
        .gap_2()
        .child(figure(state.plugin_name(info), TextSize::Lg, cx))
        .child(Caption::new(tr_args(
            cx,
            keys::PLUGIN_VERSION_SHORT,
            &[("version", &info.manifest.version)],
        )));
    if bundled {
        title = title.child(Badge::new(tr(cx, keys::PLUGIN_BUILT_IN)).tone(Tone::Info));
    }
    if !info.enabled {
        title = title.child(Badge::new(tr(cx, keys::PLUGIN_OFF)));
    }
    let (toggle, toggle_id) = (handle.clone(), id.clone());
    let enabled = Switch::new(
        SharedString::from(format!("plugin-enabled-{id}")),
        info.enabled,
    )
    .name(tr(cx, keys::PLUGIN_ENABLED))
    .disabled(busy)
    .on_change(move |on, _, cx| {
        toggle.update(cx, |s, cx| s.set_plugin_enabled(toggle_id.clone(), on, cx))
    });
    let (ov, ov_id) = (handle.clone(), id.clone());
    let on_overview = Switch::new(
        SharedString::from(format!("plugin-overview-{id}")),
        state.shown_on_overview(&id),
    )
    .name(tr(cx, keys::PLUGIN_ON_OVERVIEW))
    .on_change(move |on, _, cx| {
        ov.update(cx, |s, cx| s.set_shown_on_overview(ov_id.clone(), on, cx))
    });
    let remove_id = id.clone();
    let remove_btn = action_btn(
        format!("remove-{id}"),
        tr(cx, keys::ACTION_REMOVE),
        handle,
        move |s, cx| s.request_remove_plugin(remove_id.clone(), cx),
    )
    .variant(ButtonVariant::Ghost)
    .size(ControlSize::Sm)
    .disabled(bundled || busy);
    let wrap = div().id(SharedString::from(format!("remove-wrap-{id}")));
    let remove = if bundled {
        wrap.tooltip(Tooltip::text(tr(cx, keys::PLUGIN_BUILT_IN_REMOVE)))
            .child(remove_btn)
    } else {
        wrap.child(remove_btn)
    };
    let run_id = id.clone();
    let run = action_btn(
        format!("run-{id}"),
        tr(cx, keys::PLUGIN_OPEN),
        handle,
        move |s, cx| s.open_run_form(run_id.clone(), cx),
    )
    .primary()
    .size(ControlSize::Sm)
    .icon(IconName::Rocket)
    .disabled(!info.enabled);
    tagged(
        plugin_selector(&id),
        Card::new()
            .child(title)
            .children(
                info.manifest
                    .description
                    .get(tag)
                    .map(|d| Caption::new(d.to_owned())),
            )
            .child(
                wrap_row()
                    .gap_3()
                    .child(tagged(run_selector(&id), run))
                    .child(labeled_switch(
                        enable_selector(&id),
                        enabled,
                        tr(cx, keys::PLUGIN_ENABLED),
                        cx,
                    ))
                    .child(labeled_switch(
                        overview_selector(&id),
                        on_overview,
                        tr(cx, keys::PLUGIN_ON_OVERVIEW),
                        cx,
                    ))
                    .child(tagged(remove_selector(&id), remove)),
            ),
    )
    .w_full()
    .into_any_element()
}

/// A folder of the plugins directory that holds no plugin this version can load: why, a way to
/// read it again once fixed, and a way to delete it.
fn failed_card(
    failure: &PluginFailure,
    state: &AppState,
    handle: &Entity<AppState>,
    cx: &App,
) -> AnyElement {
    let folder = failure.folder.clone();
    let explained = errors::explain(&failure.error, false, cx);
    let title = row()
        .gap_2()
        .child(figure(folder.clone(), TextSize::Lg, cx))
        .child(Badge::new(tr(cx, keys::PLUGIN_UNLOADABLE)).tone(Tone::Danger));
    let remove_folder = folder.clone();
    tagged(
        failed_selector(&folder),
        Card::new()
            .child(title)
            .child(InlineMessage::new(Severity::Danger, explained.message))
            .children(explained.detail.map(Caption::new))
            .child(
                wrap_row()
                    .gap_3()
                    .child(tagged(
                        check_failed_selector(&folder),
                        action_btn(
                            format!("check-failed-{folder}"),
                            tr(cx, keys::ACTION_CHECK_AGAIN),
                            handle,
                            AppState::refresh_plugins,
                        )
                        .size(ControlSize::Sm)
                        .icon(IconName::RefreshCw),
                    ))
                    .child(tagged(
                        remove_failed_selector(&folder),
                        action_btn(
                            format!("remove-failed-{folder}"),
                            tr(cx, keys::ACTION_REMOVE),
                            handle,
                            move |s, cx| s.request_remove_failed_plugin(remove_folder.clone(), cx),
                        )
                        .variant(ButtonVariant::Ghost)
                        .size(ControlSize::Sm)
                        .disabled(state.is_busy(failed_op(&folder))),
                    )),
            ),
    )
    .w_full()
    .into_any_element()
}

fn install_card(
    state: &AppState,
    handle: &Entity<AppState>,
    inputs: &Inputs,
    cx: &App,
) -> AnyElement {
    let (check, source) = (handle.clone(), inputs.plugin_source.clone());
    Card::new()
        .header(
            CardHeader::new(tr(cx, keys::PLUGIN_INSTALL_TITLE))
                .description(tr(cx, keys::PLUGIN_INSTALL_HINT))
                .action(tagged(
                    COMMUNITY_LINK,
                    Button::new(COMMUNITY_LINK, tr(cx, keys::PLUGIN_COMMUNITY))
                        .variant(ButtonVariant::Ghost)
                        .size(ControlSize::Sm)
                        .icon(IconName::ExternalLink)
                        .on_click(|_, _, cx| cx.open_url(COMMUNITY_PLUGINS_PAGE)),
                )),
        )
        .child(
            div()
                .flex()
                .items_end()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w(cx.theme().label_width())
                        .child(Input::new(&inputs.plugin_source)),
                )
                .child(tagged(
                    INSTALL_CHECK,
                    Button::new(INSTALL_CHECK, tr(cx, keys::PLUGIN_CHECK))
                        .loading(state.is_busy(Op::InspectPlugin))
                        .on_click(move |_, _, cx| {
                            let text = source.read(cx).text().to_owned();
                            check.update(cx, |s, cx| s.inspect_plugin(text, cx))
                        }),
                )),
        )
        .w_full()
        .into_any_element()
}

fn token_card(
    state: &AppState,
    handle: &Entity<AppState>,
    inputs: &Inputs,
    cx: &App,
) -> AnyElement {
    let stored = state.hf_token().ready().copied();
    let status = match state.hf_token() {
        Load::Ready(true) => Badge::new(tr(cx, keys::HF_TOKEN_STORED)).tone(Tone::Success),
        Load::Ready(false) => Badge::new(tr(cx, keys::HF_TOKEN_NONE)),
        Load::Failed(_) => Badge::new(tr(cx, keys::HF_TOKEN_UNKNOWN)).tone(Tone::Warning),
        _ => Badge::new(tr(cx, keys::SUMMARY_UNKNOWN)),
    };
    let (save, field) = (handle.clone(), inputs.hf_token.clone());
    let busy = state.is_busy(Op::Secret);
    let mut controls = div()
        .flex()
        .flex_wrap()
        .items_end()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w(cx.theme().label_width())
                .child(Input::new(&inputs.hf_token)),
        )
        .child(tagged(
            "hf-token-save",
            Button::new("hf-token-save", tr(cx, keys::ACTION_SAVE))
                .loading(busy)
                .disabled(busy)
                .on_click(move |_, _, cx| {
                    // The value goes straight from the masked field to the vault; the field is
                    // cleared and the app keeps nothing.
                    let value = field.read(cx).text().to_owned();
                    field.update(cx, |input, cx| input.set_text(String::new(), cx));
                    save.update(cx, |s, cx| s.save_hf_token(value, cx))
                }),
        ));
    if stored == Some(true) {
        controls = controls.child(tagged(
            "hf-token-delete",
            action_btn(
                "hf-token-delete",
                tr(cx, keys::ACTION_DELETE),
                handle,
                AppState::delete_hf_token,
            )
            .variant(ButtonVariant::Ghost),
        ));
    }
    tagged(
        "hf-token",
        Card::new()
            .header(
                CardHeader::new(tr(cx, keys::HF_TOKEN_TITLE))
                    .description(tr(cx, keys::HF_TOKEN_HINT))
                    .action(status),
            )
            .child(controls),
    )
    .w_full()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::COMMUNITY_PLUGINS_PAGE;

    #[test]
    fn the_community_link_opens_a_file_of_this_repository() {
        let file = COMMUNITY_PLUGINS_PAGE
            .strip_prefix(concat!(env!("CARGO_PKG_REPOSITORY"), "/blob/main/"))
            .expect("a file on main of this repository");
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(file);
        assert!(path.is_file(), "{} is missing", path.display());
    }
}
