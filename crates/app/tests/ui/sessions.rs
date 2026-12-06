//! Sessions over the headless mock: provisioning (retry to an 80 GB A100, not entitled,
//! session limit, cancel), stopping any runtime on any account, forwards, the cost guard and
//! quitting with runtimes still billing.

use std::time::{Duration, SystemTime};

use colab_playground::{
    format,
    i18n::{self, Language, keys},
    route::Route,
    state::{AppState, EndReason, Op, Overlay, ProvisionPhase, ProvisionProgress},
    ui::{
        overlays::{
            CANCEL_AUTO_STOP_CONFIRM, FORWARD_BODY, FORWARD_SUBMIT, NEW_SESSION_FORM,
            NEW_SESSION_LIMIT, NEW_SESSION_START, QUIT_STOP_ALL, RESERVED_NOTE, STOP_CONFIRM,
        },
        pages::sessions::{
            ENDED_SELECTOR, NEW_SESSION_SELECTOR, PROVISIONING_SELECTOR, cancel_auto_stop_selector,
            extend_selector, forward_selector, set_auto_stop_selector, start_cancel_selector,
            start_dismiss_selector, start_selector, start_show_selector, stop_selector,
        },
        progress,
        provision_form::{field_selector, rate_selector},
    },
};
use colab_playground_core::{
    CancelToken, Error, ErrorKind,
    backend::{Backend, Runtime},
    guard::{Concern, Limit},
    mock::{MockAccount, MockRuntime, MockScenario, mock_rate},
    provision::{ProvisionEvent, ProvisionOutcome, ProvisionSpec},
    sessions::Accelerator,
    tunnel::TunnelState,
    usage::published_rate,
};
use gpui::{
    Context, IntoElement, ParentElement, Render, Styled, TestAppContext, Window, div, point, px,
    size,
};

use crate::support::{Options, TestApp, click_at, mount};

fn phase(app: &mut TestApp<'_>) -> Option<ProvisionPhase> {
    app.read(|s, _| s.new_session().map(|ns| ns.phase.clone()))
}

fn events(app: &mut TestApp<'_>) -> Vec<ProvisionEvent> {
    app.read(|s, _| {
        s.new_session()
            .map(|ns| ns.progress.events.clone())
            .unwrap_or_default()
    })
}

fn ready_outcome(app: &mut TestApp<'_>) -> ProvisionOutcome {
    match phase(app) {
        Some(ProvisionPhase::Ready(outcome)) => outcome,
        other => panic!("expected ready runtime, got {other:?}"),
    }
}

fn failed_error(app: &mut TestApp<'_>) -> Error {
    match phase(app) {
        Some(ProvisionPhase::Failed(error)) => error,
        other => panic!("expected failure, got {other:?}"),
    }
}

fn runtime_by_name(app: &mut TestApp<'_>, name: &str) -> Option<Runtime> {
    app.read(|s, _| {
        s.runtimes()
            .ready()?
            .runtimes
            .iter()
            .find(|r| r.id.name.as_deref() == Some(name))
            .cloned()
    })
}

fn ended_reason(app: &mut TestApp<'_>, label: &str) -> Option<EndReason> {
    app.read(|s, _| {
        s.ended()
            .iter()
            .find(|e| e.label == label)
            .map(|e| e.reason.clone())
    })
}

fn edit_spec(app: &mut TestApp<'_>, edit: impl FnOnce(&mut ProvisionSpec)) {
    app.update(|s, cx| s.edit_new_session(edit, cx));
}

fn provision(app: &mut TestApp<'_>, edit: impl FnOnce(&mut ProvisionSpec)) {
    app.go(Route::Sessions);
    app.click(NEW_SESSION_SELECTOR);
    assert!(matches!(app.overlay(), Some(Overlay::NewSession)));
    let spec = app
        .read(|s, _| s.new_session().map(|ns| ns.spec.clone()))
        .expect("form open");
    assert!(!spec.name.is_empty());
    assert_eq!(
        spec.max_attempts,
        app.read(|s, _| s.defaults().max_attempts)
    );
    edit_spec(app, edit);
    app.click(NEW_SESSION_START);
}

fn open_new_session(app: &mut TestApp<'_>) {
    app.go(Route::Sessions);
    app.click(NEW_SESSION_SELECTOR);
    assert!(app.shown(NEW_SESSION_FORM));
}

fn h100_refused() -> Options {
    Options::scenario(MockScenario::single()).fail(|f| f.not_entitled = vec![Accelerator::H100])
}

fn no_answer_for_a100() -> Options {
    Options::scenario(MockScenario::single()).fail(|f| f.allocation_hangs = vec![Accelerator::A100])
}

fn no_free_g4(requests: u32) -> Options {
    Options::scenario(MockScenario::single()).fail(|f| {
        f.unavailable = vec![Accelerator::G4];
        f.unavailable_requests = requests;
    })
}

fn starting(state: &AppState) -> Vec<(String, ProvisionPhase)> {
    state
        .starts()
        .iter()
        .map(|s| (s.session.spec.name.clone(), s.session.phase.clone()))
        .collect()
}

fn watchdog_armed(app: &mut TestApp<'_>, name: &str) -> Option<bool> {
    runtime_by_name(app, name)?
        .tracked?
        .watchdog
        .map(|w| w.armed)
}

/// Time until `name`'s auto-stop, on the mock's clock.
fn time_left(app: &mut TestApp<'_>, name: &str) -> Option<Duration> {
    let now = Backend::now(&app.mock);
    runtime_by_name(app, name)?
        .auto_stop_at?
        .duration_since(now)
        .ok()
}

fn assert_close(actual: Duration, expected: Duration, what: &str) {
    assert!(
        actual.abs_diff(expected) <= Duration::from_secs(60),
        "{what}: {actual:?}, expected about {expected:?}"
    );
}

fn cancel_auto_stop_ui(app: &mut TestApp<'_>, name: &str) {
    app.click(&cancel_auto_stop_selector(name));
    app.click(CANCEL_AUTO_STOP_CONFIRM);
}

fn form_scroll(app: &mut TestApp<'_>) -> gpui::ScrollHandle {
    app.read(|s, _| s.new_session().map(|ns| ns.scroll.clone()))
        .expect("form open")
}

fn wheel(app: &mut TestApp<'_>, over: gpui::Bounds<gpui::Pixels>, dy: f32) {
    app.cx.simulate_event(gpui::ScrollEvent {
        position: over.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(dy))),
        modifiers: gpui::Modifiers::none(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    app.settle();
}

fn name_field(app: &mut TestApp<'_>) -> String {
    app.read_root(|r, cx| r.inputs().session_name.read(cx).text().to_owned())
}

fn pick_hardware(app: &mut TestApp<'_>, accelerator: Accelerator) {
    let index = Accelerator::ALL
        .iter()
        .position(|a| *a == accelerator)
        .expect("known accelerator");
    app.pick_option(
        &field_selector("accelerator"),
        index,
        Accelerator::ALL.len(),
    );
    assert_eq!(
        app.read(|s, _| s.new_session().map(|ns| ns.spec.accelerator)),
        Some(accelerator)
    );
}

#[gpui::test]
fn a_40_gb_a100_is_given_back_and_the_retry_gets_80_gb(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    provision(&mut app, |spec| {
        spec.accelerator = Accelerator::A100;
        spec.min_vram_mib = Some(70 * 1024);
        spec.max_attempts = 3;
    });
    let outcome = ready_outcome(&mut app);
    assert_eq!(outcome.hardware.vram_mib, Some(81_920));
    assert_eq!(outcome.attempts, 2);
    let ev = events(&mut app);
    assert!(
        ev.iter().any(|e| matches!(
            e,
            ProvisionEvent::Rejected {
                vram_mib: Some(40_960),
                ..
            }
        )),
        "{ev:?}"
    );
    assert!(
        ev.iter()
            .any(|e| matches!(e, ProvisionEvent::Retrying { .. }))
    );
    assert!(app.shown(progress::PROGRESS_SELECTOR));
    assert_eq!(app.runtime_names(), [outcome.name]);
}

#[gpui::test]
fn an_accelerator_the_account_cannot_use_says_so(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, h100_refused());
    provision(&mut app, |spec| {
        spec.accelerator = Accelerator::H100;
        spec.min_vram_mib = None;
    });
    assert_eq!(failed_error(&mut app).kind, ErrorKind::NotEntitled);
    assert!(app.shown("error-provision"));
    assert!(
        !events(&mut app)
            .iter()
            .any(|e| matches!(e, ProvisionEvent::Retrying { .. }))
    );
    app.click("new-session-change");
    assert_eq!(phase(&mut app), Some(ProvisionPhase::Editing));
}

#[gpui::test]
fn changing_options_after_a_failure_shows_the_form_from_its_top(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, h100_refused());
    app.resize(size(px(880.0), px(560.0)));
    open_new_session(&mut app);
    edit_spec(&mut app, |spec| {
        spec.accelerator = Accelerator::H100;
        spec.min_vram_mib = None;
    });
    let scroll = form_scroll(&mut app);
    scroll.set_offset(point(px(0.0), -scroll.max_offset().y));
    app.settle();
    assert!(scroll.offset().y < px(0.0));
    let form = app.bounds(NEW_SESSION_FORM).expect("form");
    let name = app.bounds("new-session-name").expect("name");
    assert!(name.top() < form.top(), "{name:?} vs {form:?}");

    app.click(NEW_SESSION_START);
    let _ = failed_error(&mut app);
    app.click("new-session-change");
    assert_eq!(phase(&mut app), Some(ProvisionPhase::Editing));
    assert_eq!(form_scroll(&mut app).offset().y, px(0.0));
    let form = app.bounds(NEW_SESSION_FORM).expect("form");
    let name = app.bounds("new-session-name").expect("name");
    assert!(name.top() >= form.top() - px(0.5) && name.bottom() <= form.bottom() + px(0.5));
}

#[gpui::test]
fn the_session_limit_is_explained_before_starting(cx: &mut TestAppContext) {
    // The demo's active account already has two named sessions (the default cap is 2), plus a
    // runtime opened in the browser that does not count.
    let mut app = TestApp::new(cx);
    app.go(Route::Sessions);
    app.click(NEW_SESSION_SELECTOR);
    let limit = app
        .read(|s, _| s.session_limit_reached())
        .expect("limit reached");
    assert_eq!(limit.limit, 2);
    assert_eq!(limit.counted, ["a100-7f3a", "t4-91c2"]);
    assert!(app.shown(NEW_SESSION_LIMIT));
    assert!(!app.shown(NEW_SESSION_START));

    app.click("new-session-open-settings");
    assert_eq!(app.route(), Route::Settings);
    assert!(app.shown(colab_playground::ui::pages::defaults::LIMIT_FOCUS_SELECTOR));
    app.update(|s, cx| s.update_defaults(|d| d.max_concurrent_sessions = 3, cx));
    app.go(Route::Sessions);
    app.click(NEW_SESSION_SELECTOR);
    assert!(app.read(|s, _| s.session_limit_reached().is_none()));
    assert!(app.shown(NEW_SESSION_START));
}

#[gpui::test]
fn the_limit_error_from_core_offers_settings_and_sessions(cx: &mut TestAppContext) {
    // Core still enforces the cap (e.g. when the list was stale): the same explanation shows.
    let mut app = TestApp::new(cx);
    app.go(Route::Sessions);
    app.update(|s, cx| {
        s.open_new_session(cx);
        s.start_provision("extra-1".into(), cx);
    });
    assert_eq!(failed_error(&mut app).kind, ErrorKind::SessionLimitReached);
    assert!(app.shown(NEW_SESSION_LIMIT));
    app.click("new-session-open-sessions");
    assert!(app.overlay().is_none());
    assert_eq!(app.route(), Route::Sessions);
}

#[gpui::test]
fn cancelling_while_a_runtime_exists_leaves_nothing_billing(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    app.go(Route::Sessions);
    app.click(NEW_SESSION_SELECTOR);
    edit_spec(&mut app, |spec| spec.accelerator = Accelerator::A100);
    // Wait 1 is in `create`; wait 2 is the hardware probe with a VM allocated.
    app.cancel_switch.arm(2);
    app.click(NEW_SESSION_START);
    assert_eq!(phase(&mut app), Some(ProvisionPhase::Cancelled));
    let ev = events(&mut app);
    assert!(
        ev.iter()
            .any(|e| matches!(e, ProvisionEvent::Allocating { .. })),
        "{ev:?}"
    );
    assert!(
        ev.iter()
            .any(|e| matches!(e, ProvisionEvent::Releasing { .. })),
        "{ev:?}"
    );
    assert!(app.shown("provision-cancelled"));
    assert!(app.mock_runtimes().is_empty());
    assert!(app.runtime_names().is_empty());
}

#[gpui::test]
fn a_second_runtime_starts_while_the_first_is_still_starting(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    app.go(Route::Sessions);
    app.update_now(|s, cx| {
        s.open_new_session(cx);
        s.edit_new_session(|spec| spec.accelerator = Accelerator::A100, cx);
        s.start_provision("first".into(), cx);
        s.close_overlay(cx);
        s.open_new_session(cx);
        assert_eq!(
            s.new_session().map(|ns| ns.phase.clone()),
            Some(ProvisionPhase::Editing)
        );
        assert!(s.session_limit_reached().is_none());
        s.edit_new_session(|spec| spec.accelerator = Accelerator::T4, cx);
        // Not under the name of the start under way: the CLI would keep one record of the two.
        s.start_provision("first".into(), cx);
        let refused = s.new_session().map(|ns| ns.phase.clone());
        assert!(
            matches!(&refused, Some(ProvisionPhase::Failed(e)) if e.kind == ErrorKind::InvalidInput),
            "{refused:?}"
        );
        assert_eq!(s.starts().len(), 1);
        s.edit_again(cx);
        s.start_provision("second".into(), cx);
        s.close_overlay(cx);
        assert_eq!(
            starting(s),
            [
                ("first".to_owned(), ProvisionPhase::Running),
                ("second".to_owned(), ProvisionPhase::Running)
            ]
        );
        // Each has its own Cancel: cancelling one leaves the other going.
        let first = s.starts()[0].id;
        s.cancel_start(first, cx);
        assert!(s.is_cancelling_start(first));
        assert!(!s.is_cancelling_start(s.starts()[1].id));
    });
    app.draw_now();
    for name in ["first", "second"] {
        assert!(app.shown(&start_selector(name)));
        assert!(app.shown(&start_cancel_selector(name)));
    }

    app.settle();
    assert_eq!(app.runtime_names(), ["second"]);
    assert_eq!(app.mock_runtimes().len(), 1);
    assert!(app.read(|s, _| s.starts().is_empty()));
    assert!(!app.shown(PROVISIONING_SELECTOR));
}

#[gpui::test]
fn a_start_that_fails_while_hidden_says_why_until_it_is_seen(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, h100_refused());
    app.go(Route::Sessions);
    let start_hidden = |app: &mut TestApp<'_>, name: &str| {
        let name = name.to_owned();
        app.update(|s, cx| {
            s.open_new_session(cx);
            s.edit_new_session(
                |spec| {
                    spec.accelerator = Accelerator::H100;
                    spec.min_vram_mib = None;
                },
                cx,
            );
            s.start_provision(name, cx);
            s.close_overlay(cx);
        });
    };
    start_hidden(&mut app, "big");
    assert!(app.shown(&start_selector("big")));
    app.click(&start_show_selector("big"));
    assert_eq!(failed_error(&mut app).kind, ErrorKind::NotEntitled);
    assert!(app.shown("error-provision"));
    app.click("overlay-cancel");
    assert!(app.read(|s, _| s.starts().is_empty()));

    start_hidden(&mut app, "bigger");
    app.click(&start_dismiss_selector("bigger"));
    assert!(app.read(|s, _| s.starts().is_empty()));
    assert!(!app.shown(PROVISIONING_SELECTOR));
}

#[gpui::test]
fn cancelling_a_request_colab_never_answers_ends_it_and_leaves_nothing(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, no_answer_for_a100());
    app.go(Route::Sessions);
    app.click(NEW_SESSION_SELECTOR);
    edit_spec(&mut app, |spec| spec.accelerator = Accelerator::A100);
    // Wait 1 is `colab new` hanging; the mock still allocates an unnamed VM to test orphan cleanup.
    app.cancel_switch.arm(1);
    app.click(NEW_SESSION_START);
    assert_eq!(phase(&mut app), Some(ProvisionPhase::Cancelled));
    assert!(!app.read(|s, _| s.is_provisioning()));
    let ev = events(&mut app);
    assert!(
        ev.iter()
            .any(|e| matches!(e, ProvisionEvent::Reconciling { attempt: 1 })),
        "{ev:?}"
    );
    assert!(
        ev.iter()
            .any(|e| matches!(e, ProvisionEvent::OrphanDetected { released: true, .. })),
        "{ev:?}"
    );
    assert!(
        !ev.iter().any(|e| matches!(
            e,
            ProvisionEvent::AllocationFailed { .. } | ProvisionEvent::Retrying { .. }
        )),
        "{ev:?}"
    );
    assert!(app.shown("provision-cancelled"));
    assert!(app.mock_runtimes().is_empty());
}

#[gpui::test]
fn a_request_colab_never_answers_is_one_of_the_attempts(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, no_answer_for_a100());
    provision(&mut app, |spec| {
        spec.accelerator = Accelerator::A100;
        spec.max_attempts = 3;
    });
    assert_eq!(failed_error(&mut app).kind, ErrorKind::AllocationTimeout);
    assert!(app.shown("error-provision"));
    let ev = events(&mut app);
    assert_eq!(
        ev.iter()
            .filter(|e| matches!(e, ProvisionEvent::Allocating { .. }))
            .count(),
        3,
        "{ev:?}"
    );
    assert!(app.mock_runtimes().is_empty());
}

#[gpui::test]
fn a_start_waits_while_colab_has_no_free_machine(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, no_free_g4(2));
    provision(&mut app, |spec| {
        spec.accelerator = Accelerator::G4;
        spec.max_attempts = 1;
    });
    let _ = ready_outcome(&mut app);
    let ev = events(&mut app);
    let refused: Vec<u32> = ev
        .iter()
        .filter_map(|e| match e {
            ProvisionEvent::WaitingForCapacity { refused, .. } => Some(*refused),
            _ => None,
        })
        .collect();
    assert_eq!(refused, [2], "{ev:?}");
    assert!(
        !ev.iter()
            .any(|e| matches!(e, ProvisionEvent::AllocationFailed { .. })),
        "{ev:?}"
    );
}

#[gpui::test]
fn a_start_without_a_wait_says_colab_has_no_free_machine(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, no_free_g4(u32::MAX));
    provision(&mut app, |spec| {
        spec.accelerator = Accelerator::G4;
        spec.max_wait = Duration::ZERO;
    });
    assert_eq!(
        failed_error(&mut app).kind,
        ErrorKind::AcceleratorUnavailable
    );
    assert!(app.shown("error-provision"));
    assert!(app.mock_runtimes().is_empty());
}

/// Drawn on its own because headless backend calls run to completion before a frame renders.
struct NoAnswerNote {
    progress: ProvisionProgress,
    now: SystemTime,
}

impl Render for NoAnswerNote {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .children(progress::no_answer_note(&self.progress, Some(self.now), cx))
    }
}

#[gpui::test]
fn a_request_colab_leaves_unanswered_says_so_once_it_is_overdue(cx: &mut TestAppContext) {
    let asked = SystemTime::UNIX_EPOCH + Duration::from_secs(1_767_225_600);
    let mut asking = ProvisionProgress::default();
    asking.push(
        ProvisionEvent::Allocating {
            attempt: 1,
            max_attempts: 3,
        },
        Some(asked),
    );
    let mut answered = asking.clone();
    answered.push(ProvisionEvent::Allocated { attempt: 1 }, Some(asked));
    for (progress, after, shown) in [
        (asking.clone(), 30, false),
        (asking, 3 * 60, true),
        (answered, 3 * 60, false),
    ] {
        let (_, cx) = mount(cx, move |_, cx| {
            i18n::install(Language::EnUs, cx);
            NoAnswerNote {
                progress,
                now: asked + Duration::from_secs(after),
            }
        });
        assert_eq!(
            cx.debug_bounds(progress::NO_ANSWER_SELECTOR).is_some(),
            shown,
            "{after}s"
        );
    }
}

#[gpui::test]
fn any_runtime_on_any_account_can_be_stopped(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.go(Route::Sessions);
    let names = app.runtime_names();
    // A managed session, a runtime opened in the browser (no name: shown by its hardware),
    // and a session on the other account.
    for label in ["a100-7f3a", "L4", "cpu-0b5e"] {
        assert!(names.contains(&label.to_owned()), "{label} in {names:?}");
        app.click(&stop_selector(label));
        let Some(Overlay::Stop(prompt)) = app.overlay() else {
            panic!("expected stop confirmation for {label}");
        };
        assert_eq!(prompt.label, label);
        assert!(app.shown(STOP_CONFIRM));
        app.click(STOP_CONFIRM);
        assert!(app.overlay().is_none(), "{label}");
        assert!(!app.runtime_names().contains(&label.to_owned()), "{label}");
        let ended = app.read(|s, _| s.ended().first().cloned()).expect("ended");
        assert_eq!(
            (ended.label.as_str(), &ended.reason),
            (label, &EndReason::User)
        );
    }
    assert_eq!(app.mock_runtimes().len(), 1);
}

#[gpui::test]
fn a_busy_forward_says_so_then_comes_up_and_closes(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, Options::default().fail(|f| f.ssh_busy_attempts = 1));
    app.go(Route::Sessions);
    app.click(&forward_selector("a100-7f3a"));
    assert!(matches!(app.overlay(), Some(Overlay::Forward(_))));

    app.fill(|i| i.forward_remote.clone(), "8080");
    app.click(FORWARD_SUBMIT);
    assert!(app.shown(RESERVED_NOTE));
    assert!(app.read(|s, _| s.tunnels().next().is_none()));
    app.fill(|i| i.forward_remote.clone(), "8000");

    app.click(FORWARD_SUBMIT);
    let Some(Overlay::Forward(form)) = app.overlay() else {
        panic!("dialog stays open with error");
    };
    assert_eq!(form.error.map(|e| e.kind), Some(ErrorKind::SshBusy));
    assert!(app.shown("error-forward"));

    app.click(FORWARD_SUBMIT);
    assert!(app.overlay().is_none());
    let up = app.read(|s, _| {
        s.tunnels()
            .map(|t| (t.spec.local_port, t.state.clone(), t.healthy))
            .collect::<Vec<_>>()
    });
    assert_eq!(up, [(8000, TunnelState::Up, Some(true))]);
    assert!(app.shown("tunnel-close 8000"));

    app.click("tunnel-close 8000");
    assert!(app.read(|s, _| s.tunnels().next().is_none()));
    let closed = app.text(keys::FORWARD_CLOSED);
    assert!(app.toasts().contains(&closed));
    assert!(app.runtime_names().contains(&"a100-7f3a".to_owned()));
}

#[gpui::test]
fn the_guard_warns_then_stops_as_time_passes(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.go(Route::Sessions);
    let a100 = runtime_by_name(&mut app, "a100-7f3a").expect("A100").id;
    assert_eq!(
        app.read(|s, _| s.defaults().max_runtime),
        Some(Duration::from_secs(2 * 3600))
    );

    // 100 of 120 minutes: past 80 %.
    app.advance(Duration::from_secs(100 * 60));
    let warnings = app.read(|s, _| s.guard_warnings(&a100).to_vec());
    assert!(
        warnings.iter().any(|c| matches!(
            c,
            Concern::Limit {
                limit: Limit::Runtime,
                ..
            }
        )),
        "{warnings:?}"
    );
    assert!(app.shown("guard-warning a100-7f3a"));
    let warned = app
        .cx
        .update(|_, cx| i18n::tr_args(cx, keys::GUARD_WARN_TITLE, &[("name", "a100-7f3a")]));
    assert_eq!(app.toasts().iter().filter(|t| **t == warned).count(), 1);
    app.advance(Duration::from_secs(60));
    assert_eq!(app.toasts().iter().filter(|t| **t == warned).count(), 1);

    app.advance(Duration::from_secs(25 * 60));
    assert!(!app.runtime_names().contains(&"a100-7f3a".to_owned()));
    assert!(matches!(
        ended_reason(&mut app, "a100-7f3a"),
        Some(EndReason::Guard(Concern::Limit {
            limit: Limit::Runtime,
            ..
        }))
    ));
    assert!(app.shown(ENDED_SELECTOR));
}

#[gpui::test]
fn the_guard_keeps_watching_an_account_whose_runtimes_could_not_be_listed(cx: &mut TestAppContext) {
    // The one runtime the app manages is on ada@example.com; lin@example.com is listed and has
    // none, so a list that leaves ada@example.com out shows nothing the app manages.
    let scenario = MockScenario {
        accounts: vec![
            MockAccount {
                email: "ada@example.com".into(),
                balance_cu: 100.0,
            },
            MockAccount {
                email: "lin@example.com".into(),
                balance_cu: 50.0,
            },
        ],
        runtimes: vec![MockRuntime {
            account: 0,
            name: Some("a100-7f3a".into()),
            cli_name: None,
            accelerator: Accelerator::A100,
            managed: true,
            run: None,
        }],
    };
    let mut app = TestApp::scenario(cx, scenario);
    app.fail(|f| f.unlisted_accounts = vec!["ada@example.com".into()]);
    app.advance(Duration::from_secs(60));
    assert!(app.read(|s, _| {
        s.runtimes()
            .ready()
            .is_some_and(|v| v.errors.len() == 1 && !v.runtimes.iter().any(|r| r.managed))
    }));

    app.advance(Duration::from_secs(125 * 60));
    assert!(matches!(
        ended_reason(&mut app, "a100-7f3a"),
        Some(EndReason::Guard(Concern::Limit {
            limit: Limit::Runtime,
            ..
        }))
    ));
}

#[gpui::test]
fn closing_with_nothing_billing_just_quits(cx: &mut TestAppContext) {
    let app = TestApp::scenario(cx, MockScenario::single());
    // The app quits rather than letting the window be removed.
    assert!(!app.cx.simulate_close());
    app.cx.run_until_parked();
    assert!(
        app.state
            .read_with(&*app.cx, |s, _| s.quit_approved() && s.overlay().is_none())
    );
}

#[gpui::test]
fn closing_while_billing_asks_and_cancel_keeps_the_window(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    assert!(!app.cx.simulate_close());
    app.settle();
    let Some(Overlay::Quit(prompt)) = app.overlay() else {
        panic!("quit prompt open");
    };
    assert_eq!(prompt.billing.watched.len(), 3, "{:?}", prompt.billing);
    assert_eq!(prompt.billing.unwatched.len(), 1);
    app.click("overlay-cancel");
    assert!(app.overlay().is_none());
    assert!(!app.read(|s, _| s.quit_approved()));
}

#[gpui::test]
fn leave_running_and_quit_keeps_them_billing(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    assert!(!app.cx.simulate_close());
    app.settle();
    app.state
        .update(&mut **app.cx, |s, cx| s.quit_leaving_running(cx));
    app.cx.run_until_parked();
    assert!(app.state.read_with(&*app.cx, |s, _| s.quit_approved()));
    assert_eq!(app.mock_runtimes().len(), 4);
}

#[gpui::test]
fn cancelling_auto_stop_asks_first_and_it_can_be_set_again(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.go(Route::Sessions);
    let auto_stop =
        |app: &mut TestApp<'_>| runtime_by_name(app, "a100-7f3a").map(|r| r.auto_stop_at);
    assert!(matches!(auto_stop(&mut app), Some(Some(_))));
    app.click(&cancel_auto_stop_selector("a100-7f3a"));
    assert!(matches!(app.overlay(), Some(Overlay::CancelAutoStop(_))));
    assert!(matches!(auto_stop(&mut app), Some(Some(_))));
    app.click(CANCEL_AUTO_STOP_CONFIRM);
    assert!(app.overlay().is_none());
    assert_eq!(auto_stop(&mut app), Some(None));
    assert!(!app.shown(&cancel_auto_stop_selector("a100-7f3a")));

    app.click(&set_auto_stop_selector("a100-7f3a"));
    assert!(matches!(auto_stop(&mut app), Some(Some(_))));
    assert_eq!(watchdog_armed(&mut app, "a100-7f3a"), Some(true));
    assert!(!app.shown("auto-stop-app-only a100-7f3a"));
    let billing = app.read(|s, _| s.billing());
    assert!(
        billing
            .watched
            .iter()
            .any(|r| r.name.as_deref() == Some("a100-7f3a"))
    );
}

#[gpui::test]
fn an_auto_stop_the_runtime_could_not_take_applies_only_while_the_app_is_open(
    cx: &mut TestAppContext,
) {
    let mut app = TestApp::new(cx);
    app.go(Route::Sessions);
    cancel_auto_stop_ui(&mut app, "a100-7f3a");
    app.fail(|f| f.watchdog_restart_fails = true);
    app.click(&set_auto_stop_selector("a100-7f3a"));
    assert_eq!(watchdog_armed(&mut app, "a100-7f3a"), Some(false));
    let set = app
        .cx
        .update(|_, cx| i18n::tr_args(cx, keys::AUTO_STOP_SET, &[("time", "2 h")]));
    assert!(
        app.toasts_with_severity()
            .contains(&(set, Some(ely_gpui_component::primitives::Severity::Warning)))
    );
    assert!(app.shown("auto-stop-app-only a100-7f3a"));
    let billing = app.read(|s, _| s.billing());
    assert!(
        billing
            .unwatched
            .iter()
            .any(|r| r.name.as_deref() == Some("a100-7f3a"))
    );
}

#[gpui::test]
fn the_quit_prompt_names_what_stop_all_would_stop(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    assert!(!app.cx.simulate_close());
    app.settle();
    for label in ["a100-7f3a", "t4-91c2", "L4", "cpu-0b5e"] {
        assert!(app.shown(&format!("quit-runtime {label}")), "{label}");
    }
    assert!(app.shown("quit-wipe"));
    assert!(app.shown("quit-unmanaged L4"));
    assert!(!app.shown("quit-unmanaged a100-7f3a"));
}

#[gpui::test]
fn stop_all_waits_for_a_provision_in_flight_and_leaves_nothing(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    app.go(Route::Sessions);
    app.click(NEW_SESSION_SELECTOR);
    app.update(|s, cx| {
        s.start_provision(String::new(), cx);
        assert!(s.is_provisioning());
        s.request_quit(cx);
        assert!(matches!(s.overlay(), Some(Overlay::Quit(_))));
        assert!(!s.quit_approved());
        s.quit_stopping_all(cx);
        assert!(!s.is_busy(Op::StopAll));
        assert!(s.is_stopping_all());
    });
    assert!(app.mock_runtimes().is_empty());
    assert!(app.read(|s, _| s.quit_approved()));
    assert_eq!(phase(&mut app), Some(ProvisionPhase::Cancelled));
}

#[gpui::test]
fn stop_all_and_quit_closes_only_when_nothing_is_left(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    assert!(!app.cx.simulate_close());
    app.settle();
    app.click(QUIT_STOP_ALL);
    assert!(app.mock_runtimes().is_empty());
    assert!(app.read(|s, _| s.quit_approved()));
}

#[gpui::test]
fn the_quit_action_asks_like_closing_the_window(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    let menus = app
        .cx
        .update(|_, cx| colab_playground::platform::app_menus(cx));
    assert_eq!(menus.len(), 1);
    assert_eq!(colab_playground::platform::quit_bindings().len(), 1);
    app.cx.update(|window, cx| {
        window.dispatch_action(Box::new(colab_playground::platform::Quit), cx)
    });
    app.settle();
    assert!(matches!(app.overlay(), Some(Overlay::Quit(_))));
}

#[gpui::test]
fn extend_adds_to_the_time_left(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.go(Route::Sessions);
    let before = time_left(&mut app, "a100-7f3a").expect("auto-stop");
    assert_close(before, Duration::from_secs(109 * 60), "demo time left");
    app.click(&extend_selector("a100-7f3a"));
    let after = time_left(&mut app, "a100-7f3a").expect("auto-stop");
    assert_close(
        after,
        before + Duration::from_secs(2 * 3600),
        "after extend",
    );
    let toast = app.cx.update(|_, cx| {
        let time = format::duration(cx, before + Duration::from_secs(2 * 3600));
        i18n::tr_args(cx, keys::EXTEND_DONE, &[("time", &time)])
    });
    assert!(app.toasts().contains(&toast));
}

/// An extension the listing on screen does not show yet (the Extend button is free again as
/// soon as its call returns, before the list is read again) is not lost to the next one.
#[gpui::test]
fn extend_adds_to_an_extension_the_listing_does_not_show_yet(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.go(Route::Sessions);
    let before = time_left(&mut app, "a100-7f3a").expect("auto-stop");
    let target = runtime_by_name(&mut app, "a100-7f3a").expect("listed").id;
    let two_hours = Duration::from_secs(2 * 3600);
    app.mock
        .extend_session(&target, two_hours, &CancelToken::new())
        .expect("first extension");
    assert_eq!(time_left(&mut app, "a100-7f3a"), Some(before));
    app.click(&extend_selector("a100-7f3a"));
    let after = time_left(&mut app, "a100-7f3a").expect("auto-stop");
    assert_close(after, before + 2 * two_hours, "after two extensions");
}

#[gpui::test]
fn extend_never_pulls_a_longer_auto_stop_in(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    provision(&mut app, |spec| {
        spec.accelerator = Accelerator::T4;
        spec.min_vram_mib = None;
        spec.guard.max_runtime = Some(Duration::from_secs(4 * 3600));
    });
    let name = ready_outcome(&mut app).name;
    app.click("overlay-cancel");
    let before = time_left(&mut app, &name).expect("4 h auto-stop");
    assert_close(before, Duration::from_secs(4 * 3600), "4 h");
    app.click(&extend_selector(&name));
    let after = time_left(&mut app, &name).expect("auto-stop");
    assert!(after >= before);
    assert_close(after, Duration::from_secs(6 * 3600), "4 h + 2 h");
}

#[gpui::test]
fn extend_after_setting_an_auto_stop_again_adds_too(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.go(Route::Sessions);
    cancel_auto_stop_ui(&mut app, "a100-7f3a");
    app.click(&set_auto_stop_selector("a100-7f3a"));
    assert_close(
        time_left(&mut app, "a100-7f3a").expect("set"),
        Duration::from_secs(2 * 3600),
        "2 h",
    );
    app.click(&extend_selector("a100-7f3a"));
    assert_close(
        time_left(&mut app, "a100-7f3a").expect("extended"),
        Duration::from_secs(4 * 3600),
        "4 h",
    );
}

#[gpui::test]
fn the_new_session_form_takes_the_room_the_window_has_and_scrolls_past_it(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    open_new_session(&mut app);
    assert_eq!(form_scroll(&mut app).offset().y, px(0.0));
    for (width, height) in [(880.0, 560.0), (1180.0, 780.0), (1180.0, 1100.0)] {
        app.resize(size(px(width), px(height)));
        let form = app.bounds(NEW_SESSION_FORM).expect("form");
        let start = app.bounds(NEW_SESSION_START).expect("start");
        let reach = form_scroll(&mut app).max_offset().y;
        // Only the form scrolls: the dialog's own body would clip it into the gap above
        // the actions (20 px), and the dialog keeps its 32 px margin to the window.
        assert!(start.top() - form.bottom() >= px(19.5), "{width}x{height}");
        assert!(
            start.bottom() + px(24.0) <= px(height - 32.0) + px(0.5),
            "{width}x{height}"
        );
        if height < 1000.0 {
            assert!(reach > px(0.0), "{width}x{height}");
        } else {
            assert_eq!(reach, px(0.0), "{width}x{height}");
        }
    }
    app.resize(size(px(880.0), px(560.0)));
    let form = app.bounds(NEW_SESSION_FORM).expect("form");
    wheel(&mut app, form, -120.0);
    assert!(form_scroll(&mut app).offset().y < px(0.0));
    // Start ends where the content does; the card's padding beyond it is 24 px.
    let thumb = app.bounds("scrollbar-thumb").expect("scrollbar");
    let start = app.bounds(NEW_SESSION_START).expect("start");
    assert!(
        thumb.left() >= start.right()
            && thumb.right() <= start.right() + px(24.0)
            && thumb.top() >= form.top()
            && thumb.bottom() <= form.bottom()
    );
}

#[gpui::test]
fn the_forward_dialog_with_an_error_scrolls_inside_a_dialog_that_fits_the_window(
    cx: &mut TestAppContext,
) {
    let mut app = TestApp::with(cx, Options::default().fail(|f| f.ssh_busy_attempts = 1));
    app.resize(size(px(880.0), px(560.0)));
    app.go(Route::Sessions);
    app.click(&forward_selector("a100-7f3a"));
    app.fill(|i| i.forward_remote.clone(), "8000");
    app.click(FORWARD_SUBMIT);
    assert!(app.shown("error-forward"));
    let body = app.bounds(FORWARD_BODY).expect("body");
    let submit = app.bounds(FORWARD_SUBMIT).expect("submit");
    assert!(submit.top() - body.bottom() >= px(19.5));
    assert!(submit.bottom() + px(24.0) <= px(560.0 - 32.0) + px(0.5));
    assert!(app.bounds("forward-health").expect("health").bottom() > body.bottom());
    for _ in 0..10 {
        if app.bounds("forward-health").unwrap().bottom() <= body.bottom() {
            break;
        }
        wheel(&mut app, body, -80.0);
    }
    let health = app.bounds("forward-health").expect("health");
    assert!(health.top() >= body.top() && health.bottom() <= body.bottom() + px(0.5));
    let thumb = app.bounds("scrollbar-thumb").expect("scrollbar");
    assert!(
        thumb.left() >= submit.right()
            && thumb.right() <= submit.right() + px(24.0)
            && thumb.top() >= body.top()
            && thumb.bottom() <= body.bottom()
    );

    // A taller window gives the body room until the error and every field fit.
    app.resize(size(px(880.0), px(780.0)));
    let tall = app.bounds(FORWARD_BODY).expect("body");
    let error = app.bounds("error-forward").expect("error");
    let health = app.bounds("forward-health").expect("health");
    assert!(tall.size.height > body.size.height);
    assert!(error.top() >= tall.top() && health.bottom() <= tall.bottom() + px(0.5));
}

#[gpui::test]
fn turning_on_a_limit_at_the_bottom_of_the_form_scrolls_its_value_into_view(
    cx: &mut TestAppContext,
) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    app.resize(size(px(880.0), px(560.0)));
    open_new_session(&mut app);
    edit_spec(&mut app, |spec| spec.guard.idle_timeout = None);
    let scroll = form_scroll(&mut app);
    scroll.set_offset(point(px(0.0), -scroll.max_offset().y));
    app.settle();
    let idle = field_selector("idle_timeout");
    let form = app.bounds(NEW_SESSION_FORM).expect("form");
    let control = app.bounds(&idle).expect("idle");
    assert!(control.bottom() <= form.bottom());
    let before = scroll.offset().y;
    // The switch leads its control.
    click_at(app.cx, point(control.left() + px(10.0), control.center().y));
    assert_eq!(
        app.read(|s, _| s
            .new_session()
            .map(|ns| ns.spec.guard.idle_timeout.is_some())),
        Some(true)
    );
    let control = app.bounds(&idle).expect("idle");
    let form = app.bounds(NEW_SESSION_FORM).expect("form");
    assert!(scroll.offset().y < before);
    assert!(control.top() >= form.top() - px(0.5) && control.bottom() <= form.bottom() + px(0.5));
}

#[gpui::test]
fn the_generated_name_follows_the_chosen_hardware(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    assert_eq!(app.read(|s, _| s.defaults().accelerator), Accelerator::A100);
    open_new_session(&mut app);
    assert!(name_field(&mut app).starts_with("a100-"));

    pick_hardware(&mut app, Accelerator::T4);
    assert!(name_field(&mut app).starts_with("t4-"));

    pick_hardware(&mut app, Accelerator::None);
    let third = name_field(&mut app);
    assert!(third.starts_with("cpu-"));

    // An edit that leaves the hardware alone leaves the name alone.
    app.click(&field_selector("high_mem"));
    assert!(app.read(|s, _| s.new_session().is_some_and(|ns| ns.spec.high_mem)));
    assert_eq!(name_field(&mut app), third);

    app.click(NEW_SESSION_START);
    assert_eq!(ready_outcome(&mut app).name, third);
}

#[gpui::test]
fn a_typed_name_survives_a_hardware_change(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    open_new_session(&mut app);
    app.fill(|i| i.session_name.clone(), "my-experiment");
    pick_hardware(&mut app, Accelerator::T4);
    assert_eq!(name_field(&mut app), "my-experiment");

    // An emptied field starts the session under a name made for the hardware chosen since.
    app.fill(|i| i.session_name.clone(), "");
    app.click(NEW_SESSION_START);
    assert!(ready_outcome(&mut app).name.starts_with("t4-"));
}

#[gpui::test]
fn the_form_shows_what_the_chosen_hardware_burns(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    let pick = |app: &mut TestApp<'_>, accelerator| {
        edit_spec(app, |spec| {
            spec.accelerator = accelerator;
            spec.high_mem = false;
            spec.min_vram_mib = None;
        });
    };
    let shows = |app: &mut TestApp<'_>, rate: f64| {
        let text = app
            .cx
            .update(|_, cx| format::approx(cx, &format::cu_rate(cx, rate)));
        assert!(app.shown(&rate_selector(&text)), "{text}");
    };
    let published = published_rate(Accelerator::T4, false, None).unwrap();
    assert_ne!(published, mock_rate(Accelerator::T4));

    // Nothing ran yet: the figure is the one other users published.
    open_new_session(&mut app);
    pick(&mut app, Accelerator::T4);
    shows(&mut app, published);
    app.click(NEW_SESSION_START);
    let _ = ready_outcome(&mut app);
    app.update(|s, cx| s.close_overlay(cx));

    // The T4 is the account's only runtime, so the account's burn rate is its own and
    // replaces the published figure; hardware that never ran keeps the published one.
    open_new_session(&mut app);
    pick(&mut app, Accelerator::T4);
    shows(&mut app, mock_rate(Accelerator::T4));
    pick(&mut app, Accelerator::L4);
    shows(
        &mut app,
        published_rate(Accelerator::L4, false, None).unwrap(),
    );
}

#[gpui::test]
fn the_form_shows_an_a100s_burn_rate_for_each_card(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    let pick = |app: &mut TestApp<'_>, high_mem, min_vram_mib| {
        edit_spec(app, |spec| {
            spec.accelerator = Accelerator::A100;
            spec.high_mem = high_mem;
            spec.min_vram_mib = min_vram_mib;
        });
    };
    // Whether the row has the line of the card of `gib` GB at `rate` (`None`: not known).
    let card = |app: &mut TestApp<'_>, gib: u32, rate: Option<f64>| {
        let line = app.cx.update(|_, cx| {
            let rate = match rate {
                Some(r) => format::approx(cx, &format::cu_rate(cx, r)),
                None => i18n::tr(cx, keys::PROV_RATE_UNKNOWN),
            };
            let size = format::vram(cx, gib * 1024);
            i18n::tr_args(
                cx,
                keys::PROV_RATE_CARD,
                &[("card", &size), ("rate", &rate)],
            )
        });
        app.shown(&rate_selector(&line))
    };
    let published = |high_mem, gib| published_rate(Accelerator::A100, high_mem, Some(gib));

    // Colab picks the card, and other users published one card for each machine shape.
    open_new_session(&mut app);
    pick(&mut app, false, None);
    assert!(card(&mut app, 40, published(false, 40)));
    assert!(card(&mut app, 80, None));
    pick(&mut app, true, None);
    assert!(card(&mut app, 40, None));
    assert!(card(&mut app, 80, published(true, 80)));
    // A minimum that only the 80 GB card meets leaves that card.
    pick(&mut app, false, Some(70_000));
    assert!(card(&mut app, 80, None));
    assert!(!card(&mut app, 40, published(false, 40)));

    // The mock's first A100 has 40 GB: what it burns alone stands for that card only.
    pick(&mut app, false, None);
    app.click(NEW_SESSION_START);
    let _ = ready_outcome(&mut app);
    app.update(|s, cx| s.close_overlay(cx));
    open_new_session(&mut app);
    pick(&mut app, false, None);
    assert!(card(&mut app, 40, Some(mock_rate(Accelerator::A100))));
    assert!(card(&mut app, 80, None));
}

#[gpui::test]
fn a_refresh_asked_for_during_a_listing_lists_once_more(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    let before = app.mock.runtime_listings();
    app.update(|s, cx| {
        // The first begins; it may read an account before the change behind the others.
        s.load_runtimes(cx);
        s.load_runtimes(cx);
        s.load_runtimes(cx);
    });
    assert_eq!(app.mock.runtime_listings(), before + 2);
    assert!(app.read(|s, _| s.runtimes().ready().is_some()));
}

#[gpui::test]
fn the_periodic_listing_asks_for_no_other(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    let before = app.mock.runtime_listings();
    app.update(|s, cx| {
        s.load_runtimes(cx);
        // Polls that come due while a slow listing runs: it serves them.
        s.poll_runtimes(cx);
        s.poll_runtimes(cx);
    });
    assert_eq!(app.mock.runtime_listings(), before + 1);
    app.update(|s, cx| s.poll_runtimes(cx));
    assert_eq!(app.mock.runtime_listings(), before + 2);
}

#[gpui::test]
fn a_suggested_name_follows_the_hardware_after_a_failed_attempt(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, h100_refused());
    open_new_session(&mut app);
    pick_hardware(&mut app, Accelerator::H100);
    let refused = name_field(&mut app);
    assert!(refused.starts_with("h100-"), "{refused}");
    app.click(NEW_SESSION_START);
    let _ = failed_error(&mut app);

    app.click("new-session-change");
    assert_eq!(name_field(&mut app), refused);
    pick_hardware(&mut app, Accelerator::T4);
    let shown = name_field(&mut app);
    assert!(shown.starts_with("t4-"), "{shown}");

    app.click(NEW_SESSION_START);
    assert_eq!(ready_outcome(&mut app).name, shown);
}

#[gpui::test]
fn a_typed_name_survives_a_hardware_change_after_a_failed_attempt(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, h100_refused());
    open_new_session(&mut app);
    pick_hardware(&mut app, Accelerator::H100);
    app.fill(|i| i.session_name.clone(), "my-experiment");
    app.click(NEW_SESSION_START);
    let _ = failed_error(&mut app);

    app.click("new-session-change");
    pick_hardware(&mut app, Accelerator::T4);
    assert_eq!(name_field(&mut app), "my-experiment");

    app.fill(|i| i.session_name.clone(), "");
    app.click(NEW_SESSION_START);
    assert!(ready_outcome(&mut app).name.starts_with("t4-"));
}

#[gpui::test]
fn an_emptied_name_field_after_a_failed_attempt_starts_under_a_suggested_name(
    cx: &mut TestAppContext,
) {
    let mut app = TestApp::with(cx, h100_refused());
    open_new_session(&mut app);
    pick_hardware(&mut app, Accelerator::H100);
    app.fill(|i| i.session_name.clone(), "my-experiment");
    app.click(NEW_SESSION_START);
    let _ = failed_error(&mut app);

    app.click("new-session-change");
    app.fail(|_| {});
    app.fill(|i| i.session_name.clone(), "");
    app.click(NEW_SESSION_START);
    assert!(ready_outcome(&mut app).name.starts_with("h100-"));
}
