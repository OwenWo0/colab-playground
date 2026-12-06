//! The first-run checklist and the CLI install, over the headless mock.

use colab_playground::{
    platform::{EnvironmentKind, environment_kind},
    route::Route,
    state::{EnvironmentStep, InstallPhase, Load, Op, StepState, checklist},
    ui::pages::{
        defaults::field_selector,
        overview::{
            CHECK_AGAIN_SELECTOR, INSTALL_LOG_SELECTOR, INSTALL_NOT_FOUND_SELECTOR,
            INSTALL_OPEN_SETTINGS_SELECTOR, INSTALL_SELECTOR, SIGN_IN_SELECTOR, SUMMARY_SELECTOR,
            step_selector,
        },
        settings::LANGUAGE_SELECTOR,
    },
};
use colab_playground_core::{
    ErrorKind, accounts::AccountsView, host::ProbeReport, mock::MockScenario,
};
use gpui::TestAppContext;

use crate::support::{Options, TestApp};

fn first_step() -> EnvironmentStep {
    match environment_kind() {
        EnvironmentKind::Wsl => EnvironmentStep::Wsl,
        EnvironmentKind::ShellTools => EnvironmentStep::ShellTools,
    }
}

fn cli_missing(install_fails: bool) -> Options {
    Options::scenario(MockScenario::signed_out()).fail(|f| {
        f.cli_missing = true;
        f.install_fails = install_fails;
    })
}

fn step_state(app: &mut TestApp<'_>, step: EnvironmentStep) -> StepState {
    app.read(|s, _| s.checklist().state(step).cloned())
        .expect("step on checklist")
}

/// Whether the colab path field sits above the language select on Settings.
fn host_comes_first(app: &mut TestApp<'_>) -> bool {
    let (path, language) = app
        .bounds(&field_selector("colab_path"))
        .zip(app.bounds(LANGUAGE_SELECTOR))
        .expect("both drawn");
    path.origin.y < language.origin.y
}

#[gpui::test]
fn a_missing_cli_installs_and_the_checklist_moves_on(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, cli_missing(false));
    assert_eq!(step_state(&mut app, first_step()), StepState::Done);
    assert_eq!(step_state(&mut app, EnvironmentStep::Cli), StepState::Todo);
    assert_eq!(
        step_state(&mut app, EnvironmentStep::SignIn),
        StepState::Waiting
    );
    assert!(app.shown(&step_selector(EnvironmentStep::Cli, &StepState::Todo)));

    app.click(INSTALL_SELECTOR);
    assert_eq!(
        app.read(|s, _| s.install().phase.clone()),
        InstallPhase::Done
    );
    let log: Vec<String> =
        app.read(|s, _| s.install().lines.iter().map(|l| l.text.clone()).collect());
    assert!(
        log.iter()
            .any(|l| l.contains("Installed 1 executable: colab")),
        "{log:?}"
    );
    assert_eq!(step_state(&mut app, EnvironmentStep::Cli), StepState::Done);
    assert_eq!(
        step_state(&mut app, EnvironmentStep::SignIn),
        StepState::Todo
    );
    assert!(app.shown(SIGN_IN_SELECTOR));
    assert!(!app.shown(SUMMARY_SELECTOR));
}

#[gpui::test]
fn a_failed_install_says_so_keeps_the_log_and_can_run_again(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, cli_missing(true));
    app.click(INSTALL_SELECTOR);
    let phase = app.read(|s, _| s.install().phase.clone());
    let InstallPhase::Failed(error) = phase else {
        panic!("expected failure, got {phase:?}");
    };
    assert_eq!(error.kind, ErrorKind::InstallFailed);
    assert!(app.shown(INSTALL_LOG_SELECTOR));
    assert!(app.shown("error-install"));
    assert_eq!(step_state(&mut app, EnvironmentStep::Cli), StepState::Todo);

    app.fail(|_| {});
    app.click(INSTALL_SELECTOR);
    assert_eq!(
        app.read(|s, _| s.install().phase.clone()),
        InstallPhase::Done
    );
    assert_eq!(step_state(&mut app, EnvironmentStep::Cli), StepState::Done);
}

#[gpui::test]
fn an_install_that_still_misses_colab_points_to_settings(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::scenario(MockScenario::signed_out()).fail(|f| {
            f.cli_missing = true;
            f.install_off_path = true;
        }),
    );
    assert!(!app.shown(INSTALL_NOT_FOUND_SELECTOR));

    app.click(INSTALL_SELECTOR);
    assert_eq!(
        app.read(|s, _| s.install().phase.clone()),
        InstallPhase::Done
    );
    assert_eq!(step_state(&mut app, EnvironmentStep::Cli), StepState::Todo);
    assert!(app.shown(INSTALL_NOT_FOUND_SELECTOR));
    assert!(app.shown(INSTALL_LOG_SELECTOR));
    assert!(app.shown(INSTALL_SELECTOR));

    // What Check again runs: until the check ends, the step waits for it instead of warning.
    app.update_and_draw(|s, cx| s.check_environment(cx));
    assert!(app.read(|s, _| s.is_busy(Op::Environment)));
    assert!(!app.shown(INSTALL_NOT_FOUND_SELECTOR));
    app.settle();
    assert!(app.shown(INSTALL_NOT_FOUND_SELECTOR));

    app.click(INSTALL_OPEN_SETTINGS_SELECTOR);
    assert_eq!(app.route(), Route::Settings);
    assert!(host_comes_first(&mut app));

    // The user put the folder on PATH meanwhile.
    app.fail(|_| {});
    app.go(Route::Overview);
    app.click(CHECK_AGAIN_SELECTOR);
    assert_eq!(step_state(&mut app, EnvironmentStep::Cli), StepState::Done);
    assert!(!app.shown(INSTALL_NOT_FOUND_SELECTOR));

    app.go(Route::Settings);
    assert!(!host_comes_first(&mut app));
}

#[gpui::test]
fn cancelling_an_install_stops_it(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, cli_missing(false));
    app.update(|s, cx| {
        s.start_install(cx);
        assert!(!s.is_cancelling(Op::Install));
        s.cancel_install(cx);
        assert!(s.is_cancelling(Op::Install));
    });
    assert!(!app.read(|s, _| s.is_cancelling(Op::Install)));
    assert_eq!(
        app.read(|s, _| s.install().phase.clone()),
        InstallPhase::Cancelled
    );
    assert_eq!(step_state(&mut app, EnvironmentStep::Cli), StepState::Todo);
    assert!(app.shown(INSTALL_SELECTOR));
}

#[gpui::test]
fn once_set_up_the_overview_shows_the_summary(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    assert!(app.read(|s, _| s.checklist().complete()));
    assert!(app.shown(SUMMARY_SELECTOR));
    assert!(app.shown("unmanaged-warning"));
}

#[test]
fn the_first_step_is_wsl_on_windows_and_shell_tools_elsewhere() {
    let ready = Load::Ready;
    let accounts: Load<AccountsView> = Load::Idle;
    let wsl = checklist(
        EnvironmentKind::Wsl,
        &ready(ProbeReport {
            wsl_installed: true,
            ..ProbeReport::default()
        }),
        &accounts,
    );
    assert_eq!(wsl.steps[0].step, EnvironmentStep::Wsl);
    assert_eq!(wsl.steps[0].state, StepState::Todo);
    assert_eq!(wsl.steps[1].state, StepState::Waiting);

    let shell = checklist(
        EnvironmentKind::ShellTools,
        &ready(ProbeReport {
            bash: Some("/bin/bash".into()),
            ..ProbeReport::default()
        }),
        &accounts,
    );
    assert_eq!(shell.steps[0].step, EnvironmentStep::ShellTools);
    assert_eq!(shell.steps[0].state, StepState::Done);
    assert_eq!(shell.steps[1].state, StepState::Todo);
    assert!(!shell.steps.iter().any(|s| s.step == EnvironmentStep::Wsl));

    let checking = checklist(EnvironmentKind::Wsl, &Load::Loading, &accounts);
    assert_eq!(checking.steps[0].state, StepState::Checking);
}
