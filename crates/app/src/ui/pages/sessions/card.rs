//! One runtime: what it is, what it costs, when it stops, its forwards, and the actions it
//! allows. Stop works for every runtime on every account. Extend, cancelling auto-stop and
//! forwarding need the owning account to be active (the card offers to switch instead) and a
//! named runtime (runtimes opened elsewhere show them disabled with the reason).

use std::time::SystemTime;

use colab_playground_core::{
    accounts::RuntimeMetrics,
    backend::Runtime,
    guard::{Concern, Limit},
    tunnel::{TunnelInfo, TunnelState},
};
use ely_gpui_component::{
    buttons::{ButtonVariant, CopyButton, IconButton},
    data_display::{Badge, Tone},
    feedback::{Alert, InlineMessage},
    layout::Card,
    primitives::{IconName, Severity, Tooltip},
    theme::{ActiveTheme, ControlSize, TextSize},
    typography::Caption,
};
use gpui::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div,
};

use crate::{
    errors, format,
    i18n::{keys, tr, tr_args},
    state::{AppState, Op, key_of, local_url, runtime_label},
    ui::{
        parts::{action_btn, captioned, col, figure, on_state, wrap_row},
        tagged,
    },
};

/// Selector around a runtime's card: `runtime <label>`.
pub fn runtime_selector(label: &str) -> String {
    format!("runtime {label}")
}
pub fn stop_selector(label: &str) -> String {
    format!("runtime-stop {label}")
}
pub fn extend_selector(label: &str) -> String {
    format!("runtime-extend {label}")
}
pub fn forward_selector(label: &str) -> String {
    format!("runtime-forward {label}")
}
pub fn cancel_auto_stop_selector(label: &str) -> String {
    format!("runtime-cancel-auto-stop {label}")
}
pub fn set_auto_stop_selector(label: &str) -> String {
    format!("runtime-set-auto-stop {label}")
}
pub fn switch_selector(label: &str) -> String {
    format!("runtime-switch {label}")
}

fn stat(label: SharedString, value: SharedString, cx: &App) -> impl IntoElement {
    captioned(label, figure(value, TextSize::Base, cx))
        .flex_1()
        .min_w(cx.theme().label_width())
        .gap_0p5()
}

pub(super) fn render(
    runtime: &Runtime,
    state: &AppState,
    handle: &Entity<AppState>,
    cx: &App,
) -> AnyElement {
    let label = runtime_label(runtime);
    // Element ids come from this, not the label: two runtimes can share a label (the same
    // name on two accounts, or no name and the same hardware).
    let key = key_of(&runtime.id);
    let now = state.sessions_now();
    let unknown = || tr(cx, keys::SUMMARY_UNKNOWN);
    let tracked = runtime.tracked.as_ref();
    let metrics = runtime.metrics.as_ref();
    let hardware = tracked
        .and_then(|t| format::hardware(cx, t.gpu.as_deref(), t.vram_mib))
        .or_else(|| {
            metrics.and_then(|m| {
                format::hardware(
                    cx,
                    m.gpu_name.as_deref(),
                    m.gpu_total_bytes.and_then(format::bytes_to_mib),
                )
            })
        })
        .unwrap_or_else(|| runtime.hardware.clone().into());
    let location = runtime
        .region
        .as_deref()
        .map_or_else(unknown, |r| format::location(cx, r));
    let started = tracked
        .map(|t| t.spend.started_at)
        .or_else(|| runtime.cli_session.as_ref().and_then(|s| s.created_at));
    let uptime = match (started, runtime.observed_since, now) {
        (Some(started), _, Some(now)) => {
            format::duration(cx, now.duration_since(started).unwrap_or_default())
        }
        (None, Some(obs), Some(now)) => {
            let text = format::duration(cx, now.duration_since(obs.at).unwrap_or_default());
            if obs.from_appearance {
                format::approx(cx, &text)
            } else {
                format::at_least(cx, &text)
            }
        }
        _ => unknown(),
    };
    let rate = runtime
        .estimated_rate_cu_per_hour
        .map_or_else(unknown, |r| format::approx(cx, &format::cu_rate(cx, r)));
    let spend = match (
        runtime.estimated_spend_cu,
        runtime.observed_since,
        runtime.estimated_rate_cu_per_hour,
        now,
    ) {
        (Some(s), _, _, _) => format::approx(cx, &format::cu(cx, s)),
        (None, Some(obs), Some(r), Some(now)) => {
            match colab_playground_core::usage::estimate_unmanaged_spend(Some(r), Some(obs.at), now)
            {
                Some(min_spend) => format::at_least(cx, &format::approx(cx, &format::cu(cx, min_spend))),
                None => unknown(),
            }
        }
        _ => unknown(),
    };
    let auto_stop = match (runtime.auto_stop_at, now) {
        (Some(at), Some(now)) => tr_args(
            cx,
            keys::RUNTIME_AUTO_STOP_IN,
            &[(
                "time",
                &format::duration(cx, at.duration_since(now).unwrap_or_default()),
            )],
        ),
        (Some(_), None) => unknown(),
        (None, _) if runtime.managed => tr(cx, keys::RUNTIME_AUTO_STOP_OFF),
        (None, _) => tr(cx, keys::RUNTIME_AUTO_STOP_NONE),
    };
    let stopping = state.is_stopping(&runtime.id);
    let mut badges = div().flex().flex_wrap().gap_1p5();
    if !runtime.managed {
        badges = badges.child(Badge::new(tr(cx, keys::RUNTIME_UNMANAGED)).tone(Tone::Warning));
    }
    if runtime.high_mem {
        badges = badges.child(Badge::new(tr(cx, keys::RUNTIME_HIGH_MEM)));
    }
    if tracked.is_some_and(|t| t.drive_connected_at.is_some()) {
        badges = badges.child(tagged(
            format!("runtime-drive {label}"),
            div()
                .id(SharedString::from(format!("drive-{key}")))
                .tooltip(Tooltip::text(tr(cx, keys::RUNTIME_DRIVE_HINT)))
                .child(Badge::new(tr(cx, keys::RUNTIME_DRIVE)).tone(Tone::Info)),
        ));
    }
    if stopping {
        badges = badges.child(Badge::new(tr(cx, keys::RUNTIME_STOPPING)).tone(Tone::Info));
    }
    let header = wrap_row()
        .gap_2()
        .child(figure(label.clone(), TextSize::Lg, cx))
        .child(badges);
    let stats = div()
        .flex()
        .flex_wrap()
        .gap_4()
        .child(stat(tr(cx, keys::RUNTIME_HARDWARE), hardware, cx))
        .child(stat(tr(cx, keys::RUNTIME_LOCATION), location, cx))
        .child(stat(tr(cx, keys::RUNTIME_UPTIME), uptime, cx))
        .child(stat(tr(cx, keys::RUNTIME_RATE), rate, cx))
        .child(stat(tr(cx, keys::RUNTIME_SPEND), spend, cx))
        .child(stat(tr(cx, keys::RUNTIME_AUTO_STOP), auto_stop, cx));
    let mut card = Card::new().child(header).child(stats);
    if let Some(row) = metrics.and_then(|m| metrics_row(m, &label, now, cx)) {
        card = card.child(row);
    }
    if !runtime.managed {
        card = card.child(Caption::new(tr(cx, keys::RUNTIME_UNMANAGED_HINT)));
    }
    let armed = tracked
        .and_then(|t| t.watchdog.as_ref())
        .and_then(|w| w.enforced_deadline())
        .is_some();
    if runtime.auto_stop_at.is_some() && !armed {
        // The time comes from the app-side limit alone; the quit prompt says the same.
        card = card.child(tagged(
            format!("auto-stop-app-only {label}"),
            InlineMessage::new(Severity::Warning, tr(cx, keys::RUNTIME_AUTO_STOP_APP_ONLY)),
        ));
    }
    if let Some(error) = state.guard_stop_failure(&runtime.id) {
        let target = runtime.id.clone();
        card = card.child(tagged(
            format!("guard-stop-failed {label}"),
            Alert::new(
                SharedString::from(format!("guard-stop-failed-{key}")),
                Severity::Danger,
                tr(cx, keys::GUARD_STILL_BILLING),
            )
            .body(errors::explain(error, false, cx).message)
            .action(
                action_btn(
                    format!("guard-retry-{key}"),
                    tr(cx, keys::STOP_ACTION),
                    handle,
                    move |s, cx| s.request_stop(target.clone(), cx),
                )
                .size(ControlSize::Sm),
            ),
        ));
    }
    let warnings = state.guard_warnings(&runtime.id);
    if !warnings.is_empty() {
        let near_auto_stop = warnings.iter().any(|c| {
            matches!(
                c,
                Concern::Limit {
                    limit: Limit::Runtime,
                    ..
                }
            )
        });
        let unknown_only = warnings
            .iter()
            .all(|c| matches!(c, Concern::UsageUnknown { .. }));
        let mut message = col().gap_1().child(InlineMessage::new(
            if unknown_only {
                Severity::Info
            } else {
                Severity::Warning
            },
            tr_args(
                cx,
                keys::GUARD_WARN_LINE,
                &[("what", &format::concerns(cx, warnings))],
            ),
        ));
        if near_auto_stop
            && runtime.on_active_account
            && let Some(by) = state.rearm_duration()
        {
            let target = runtime.id.clone();
            message = message.child(
                div().child(
                    action_btn(
                        format!("guard-extend-{key}"),
                        tr_args(
                            cx,
                            keys::RUNTIME_EXTEND_BY,
                            &[("time", &format::duration(cx, by))],
                        ),
                        handle,
                        move |s, cx| s.extend_session(target.clone(), cx),
                    )
                    .size(ControlSize::Sm),
                ),
            );
        }
        card = card.child(tagged(format!("guard-warning {label}"), message));
    }
    let tunnels = state.tunnels_for(&runtime.id);
    if !tunnels.is_empty() {
        card = card.child(
            col()
                .gap_1()
                .child(Caption::new(tr(cx, keys::RUNTIME_FORWARDS)))
                .children(tunnels.into_iter().map(|t| forward_row(t, handle, cx))),
        );
    }
    card = card.child(actions(runtime, &label, stopping, state, handle, cx));
    tagged(runtime_selector(&label), card)
        .w_full()
        .into_any_element()
}

fn metrics_row(
    metrics: &RuntimeMetrics,
    label: &str,
    now: Option<SystemTime>,
    cx: &App,
) -> Option<AnyElement> {
    let mut items: Vec<SharedString> = Vec::new();
    if let (Some(used), Some(total)) = (metrics.gpu_used_bytes, metrics.gpu_total_bytes) {
        let used = format::memory_gib(cx, used);
        let total = format::memory_gib(cx, total);
        let text = match metrics.gpu_utilization_pct {
            Some(util) => tr_args(
                cx,
                keys::RUNTIME_METRIC_GPU_UTIL,
                &[
                    ("used", &used),
                    ("total", &total),
                    ("util", &util.to_string()),
                ],
            ),
            None => tr_args(
                cx,
                keys::RUNTIME_METRIC_GPU,
                &[("used", &used), ("total", &total)],
            ),
        };
        items.push(text);
    }
    if let (Some(used), Some(total)) = (metrics.ram_used_bytes, metrics.ram_total_bytes) {
        let used = format::memory_gib(cx, used);
        let total = format::memory_gib(cx, total);
        items.push(tr_args(
            cx,
            keys::RUNTIME_METRIC_RAM,
            &[("used", &used), ("total", &total)],
        ));
    }
    if let (Some(last), Some(now)) = (metrics.last_activity, now) {
        let idle = format::duration(cx, now.duration_since(last).unwrap_or_default());
        items.push(tr_args(cx, keys::RUNTIME_METRIC_IDLE, &[("time", &idle)]));
    }
    if items.is_empty() {
        return None;
    }
    Some(
        tagged(
            format!("runtime-metrics {label}"),
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .children(items.into_iter().map(Caption::new)),
        )
        .into_any_element(),
    )
}

fn actions(
    runtime: &Runtime,
    label: &str,
    stopping: bool,
    state: &AppState,
    handle: &Entity<AppState>,
    cx: &App,
) -> AnyElement {
    let target = runtime.id.clone();
    let key = key_of(&target);
    let stop_target = target.clone();
    let mut row = wrap_row().gap_2().child(tagged(
        stop_selector(label),
        action_btn(
            format!("stop-{key}"),
            tr(cx, keys::STOP_ACTION),
            handle,
            move |s, cx| s.request_stop(stop_target.clone(), cx),
        )
        .variant(ButtonVariant::Danger)
        .icon(IconName::Square)
        .size(ControlSize::Sm)
        .loading(stopping)
        .disabled(stopping),
    ));
    if !runtime.on_active_account {
        let account = runtime.id.account.clone();
        return row
            .child(tagged(
                switch_selector(label),
                action_btn(
                    format!("switch-{key}"),
                    tr(cx, keys::RUNTIME_SWITCH),
                    handle,
                    move |s, cx| s.request_switch(account.clone(), cx),
                )
                .size(ControlSize::Sm)
                .icon(IconName::Link),
            ))
            .child(Caption::new(tr(cx, keys::RUNTIME_SWITCH_HINT)))
            .into_any_element();
    }
    let named = runtime.id.name.is_some();
    // Actions that cannot apply are left out; only forwarding stays visible (disabled, with
    // the reason) on runtimes this app cannot address by name.
    if named && runtime.auto_stop_at.is_some() {
        if let Some(by) = state.rearm_duration() {
            let t = target.clone();
            row = row.child(tagged(
                extend_selector(label),
                action_btn(
                    format!("extend-{key}"),
                    tr_args(
                        cx,
                        keys::RUNTIME_EXTEND_BY,
                        &[("time", &format::duration(cx, by))],
                    ),
                    handle,
                    move |s, cx| s.extend_session(t.clone(), cx),
                )
                .size(ControlSize::Sm)
                .loading(state.is_busy(Op::Extend(key_of(&target)))),
            ));
        }
        let t = target.clone();
        row = row.child(tagged(
            cancel_auto_stop_selector(label),
            action_btn(
                format!("cancel-auto-stop-{key}"),
                tr(cx, keys::RUNTIME_CANCEL_AUTO_STOP),
                handle,
                move |s, cx| s.request_cancel_auto_stop(t.clone(), cx),
            )
            .variant(ButtonVariant::Ghost)
            .size(ControlSize::Sm),
        ));
    } else if named
        && runtime.managed
        && let Some(by) = state.rearm_duration()
    {
        let t = target.clone();
        row = row.child(tagged(
            set_auto_stop_selector(label),
            action_btn(
                format!("set-auto-stop-{key}"),
                tr_args(
                    cx,
                    keys::RUNTIME_SET_AUTO_STOP,
                    &[("time", &format::duration(cx, by))],
                ),
                handle,
                move |s, cx| s.set_auto_stop(t.clone(), cx),
            )
            .size(ControlSize::Sm)
            .loading(state.is_busy(Op::Extend(key_of(&target)))),
        ));
    }
    let forward = action_btn(
        format!("forward-{key}"),
        tr(cx, keys::FORWARD_TITLE),
        handle,
        move |s, cx| s.open_forward_dialog(target.clone(), cx),
    )
    .variant(ButtonVariant::Ghost)
    .icon(IconName::Link)
    .size(ControlSize::Sm);
    let forward: AnyElement = if named {
        forward.into_any_element()
    } else {
        div()
            .id(SharedString::from(format!("forward-wrap-{key}")))
            .tooltip(Tooltip::text(tr(cx, keys::RUNTIME_UNNAMED_REASON)))
            .child(forward.disabled(true))
            .into_any_element()
    };
    row.child(tagged(forward_selector(label), forward))
        .into_any_element()
}

/// One forward: state, address (copy, open) and close.
pub fn forward_row(tunnel: &TunnelInfo, handle: &Entity<AppState>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let url = local_url(&tunnel.spec);
    let (text, tone) = match &tunnel.state {
        TunnelState::Starting => (tr(cx, keys::TUNNEL_STARTING), Tone::Info),
        TunnelState::Up => match tunnel.healthy {
            Some(false) => (tr(cx, keys::TUNNEL_UP_UNHEALTHY), Tone::Warning),
            _ => (tr(cx, keys::TUNNEL_UP), Tone::Success),
        },
        TunnelState::Reconnecting { attempt, .. } => (
            tr_args(
                cx,
                keys::TUNNEL_RECONNECTING,
                &[("n", &attempt.to_string())],
            ),
            Tone::Warning,
        ),
        TunnelState::Failed { .. } => (tr(cx, keys::TUNNEL_FAILED), Tone::Danger),
        TunnelState::Stopped => (tr(cx, keys::TUNNEL_STOPPED), Tone::Neutral),
    };
    let id = tunnel.id;
    let open_url = url.clone();
    let terminal = tunnel.state.is_terminal();
    let mut row = wrap_row()
        .gap_2()
        .text_size(theme.text_size(TextSize::Sm))
        .child(Badge::new(text).tone(tone))
        .child(
            div()
                .font_family(theme.mono_family.clone())
                .child(format!("{url} → {}", tunnel.spec.remote_port)),
        );
    if !terminal {
        row = row
            .child(CopyButton::new(
                SharedString::from(format!("copy-tunnel-{}", id.0)),
                url.clone(),
            ))
            .child(
                IconButton::new(
                    SharedString::from(format!("open-tunnel-{}", id.0)),
                    IconName::ExternalLink,
                )
                .tooltip(tr(cx, keys::ACTION_OPEN_BROWSER))
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| cx.open_url(&open_url)),
            );
    }
    if let TunnelState::Failed { error } = &tunnel.state {
        row = row.child(Caption::new(errors::explain(error, false, cx).message));
    }
    row.child(tagged(
        format!("tunnel-close {}", tunnel.spec.local_port),
        IconButton::new(
            SharedString::from(format!("close-tunnel-{}", id.0)),
            IconName::X,
        )
        .tooltip(tr(
            cx,
            if terminal {
                keys::ACTION_DISMISS
            } else {
                keys::FORWARD_CLOSE
            },
        ))
        .variant(ButtonVariant::Ghost)
        .on_click(on_state(handle, move |s, cx| {
            if terminal {
                s.dismiss_forward(id, cx)
            } else {
                s.close_forward(id, cx)
            }
        })),
    ))
    .into_any_element()
}
