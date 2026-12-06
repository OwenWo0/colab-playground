//! Accounts: adding (code, wrong code, cancel), switching with its impact, removing, the
//! keyring state and the switcher, over the headless mock.

use colab_playground::{
    i18n::{self, keys},
    route::Route,
    state::{AccountDialog, AddPhase, Load, Op, RemoveBlock, SignInStatus, sign_in_status},
    ui::{
        dialogs::SWITCH_COLAB_MAY_END_SELECTOR,
        pages::accounts::{ADD_SELECTOR, remove_selector, row_selector, switch_selector},
        sidebar::ACCOUNT_SLOT_SELECTOR,
    },
};
use colab_playground_core::{
    ErrorKind,
    accounts::AccountsView,
    host::ProbeReport,
    mock::{MockAccount, MockLoginFailure, MockScenario},
};
use gpui::TestAppContext;

use crate::support::{Options, TestApp};

fn dialog(app: &mut TestApp<'_>) -> Option<AccountDialog> {
    app.read(|s, _| s.dialog().cloned())
}

fn add_phase(app: &mut TestApp<'_>) -> Option<AddPhase> {
    match dialog(app) {
        Some(AccountDialog::Add(phase)) => Some(phase),
        _ => None,
    }
}

fn emails(app: &mut TestApp<'_>) -> Vec<String> {
    app.read(|s, _| {
        s.account_rows()
            .iter()
            .map(|r| r.account.email.clone().unwrap_or_default())
            .collect()
    })
}

fn active_email(app: &mut TestApp<'_>) -> Option<String> {
    app.read(|s, _| s.active_email())
}

fn paste_code(app: &mut TestApp<'_>, code: &str) {
    app.fill(|i| i.code.clone(), code);
}

/// Opens the dialog and gets as far as the code field.
fn start_adding(app: &mut TestApp<'_>) -> String {
    app.go(Route::Accounts);
    app.click(ADD_SELECTOR);
    assert_eq!(add_phase(app), Some(AddPhase::Intro));
    app.click("add-continue");
    let Some(AddPhase::Code { url }) = add_phase(app) else {
        panic!("expected code step, got {:?}", dialog(app));
    };
    url
}

#[gpui::test]
fn adding_an_account_opens_the_browser_and_signs_in_with_the_code(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::signed_out());
    assert_eq!(app.read(|s, _| s.sign_in_status()), SignInStatus::SignedOut);
    let url = start_adding(&mut app);
    assert_eq!(app.opened_url().as_deref(), Some(url.as_str()));
    assert!(app.shown("add-code-field"));
    paste_code(&mut app, "4/0AbCdEf");
    app.click("add-submit");
    assert!(dialog(&mut app).is_none());
    assert_eq!(emails(&mut app), ["user1@example.com"]);
    assert_eq!(active_email(&mut app).as_deref(), Some("user1@example.com"));
    let signed_in = app
        .cx
        .update(|_, cx| i18n::tr_args(cx, keys::ADD_DONE, &[("email", "user1@example.com")]));
    assert!(app.toasts().contains(&signed_in));
    assert!(app.shown(&row_selector("user1@example.com", true)));
}

#[gpui::test]
fn a_wrong_code_says_so_and_starting_again_gets_a_new_page(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::scenario(MockScenario::single())
            .fail(|f| f.login = Some(MockLoginFailure::InvalidCode)),
    );
    start_adding(&mut app);
    paste_code(&mut app, "not-the-code");
    app.click("add-submit");
    let Some(AddPhase::Failed { error }) = add_phase(&mut app) else {
        panic!("expected failure, got {:?}", dialog(&mut app));
    };
    assert_eq!(error.kind, ErrorKind::LoginInvalidCode);
    assert!(app.shown("error-add"));
    assert_eq!(active_email(&mut app).as_deref(), Some("ada@example.com"));

    app.fail(|_| {});
    app.click("add-start-again");
    assert!(matches!(add_phase(&mut app), Some(AddPhase::Code { .. })));
    paste_code(&mut app, "4/0good");
    app.click("add-submit");
    assert_eq!(emails(&mut app).len(), 2);
}

#[gpui::test]
fn closing_the_dialog_rolls_back_and_changes_nothing(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    start_adding(&mut app);
    app.click("dialog-cancel");
    assert!(dialog(&mut app).is_none());
    assert_eq!(emails(&mut app), ["ada@example.com"]);
    assert_eq!(active_email(&mut app).as_deref(), Some("ada@example.com"));
    assert!(!app.read(|s, _| s.is_busy(Op::Login)));
}

#[gpui::test]
fn a_click_outside_does_not_throw_a_started_sign_in_away(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    app.go(Route::Accounts);
    app.click(ADD_SELECTOR);
    app.click_outside_dialog();
    assert!(dialog(&mut app).is_none());

    let url = start_adding(&mut app);
    // As on coming back from the browser.
    app.click_outside_dialog();
    assert_eq!(add_phase(&mut app), Some(AddPhase::Code { url }));
    // Drawn while the code is sent: a headless backend call runs to its end only at the next
    // settle, which comes after the click has been handled.
    app.update_and_draw(|s, cx| s.submit_code("4/0AbCdEf".into(), cx));
    assert!(matches!(
        add_phase(&mut app),
        Some(AddPhase::Submitting { .. })
    ));
    app.click_outside_dialog();
    assert!(dialog(&mut app).is_none());
    assert_eq!(emails(&mut app).len(), 2);
    assert_eq!(active_email(&mut app).as_deref(), Some("user2@example.com"));
}

#[gpui::test]
fn switching_shows_what_keeps_running_then_switches(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.go(Route::Accounts);
    app.click(&switch_selector("lin@example.com"));
    let Some(AccountDialog::Switch { impact, .. }) = dialog(&mut app) else {
        panic!("expected switch dialog");
    };
    let Load::Ready((impact, _)) = impact else {
        panic!("expected impact, got {impact:?}");
    };
    let running: Vec<_> = impact
        .sessions_left_running
        .iter()
        .map(|s| &s.name)
        .collect();
    assert_eq!(running.len(), 2, "{running:?}");
    assert!(running.iter().any(|n| n.as_str() == "a100-7f3a"));
    assert!(app.shown("switch-impact"));
    assert!(app.shown(SWITCH_COLAB_MAY_END_SELECTOR));
    assert_eq!(active_email(&mut app).as_deref(), Some("ada@example.com"));

    app.click("switch-confirm");
    assert!(dialog(&mut app).is_none());
    assert_eq!(active_email(&mut app).as_deref(), Some("lin@example.com"));
    assert!(app.shown(&row_selector("lin@example.com", true)));
}

#[gpui::test]
fn the_switcher_in_the_sidebar_opens_the_same_confirmation(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.click(ACCOUNT_SLOT_SELECTOR);
    app.click("menu-row-lin@example.com");
    assert!(matches!(
        dialog(&mut app),
        Some(AccountDialog::Switch { .. })
    ));
}

#[gpui::test]
fn removing_an_account_asks_first_and_the_active_one_cannot_go(cx: &mut TestAppContext) {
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
        runtimes: vec![],
    };
    let mut app = TestApp::scenario(cx, scenario);
    app.go(Route::Accounts);
    let blocks: Vec<_> = app.read(|s, _| s.account_rows().iter().map(|r| r.remove_block).collect());
    assert_eq!(blocks, [Some(RemoveBlock::Active), None]);
    app.click(&remove_selector("ada@example.com"));
    assert!(dialog(&mut app).is_none());

    app.click(&remove_selector("lin@example.com"));
    assert!(matches!(
        dialog(&mut app),
        Some(AccountDialog::Remove { .. })
    ));
    app.click("remove-confirm");
    assert!(dialog(&mut app).is_none());
    assert_eq!(emails(&mut app), ["ada@example.com"]);
}

#[gpui::test]
fn an_account_with_runtimes_cannot_be_removed_yet(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    let lin = app.read(|s, _| {
        s.account_rows()
            .into_iter()
            .find(|r| r.account.email.as_deref() == Some("lin@example.com"))
            .map(|r| r.remove_block)
    });
    assert_eq!(lin, Some(Some(RemoveBlock::Running)));
}

#[gpui::test]
fn an_unreachable_keyring_is_explained_and_checked_again(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::default().fail(|f| f.keyring_unavailable = true),
    );
    assert!(matches!(
        app.read(|s, _| s.sign_in_status()),
        SignInStatus::KeyringUnavailable(_)
    ));
    app.go(Route::Accounts);
    assert!(app.shown("accounts-keyring"));

    app.fail(|_| {});
    app.click("keyring-again");
    assert_eq!(active_email(&mut app).as_deref(), Some("ada@example.com"));
}

#[test]
fn a_signed_in_but_unsaved_cli_account_is_offered_for_saving() {
    let probe = Load::Ready(ProbeReport {
        colab: Some("/usr/bin/colab".into()),
        ..ProbeReport::default()
    });
    let view = AccountsView {
        accounts: vec![],
        active: None,
        has_token: true,
        unadopted: true,
        active_email: Some("eve@example.com".into()),
        recovered_pending_add: false,
    };
    assert_eq!(
        sign_in_status(&probe, &Load::Ready(view.clone())),
        SignInStatus::Unadopted {
            email: Some("eve@example.com".into())
        }
    );
    let signed_out = AccountsView {
        has_token: false,
        unadopted: false,
        active_email: None,
        ..view
    };
    assert_eq!(
        sign_in_status(&probe, &Load::Ready(signed_out)),
        SignInStatus::SignedOut
    );
    assert_eq!(
        sign_in_status(&Load::Ready(ProbeReport::default()), &Load::Idle),
        SignInStatus::NeedsCli
    );
}
