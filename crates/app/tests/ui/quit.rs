//! Closing before the app knows what runs: the quit prompt waits for the check, then quits if
//! nothing bills, or stays and shows what bills or that the app could not check.
//!
//! A close while a listing refreshes the list shown waits for that listing in the same way.
//! Once "Stop all" is under way, a click outside the prompt does not interrupt it.
//!
//! Start-up runs without a window (`Launch`), since opening one runs the executor and the
//! start-up loads would arrive first. The prompt's wording is checked in a window, closing
//! after a failed listing (the close lists again and waits for that).

use colab_playground::{
    state::{AppState, Overlay, QuitPrompt},
    ui::overlays::{QUIT_CHECKING, QUIT_LEAVE, QUIT_STOP_ALL, QUIT_UNCHECKED},
};
use colab_playground_core::{
    mock::{MockAccount, MockFailures, MockScenario},
    sessions::Accelerator,
};
use gpui::{Entity, TestAppContext};

use crate::support::{Launch, Options, TestApp};

fn quit_prompt(state: &AppState) -> Option<QuitPrompt> {
    match state.overlay() {
        Some(Overlay::Quit(prompt)) => Some(prompt.clone()),
        _ => None,
    }
}

fn two_idle_accounts() -> MockScenario {
    MockScenario {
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
        runtimes: vec![],
    }
}

/// Closes the app right after launch, before anything it checks has arrived.
fn close_at_launch(cx: &mut TestAppContext, state: &Entity<AppState>) {
    state.update(cx, |s, cx| {
        assert!(s.billing().checking);
        s.request_quit(cx);
        assert!(quit_prompt(s).expect("quit prompt").waiting);
        assert!(!s.quit_approved());
    });
}

/// The app with a failed listing, then `next_failures` for the listing the close starts.
fn close_after_failed_listing(
    cx: &mut TestAppContext,
    scenario: MockScenario,
    next_failures: impl FnOnce(&mut MockFailures),
) -> TestApp<'_> {
    let mut app = TestApp::with(
        cx,
        Options::scenario(scenario).fail(|f| f.runtimes_listing_fails = true),
    );
    assert!(app.read(|s, _| s.runtimes().error().is_some()));
    app.fail(next_failures);
    assert!(!app.cx.simulate_close());
    assert!(app.read(|s, _| quit_prompt(s).expect("prompt waits").waiting));
    app.settle();
    app
}

/// Closes the app while a listing refreshes a list that shows nothing billing, drawn before
/// that listing arrives.
fn close_during_refresh(app: &mut TestApp<'_>) {
    assert_eq!(app.read(|s, _| s.billing()), Default::default());
    app.update_and_draw(|s, cx| {
        s.load_runtimes(cx);
        s.request_quit(cx);
        assert!(!s.quit_approved());
        assert!(quit_prompt(s).expect("prompt waits").waiting);
    });
    assert!(app.shown(QUIT_CHECKING));
}

/// Two accounts with nothing running, and a list that could not read the second.
fn with_an_account_not_listed(cx: &mut TestAppContext) -> TestApp<'_> {
    let mut app = TestApp::with(
        cx,
        Options::scenario(two_idle_accounts())
            .fail(|f| f.unlisted_accounts = vec!["lin@example.com".into()]),
    );
    let billing = app.read(|s, _| s.billing());
    assert!(billing.unknown && !billing.checking && !billing.known());
    app
}

/// Closes the app while a listing refreshes a list that lacks an account, drawn before that
/// listing arrives: the prompt says it is checking, not that it could not check.
fn close_during_incomplete_refresh(app: &mut TestApp<'_>) {
    app.update_and_draw(|s, cx| {
        s.load_runtimes(cx);
        s.request_quit(cx);
        assert!(!s.quit_approved());
        assert!(quit_prompt(s).expect("prompt waits").waiting);
    });
    assert!(app.shown(QUIT_CHECKING));
    assert!(!app.shown(QUIT_UNCHECKED));
}

#[gpui::test]
fn closing_at_launch_quits_once_the_check_finds_nothing(cx: &mut TestAppContext) {
    let launch = Launch::new(cx, Options::scenario(MockScenario::single()));
    close_at_launch(cx, &launch.state);
    cx.run_until_parked();
    launch.state.read_with(cx, |s, _| {
        assert!(s.quit_approved());
        assert!(quit_prompt(s).is_none());
    });
}

#[gpui::test]
fn closing_at_launch_with_runtimes_billing_keeps_the_prompt(cx: &mut TestAppContext) {
    let launch = Launch::new(cx, Options::default());
    close_at_launch(cx, &launch.state);
    cx.run_until_parked();
    launch.state.read_with(cx, |s, _| {
        assert!(!s.quit_approved());
        assert!(!quit_prompt(s).expect("prompt stays").waiting);
        let billing = s.billing();
        assert!(!billing.checking);
        assert_eq!(billing.watched.len() + billing.unwatched.len(), 4);
    });
}

#[gpui::test]
fn closing_at_launch_when_the_listing_fails_keeps_the_prompt(cx: &mut TestAppContext) {
    let launch = Launch::new(
        cx,
        Options::scenario(MockScenario::single()).fail(|f| f.runtimes_listing_fails = true),
    );
    close_at_launch(cx, &launch.state);
    cx.run_until_parked();
    launch.state.read_with(cx, |s, _| {
        assert!(!s.quit_approved());
        assert!(!quit_prompt(s).expect("prompt stays").waiting);
        let billing = s.billing();
        assert!(billing.unknown && !billing.checking && !billing.known());
    });
}

#[gpui::test]
fn cancelling_at_launch_while_checking_keeps_the_app_open(cx: &mut TestAppContext) {
    let launch = Launch::new(cx, Options::scenario(MockScenario::single()));
    close_at_launch(cx, &launch.state);
    // Cancel before the check is done.
    launch.state.update(cx, |s, cx| s.close_overlay(cx));
    cx.run_until_parked();
    launch.state.read_with(cx, |s, _| {
        assert!(!s.quit_approved());
        assert!(quit_prompt(s).is_none());
    });
}

#[gpui::test]
fn closing_while_the_first_listing_runs_waits_for_that_one_only(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::scenario(MockScenario::single()).fail(|f| f.runtimes_listing_fails = true),
    );
    app.fail(|_| {});
    let before = app.mock.runtime_listings();
    app.update(|s, cx| {
        // No list yet and a listing on its way, as at launch.
        s.load_runtimes(cx);
        s.request_quit(cx);
        assert!(quit_prompt(s).expect("prompt waits").waiting);
    });
    assert!(app.read(|s, _| s.quit_approved()));
    assert_eq!(app.mock.runtime_listings(), before + 1);
}

#[gpui::test]
fn closing_after_a_failed_listing_lists_again_and_quits(cx: &mut TestAppContext) {
    let mut app = close_after_failed_listing(cx, MockScenario::single(), |_| {});
    assert!(app.read(|s, _| s.quit_approved()));
}

#[gpui::test]
fn the_prompt_lists_what_the_check_found(cx: &mut TestAppContext) {
    let mut app = close_after_failed_listing(cx, MockScenario::demo(), |_| {});
    assert!(!app.read(|s, _| s.quit_approved()));
    assert!(app.shown("quit-runtime a100-7f3a"));
    assert!(app.shown("quit-unmanaged L4"));
    assert!(!app.shown(QUIT_CHECKING));
    assert!(!app.shown(QUIT_UNCHECKED));
}

#[gpui::test]
fn the_prompt_says_when_it_could_not_check(cx: &mut TestAppContext) {
    let mut app = close_after_failed_listing(cx, MockScenario::single(), |f| {
        f.runtimes_listing_fails = true
    });
    assert!(!app.read(|s, _| s.quit_approved()));
    assert!(app.shown(QUIT_UNCHECKED));
    assert!(!app.shown(QUIT_CHECKING));
    // The same choices: "Stop all" lists again first, and says so when that fails too.
    app.click(QUIT_STOP_ALL);
    assert!(!app.read(|s, _| s.quit_approved()));
    assert!(app.shown("quit-failure"));
    app.click(QUIT_LEAVE);
    assert!(app.read(|s, _| s.quit_approved()));
}

#[gpui::test]
fn the_prompt_says_when_an_account_could_not_be_listed(cx: &mut TestAppContext) {
    let mut app = close_after_failed_listing(cx, two_idle_accounts(), |f| {
        f.unlisted_accounts = vec!["lin@example.com".into()];
    });
    assert!(!app.read(|s, _| s.quit_approved()));
    assert!(app.shown(QUIT_UNCHECKED));
}

#[gpui::test]
fn a_later_listing_that_finds_nothing_still_quits(cx: &mut TestAppContext) {
    let mut app = close_after_failed_listing(cx, MockScenario::single(), |f| {
        f.runtimes_listing_fails = true
    });
    assert!(app.shown(QUIT_UNCHECKED));
    // Any later listing (a refresh, or the one after a failed "Stop all") settles it too.
    app.fail(|_| {});
    app.update(|s, cx| s.load_runtimes(cx));
    assert!(app.read(|s, _| s.quit_approved()));
}

#[gpui::test]
fn after_a_failed_stop_all_a_listing_that_finds_nothing_quits(cx: &mut TestAppContext) {
    let mut app = close_after_failed_listing(cx, MockScenario::single(), |f| {
        f.runtimes_listing_fails = true
    });
    app.click(QUIT_STOP_ALL);
    assert!(app.shown("quit-failure"));
    assert!(!app.read(|s, _| s.quit_approved()));
    app.fail(|_| {});
    app.update(|s, cx| s.load_runtimes(cx));
    assert!(app.read(|s, _| s.quit_approved()));
}

#[gpui::test]
fn while_checking_the_prompt_says_it_closes_by_itself(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::scenario(MockScenario::single()).fail(|f| f.runtimes_listing_fails = true),
    );
    app.fail(|_| {});
    assert!(!app.cx.simulate_close());
    // Drawn before the fresh listing arrives.
    app.draw_now();
    assert!(app.shown(QUIT_CHECKING));
    assert!(!app.shown(QUIT_UNCHECKED));
    app.settle();
    assert!(app.read(|s, _| s.quit_approved()));
}

#[gpui::test]
fn closing_during_a_refresh_quits_once_it_finds_nothing(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    close_during_refresh(&mut app);
    app.settle();
    assert!(app.read(|s, _| s.quit_approved()));
}

#[gpui::test]
fn closing_during_a_refresh_that_finds_a_runtime_keeps_the_prompt(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    let account = app
        .read(|s, _| s.accounts().ready().and_then(|v| v.active.clone()))
        .expect("active account");
    // Billing, and not in the list shown yet: like a runtime whose start has just finished.
    app.mock.add_unmanaged_runtime(&account, Accelerator::T4);
    close_during_refresh(&mut app);
    app.settle();
    assert!(!app.read(|s, _| s.quit_approved()));
    assert!(
        !app.read(|s, _| quit_prompt(s))
            .expect("prompt stays")
            .waiting
    );
    assert_eq!(app.read(|s, _| s.billing().unwatched.len()), 1);
    assert!(app.shown("quit-unmanaged T4"));
    assert!(!app.shown(QUIT_CHECKING));
}

#[gpui::test]
fn closing_during_a_refresh_of_an_incomplete_list_quits_once_it_is_complete(
    cx: &mut TestAppContext,
) {
    let mut app = with_an_account_not_listed(cx);
    app.fail(|_| {});
    close_during_incomplete_refresh(&mut app);
    app.settle();
    assert!(app.read(|s, _| s.quit_approved()));
}

#[gpui::test]
fn closing_during_a_refresh_that_still_lacks_an_account_keeps_the_prompt(cx: &mut TestAppContext) {
    let mut app = with_an_account_not_listed(cx);
    close_during_incomplete_refresh(&mut app);
    app.settle();
    assert!(!app.read(|s, _| s.quit_approved()));
    assert!(app.shown(QUIT_UNCHECKED));
    assert!(!app.shown(QUIT_CHECKING));
}

#[gpui::test]
fn closing_during_a_refresh_lists_what_is_already_known(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.update_and_draw(|s, cx| {
        s.load_runtimes(cx);
        s.request_quit(cx);
    });
    assert!(app.shown("quit-runtime a100-7f3a"));
    assert!(!app.shown(QUIT_CHECKING));
    app.settle();
    assert!(!app.read(|s, _| s.quit_approved()));
}

#[gpui::test]
fn a_click_outside_does_not_interrupt_stop_all(cx: &mut TestAppContext) {
    // The demo scenario has runtimes billing, so a quit asks first.
    let mut app = TestApp::new(cx);
    app.update(|s, cx| s.request_quit(cx));
    assert!(app.read(|s, _| quit_prompt(s).is_some()));
    app.click_outside_dialog();
    assert!(app.read(|s, _| quit_prompt(s).is_none() && !s.quit_approved()));

    app.update(|s, cx| s.request_quit(cx));
    // Drawn while it stops: a headless backend call runs to its end only at the next settle,
    // which comes after the click has been handled.
    app.update_and_draw(|s, cx| s.quit_stopping_all(cx));
    assert!(app.read(|s, _| s.is_stopping_all()));
    app.click_outside_dialog();
    assert!(app.read(|s, _| s.quit_approved()));
}
