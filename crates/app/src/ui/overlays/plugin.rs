//! Installing a plugin (check first, then confirm with the manifest summary, what it
//! receives, and that its script runs on the user's paid runtime) and removing one.

use colab_playground_core::plugins::{Capability, InputKind, PluginOrigin};
use ely_gpui_component::{
    buttons::ButtonVariant,
    feedback::InlineMessage,
    primitives::Severity,
    theme::{ActiveTheme, TextSize},
    typography::{Caption, Paragraph},
};
use gpui::{AnyElement, App, Entity, IntoElement, ParentElement, SharedString, Styled, div};

use crate::{
    format,
    i18n::{keys, tr, tr_args},
    state::{AppState, InstallPrompt, RemovePrompt},
    ui::{
        error_view,
        parts::{Layer, action_btn, busy_line, col, dialog_action, figure},
    },
};

pub const INSTALL_CONFIRM: &str = "plugin-install-confirm";
pub const REMOVE_CONFIRM: &str = "plugin-remove-confirm";

fn fact(label: SharedString, value: SharedString, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .flex()
        .gap_3()
        .text_size(theme.text_size(TextSize::Sm))
        .child(
            div()
                .w(theme.label_width())
                .flex_none()
                .text_color(theme.colors.fg_muted)
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(value))
}

pub(super) fn install(
    prompt: &InstallPrompt,
    state: &AppState,
    handle: &Entity<AppState>,
    cx: &App,
) -> AnyElement {
    let dialog =
        Layer::Overlay.dialog("plugin-install", tr(cx, keys::PLUGIN_INSTALL_TITLE), handle);
    let cancel = Layer::Overlay.cancel_action(tr(cx, keys::ACTION_CANCEL), handle);
    match prompt {
        // Closing stops the check, and a Git source would be fetched all over again: a click
        // outside, easily made by accident, does not close it. Cancel and Escape still do.
        InstallPrompt::Checking => dialog
            .held()
            .child(busy_line("plugin-checking", tr(cx, keys::PLUGIN_CHECKING)))
            .action(cancel)
            .into_any_element(),
        InstallPrompt::Failed(error) => dialog
            .child(error_view::alert(
                "plugin-install",
                None,
                error,
                None,
                handle,
                cx,
            ))
            .action(cancel)
            .into_any_element(),
        InstallPrompt::Preview(preview) => {
            let tag = state.language().tag();
            let manifest = &preview.manifest;
            let name = manifest.name.get(tag).unwrap_or(&manifest.id).to_owned();
            let origin = match &preview.origin {
                PluginOrigin::Folder { path } => path.clone(),
                PluginOrigin::Git { url } => url.clone(),
            };
            let inputs: Vec<String> = manifest
                .inputs
                .iter()
                .map(|input| {
                    let label = input.label.get(tag).unwrap_or(&input.id).to_owned();
                    if input.kind == InputKind::Secret {
                        tr_args(cx, keys::PLUGIN_INPUT_SECRET, &[("name", &label)]).to_string()
                    } else {
                        label
                    }
                })
                .collect();
            let needs: Vec<String> = manifest
                .needs
                .iter()
                .map(|need| match need {
                    Capability::HfToken => tr(cx, keys::PLUGIN_NEEDS_HF_TOKEN).to_string(),
                    Capability::Drive => tr(cx, keys::PLUGIN_NEEDS_DRIVE).to_string(),
                })
                .collect();
            let ports: Vec<String> = manifest
                .endpoints
                .iter()
                .map(|endpoint| endpoint.label.get(tag).unwrap_or(&endpoint.id).to_owned())
                .collect();
            let facts = col()
                .gap_1p5()
                .child(figure(name, TextSize::Lg, cx))
                .children(
                    manifest
                        .description
                        .get(tag)
                        .map(|d| Caption::new(d.to_owned())),
                )
                .child(fact(
                    tr(cx, keys::PLUGIN_VERSION),
                    manifest.version.clone().into(),
                    cx,
                ))
                .child(fact(tr(cx, keys::PLUGIN_FROM), origin.into(), cx))
                .child(fact(
                    tr(cx, keys::PLUGIN_SCRIPT),
                    tr_args(
                        cx,
                        keys::PLUGIN_SCRIPT_VALUE,
                        &[
                            ("file", &manifest.run.script),
                            ("size", &format::bytes(cx, preview.script_bytes)),
                        ],
                    ),
                    cx,
                ))
                .children((!inputs.is_empty()).then(|| {
                    fact(
                        tr(cx, keys::PLUGIN_ASKS),
                        format::list(cx, &inputs).into(),
                        cx,
                    )
                }))
                .child(fact(
                    tr(cx, keys::PLUGIN_RECEIVES),
                    if needs.is_empty() {
                        tr(cx, keys::PLUGIN_RECEIVES_NOTHING)
                    } else {
                        format::list(cx, &needs).into()
                    },
                    cx,
                ))
                .children((!ports.is_empty()).then(|| {
                    fact(
                        tr(cx, keys::PLUGIN_OFFERS),
                        format::list(cx, &ports).into(),
                        cx,
                    )
                }));
            dialog
                .child(facts)
                .child(InlineMessage::new(
                    Severity::Warning,
                    tr(cx, keys::PLUGIN_RUNS_ON_RUNTIME),
                ))
                .children(preview.replaces_version.as_ref().map(|version| {
                    InlineMessage::new(
                        Severity::Info,
                        tr_args(cx, keys::PLUGIN_REPLACES, &[("version", version)]),
                    )
                }))
                .action(cancel)
                .action(dialog_action(
                    INSTALL_CONFIRM,
                    action_btn(
                        INSTALL_CONFIRM,
                        tr(cx, keys::PLUGIN_INSTALL_ACTION),
                        handle,
                        AppState::confirm_install,
                    )
                    .primary(),
                ))
                .into_any_element()
        }
    }
}

pub(super) fn remove(prompt: &RemovePrompt, handle: &Entity<AppState>, cx: &App) -> AnyElement {
    Layer::Overlay
        .dialog(
            "plugin-remove",
            tr_args(cx, keys::PLUGIN_REMOVE_TITLE, &[("name", &prompt.name)]),
            handle,
        )
        .child(Paragraph::new(tr(cx, keys::PLUGIN_REMOVE_BODY)))
        .children(
            prompt
                .error
                .as_ref()
                .map(|e| error_view::alert("plugin-remove", None, e, None, handle, cx)),
        )
        .action(Layer::Overlay.cancel_action(tr(cx, keys::ACTION_CANCEL), handle))
        .action(dialog_action(
            REMOVE_CONFIRM,
            action_btn(
                REMOVE_CONFIRM,
                tr(cx, keys::ACTION_REMOVE),
                handle,
                AppState::confirm_remove_plugin,
            )
            .variant(ButtonVariant::Danger),
        ))
        .into_any_element()
}
