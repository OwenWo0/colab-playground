//! Counts and "nothing is running" never come from what the app does not know: the Sessions
//! empty state needs a complete listing, the Overview runtime count (from usage) is unknown
//! without any reading and marked when it leaves accounts out, and the switch dialog needs to
//! know what the account being left still runs.

use colab_playground::{
    i18n::keys,
    route::Route,
    state::{AccountDialog, Load},
    ui::{
        dialogs::{
            SWITCH_COLAB_MAY_END_SELECTOR, SWITCH_NOTHING_SELECTOR,
            SWITCH_UNMANAGED_UNKNOWN_SELECTOR, switch_session_selector,
        },
        pages::{
            accounts::{ADD_SELECTOR, switch_selector},
            overview::{RUNTIMES_INCOMPLETE_SELECTOR, RUNTIMES_UNCOUNTED_SELECTOR},
            sessions::{EMPTY_PARTIAL_SELECTOR, EMPTY_SELECTOR},
        },
    },
};
use colab_playground_core::mock::{MockAccount, MockScenario};
use gpui::TestAppContext;

use crate::support::{Options, TestApp};

const LISTING_FAILED: &str = "error-sessions";

fn two_accounts_nothing_running() -> MockScenario {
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

/// Opens the switch dialog from ada (active) to lin; how many unmanaged runtimes it was
/// given, if they could be listed.
fn ask_to_switch(app: &mut TestApp<'_>) -> Option<usize> {
    app.go(Route::Accounts);
    app.click(&switch_selector("lin@example.com"));
    match app.read(|s, _| s.dialog().cloned()) {
        Some(AccountDialog::Switch {
            impact: Load::Ready((impact, _)),
            ..
        }) => impact.unmanaged_left_running.map(|listed| listed.len()),
        other => panic!("expected switch dialog with impact, got {other:?}"),
    }
}

#[gpui::test]
fn a_complete_empty_listing_says_nothing_is_running(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    app.go(Route::Sessions);
    assert!(app.shown(EMPTY_SELECTOR));
    assert!(!app.shown(EMPTY_PARTIAL_SELECTOR));
}

#[gpui::test]
fn a_failed_listing_never_says_nothing_is_running(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::scenario(MockScenario::single()).fail(|f| f.runtimes_listing_fails = true),
    );
    app.go(Route::Sessions);
    assert!(app.shown(LISTING_FAILED));
    assert!(!app.shown(EMPTY_SELECTOR));
    assert!(!app.shown(EMPTY_PARTIAL_SELECTOR));
}

#[gpui::test]
fn a_partial_listing_says_only_the_listed_accounts_are_empty(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::scenario(two_accounts_nothing_running())
            .fail(|f| f.unlisted_accounts = vec!["lin@example.com".into()]),
    );
    app.go(Route::Sessions);
    let lin = app.read(|s, _| {
        s.accounts()
            .ready()
            .expect("accounts")
            .accounts
            .iter()
            .find(|a| a.email.as_deref() == Some("lin@example.com"))
            .expect("second account")
            .id
            .clone()
    });
    assert!(app.shown(&format!("error-sessions-account-{lin}")));
    assert!(app.shown(EMPTY_PARTIAL_SELECTOR));
    assert!(!app.shown(EMPTY_SELECTOR));
}

#[gpui::test]
fn a_listing_in_flight_never_says_nothing_is_running(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::scenario(MockScenario::single()).fail(|f| f.runtimes_listing_fails = true),
    );
    app.go(Route::Sessions);
    app.fail(|_| {});
    // A failed list goes back to loading while it is fetched again.
    app.update_and_draw(|s, cx| s.load_runtimes(cx));
    assert!(app.read(|s, _| s.runtimes().is_loading()));
    assert!(!app.shown(EMPTY_SELECTOR));
    assert!(!app.shown(LISTING_FAILED));
    app.settle();
    assert!(app.shown(EMPTY_SELECTOR));
}

#[gpui::test]
fn the_runtime_count_counts_every_account(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    assert_eq!(app.read(|s, _| s.usage_summary().known), 2);
    assert!(app.shown("summary runtimes 4"));
    assert!(!app.shown(RUNTIMES_INCOMPLETE_SELECTOR));
    assert!(!app.shown(RUNTIMES_UNCOUNTED_SELECTOR));
}

#[gpui::test]
fn without_any_usage_the_runtime_count_is_unknown(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, Options::default().fail(|f| f.usage_fetch_fails = true));
    assert_eq!(app.read(|s, _| s.usage_summary().known), 0);
    let unknown = app.text(keys::SUMMARY_UNKNOWN);
    assert!(app.shown(&format!("summary runtimes {unknown}")));
    assert!(!app.shown("summary runtimes 0"));
    assert!(!app.shown(RUNTIMES_INCOMPLETE_SELECTOR));
}

#[gpui::test]
fn an_account_without_usage_is_left_out_of_the_runtime_count_and_named(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    // A new account whose usage never loads: the others keep their last readings.
    app.fail(|f| f.usage_fetch_fails = true);
    app.go(Route::Accounts);
    app.click(ADD_SELECTOR);
    app.click("add-continue");
    app.fill(|i| i.code.clone(), "4/0AbCdEf");
    app.click("add-submit");
    let (uncounted, added) = app.read(|s, _| (s.uncounted_accounts(), s.active_email()));
    assert_eq!(uncounted, vec![added]);
    app.go(Route::Overview);
    assert!(app.shown("summary runtimes 4"));
    assert!(app.shown(RUNTIMES_INCOMPLETE_SELECTOR));
    assert!(app.shown(RUNTIMES_UNCOUNTED_SELECTOR));
}

#[gpui::test]
fn switching_away_from_an_idle_account_says_nothing_is_running(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, two_accounts_nothing_running());
    assert_eq!(ask_to_switch(&mut app), Some(0));
    assert!(app.shown(SWITCH_NOTHING_SELECTOR));
    assert!(!app.shown(SWITCH_UNMANAGED_UNKNOWN_SELECTOR));
    assert!(!app.shown(SWITCH_COLAB_MAY_END_SELECTOR));
}

#[gpui::test]
fn switching_never_says_nothing_is_running_when_the_runtimes_are_unknown(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::scenario(two_accounts_nothing_running()).fail(|f| {
            f.unlisted_accounts = vec!["ada@example.com".into()];
            f.usage_fetch_fails = true;
        }),
    );
    assert_eq!(ask_to_switch(&mut app), None);
    assert!(app.shown(SWITCH_UNMANAGED_UNKNOWN_SELECTOR));
    assert!(!app.shown(SWITCH_NOTHING_SELECTOR));
    assert!(!app.shown(SWITCH_COLAB_MAY_END_SELECTOR));

    app.click("switch-confirm");
    assert_eq!(
        app.read(|s, _| s.active_email()).as_deref(),
        Some("lin@example.com")
    );
}

#[gpui::test]
fn switching_never_lets_usage_stand_in_for_runtimes_it_could_not_list(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::default().fail(|f| f.unlisted_accounts = vec!["ada@example.com".into()]),
    );
    assert_eq!(app.read(|s, _| s.usage_summary().known), 2);
    assert_eq!(ask_to_switch(&mut app), None);
    assert!(app.shown(&switch_session_selector("a100-7f3a")));
    assert!(app.shown(SWITCH_UNMANAGED_UNKNOWN_SELECTOR));
    assert!(!app.shown(SWITCH_NOTHING_SELECTOR));
}
