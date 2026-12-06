//! The update check and installing an update, over the headless mock: it answers from its
//! switches, never makes an HTTP request and never replaces a file (`MockBackend` counts what
//! it was asked).

use std::time::Duration;

use colab_playground::{
    i18n::keys,
    route::Route,
    state::{Overlay, POLL_CHECK, UPDATE_INTERVAL, UpdateCheck, UpdatePhase},
    ui::{
        overlays::{UPDATE_CONFIRM, UPDATE_OPEN_PAGE, UPDATE_QUIT, UPDATE_RETRY, progress_line},
        pages::{
            UPDATE_NOTICE_INSTALL, UPDATE_NOTICE_NOTES, UPDATE_NOTICE_OPEN, UPDATE_NOTICE_SELECTOR,
            settings::{UPDATE_CHECK_SELECTOR, UPDATE_INSTALL_SELECTOR, UPDATE_OPEN_SELECTOR},
        },
        sidebar::UPDATE_MARK_SELECTOR,
    },
};
use colab_playground_core::{
    mock::{MockFailures, mock_app_folder},
    update::{self, Version},
    updater::{SelfUpdate, Unsupported, UpdateProgress},
};
use gpui::TestAppContext;

use crate::support::{Options, TestApp};

/// The version the mock announces: the next patch of this build.
fn next_version() -> String {
    let current = Version::parse(update::CURRENT_VERSION).expect("semver");
    format!("{}.{}.{}", current.major, current.minor, current.patch + 1)
}

/// Moves the backend clock on by `by`, then lets the poller wake once (stepping the UI clock
/// through a whole day of five-second wakes would only repeat the same check).
fn later(app: &mut TestApp<'_>, by: Duration) {
    app.clock.advance(by);
    app.advance(POLL_CHECK);
}

fn with_available(f: impl FnOnce(&mut MockFailures)) -> Options {
    Options::default().fail(|failures| {
        failures.update_available = true;
        f(failures);
    })
}

/// The app with a newer release announced, the confirmation open from the banner.
fn confirming(cx: &mut TestAppContext, f: impl FnOnce(&mut MockFailures)) -> TestApp<'_> {
    let mut app = TestApp::with(cx, with_available(f));
    app.advance(POLL_CHECK);
    app.click(UPDATE_NOTICE_INSTALL);
    assert!(app.shown("update-phase confirm"));
    app
}

fn phase(app: &mut TestApp<'_>) -> Option<UpdatePhase> {
    app.read(|s, _| s.update_prompt().map(|p| p.phase.clone()))
}

#[gpui::test]
fn a_found_release_is_announced_once_and_stays_marked(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, with_available(|_| {}));
    assert_eq!(app.mock.update_checks(), 0);
    app.advance(POLL_CHECK);
    assert_eq!(app.mock.update_checks(), 1);
    let version = next_version();
    assert!(app.shown(UPDATE_NOTICE_SELECTOR));
    assert!(app.shown(UPDATE_MARK_SELECTOR));
    assert_eq!(
        app.saved_settings().and_then(|s| s.update_latest),
        Some(version.clone())
    );

    assert!(app.shown(UPDATE_NOTICE_INSTALL));
    assert!(!app.shown(UPDATE_NOTICE_OPEN));
    app.click(UPDATE_NOTICE_NOTES);
    assert_eq!(app.opened_url(), update::this_app_release_page(&version));
    assert_eq!(app.mock.update_installs(), 0);
    app.click("update-notice-dismiss");
    assert!(!app.shown(UPDATE_NOTICE_SELECTOR));
    assert!(app.shown(UPDATE_MARK_SELECTOR));
    assert_eq!(
        app.saved_settings().and_then(|s| s.update_dismissed),
        Some(version)
    );
}

#[gpui::test]
fn after_a_restart_the_dismissed_release_is_not_announced_again(cx: &mut TestAppContext) {
    let version = next_version();
    // What the earlier run saved: release found, then dismissed.
    let saved = format!(r#"{{ "update_latest": "{version}", "update_dismissed": "{version}" }}"#);
    let mut app = TestApp::with(cx, with_available(|_| {}).settings(saved));
    assert!(app.shown(UPDATE_MARK_SELECTOR));
    app.advance(POLL_CHECK);
    assert_eq!(app.mock.update_checks(), 1);
    assert!(app.shown(UPDATE_MARK_SELECTOR));
    assert!(!app.shown(UPDATE_NOTICE_SELECTOR));
}

#[gpui::test]
fn with_automatic_checks_off_nothing_is_asked(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        with_available(|_| {}).settings(r#"{ "check_updates": false }"#),
    );
    app.advance(POLL_CHECK);
    later(&mut app, Duration::from_secs(25 * 3600));
    assert_eq!(app.mock.update_checks(), 0);
    assert!(!app.shown(UPDATE_NOTICE_SELECTOR));
}

#[gpui::test]
fn a_manual_check_shows_each_state(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::default().settings(r#"{ "check_updates": false }"#),
    );
    app.go(Route::Settings);
    assert!(app.shown("update-status idle"));

    app.update(|s, cx| {
        s.check_updates_now(cx);
        assert_eq!(s.update_check(), &UpdateCheck::Checking);
    });
    assert!(app.shown("update-status up-to-date"));

    app.fail(|f| f.update_check_fails = true);
    app.click(UPDATE_CHECK_SELECTOR);
    assert!(app.shown("update-status failed"));
    let failed = app.text(keys::UPDATE_FAILED_TITLE);
    assert!(app.toasts().contains(&failed));

    app.fail(|f| f.update_available = true);
    app.click(UPDATE_CHECK_SELECTOR);
    assert!(app.shown("update-status available"));
    assert!(app.shown(UPDATE_INSTALL_SELECTOR));
    assert!(!app.shown(UPDATE_OPEN_SELECTOR));
    assert_eq!(app.mock.update_checks(), 3);
}

#[gpui::test]
fn an_automatic_failure_stays_quiet(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, Options::default().fail(|f| f.update_check_fails = true));
    app.advance(POLL_CHECK);
    assert_eq!(app.mock.update_checks(), 1);
    let failed = app.text(keys::UPDATE_FAILED_TITLE);
    assert!(!app.toasts().contains(&failed));
    app.go(Route::Settings);
    assert!(app.shown("update-status failed"));
    later(&mut app, Duration::from_secs(600));
    assert_eq!(app.mock.update_checks(), 1);

    app.fail(|f| f.update_available = true);
    later(&mut app, Duration::from_secs(3600));
    assert_eq!(app.mock.update_checks(), 2);
    assert!(app.shown(UPDATE_MARK_SELECTOR));
    later(&mut app, Duration::from_secs(3600));
    assert_eq!(app.mock.update_checks(), 2);
}

#[gpui::test]
fn it_checks_at_start_then_once_a_day(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.advance(POLL_CHECK);
    assert_eq!(app.mock.update_checks(), 1);
    later(&mut app, Duration::from_secs(3600));
    assert_eq!(app.mock.update_checks(), 1);
    later(&mut app, UPDATE_INTERVAL);
    assert_eq!(app.mock.update_checks(), 2);
}

#[gpui::test]
fn download_and_restart_says_what_a_restart_affects_before_anything_starts(
    cx: &mut TestAppContext,
) {
    let mut app = confirming(cx, |_| {});
    for consequence in ["forwards", "billing", "auto-stop"] {
        assert!(app.shown(&format!("update-consequence {consequence}")));
    }
    assert!(!app.shown("update-blocked"));
    assert_eq!(app.mock.update_installs(), 0);
    app.click("overlay-cancel");
    assert_eq!(phase(&mut app), None);
    assert_eq!(app.mock.update_installs(), 0);
    assert!(app.shown(UPDATE_NOTICE_SELECTOR));
}

#[gpui::test]
fn each_step_shows_what_happens_now_and_cancel_until_installing(cx: &mut TestAppContext) {
    let mut app = confirming(cx, |_| {});
    app.update_and_draw(|s, cx| {
        s.confirm_update(cx);
        assert!(s.update_cancellable());
    });
    assert!(app.shown("update-phase preparing"));
    let mib = 1024 * 1024;
    app.update_and_draw(|s, cx| {
        s.apply_update_progress(
            UpdateProgress::Downloading {
                received: 15 * mib,
                total: Some(30 * mib),
            },
            cx,
        )
    });
    assert!(app.shown("update-phase downloading"));
    assert!(app.shown("update-steps"));
    let line = app.read(|s, cx| progress_line(&s.update_prompt().unwrap().phase, false, cx));
    assert_eq!(line.text.as_ref(), "Downloading… 15.0 MB of 30.0 MB");
    assert_eq!(line.share, Some(0.5));
    assert_eq!(line.step, 0);
    app.update_and_draw(|s, cx| s.apply_update_progress(UpdateProgress::Verifying, cx));
    assert!(app.shown("update-phase verifying"));
    assert!(app.read(|s, _| s.update_cancellable()));
    app.update_and_draw(|s, cx| s.apply_update_progress(UpdateProgress::Installing, cx));
    assert!(app.shown("update-phase installing"));
    assert!(!app.read(|s, _| s.update_cancellable()));
    app.update_and_draw(|s, cx| {
        s.close_overlay(cx);
        s.request_quit(cx);
        assert!(s.update_prompt().is_some() && !s.quit_approved());
    });
    app.settle();
    assert_eq!(app.mock.update_installs(), 1);
}

#[gpui::test]
fn the_demo_simulates_the_update_and_keeps_running(cx: &mut TestAppContext) {
    let mut app = confirming(cx, |_| {});
    app.click(UPDATE_CONFIRM);
    assert_eq!(app.mock.update_installs(), 1);
    assert_eq!(phase(&mut app), None);
    let simulated = app.text(keys::UPDATE_SIMULATED_TITLE);
    assert!(app.toasts().contains(&simulated));
    assert!(!app.read(|s, _| s.quit_approved()));
    assert_eq!(app.mock.update_relaunches(), 0);
}

#[gpui::test]
fn settings_about_offers_the_same_action(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, with_available(|_| {}));
    app.advance(POLL_CHECK);
    app.go(Route::Settings);
    assert!(app.shown("update-status available"));
    app.click(UPDATE_INSTALL_SELECTOR);
    assert!(app.shown("update-phase confirm"));
}

#[gpui::test]
fn a_cancelled_download_changes_nothing(cx: &mut TestAppContext) {
    let mut app = confirming(cx, |_| {});
    // Preparing, then three download steps in.
    app.cancel_switch.arm(4);
    app.click(UPDATE_CONFIRM);
    assert_eq!(phase(&mut app), None);
    assert_eq!(app.mock.update_installs(), 0);
    assert_eq!(app.saved_settings().and_then(|s| s.update_unverified), None);
    assert!(app.shown(UPDATE_NOTICE_INSTALL));
}

#[gpui::test]
fn a_click_outside_closes_the_confirmation_but_never_cancels_the_download(cx: &mut TestAppContext) {
    let mut app = confirming(cx, |_| {});
    app.click_outside_dialog();
    assert_eq!(phase(&mut app), None);
    assert_eq!(app.mock.update_installs(), 0);

    app.click(UPDATE_NOTICE_INSTALL);
    // Drawn while it downloads: a headless backend call runs to its end only at the next
    // settle, which comes after the click has been handled.
    app.update_and_draw(|s, cx| s.confirm_update(cx));
    assert!(app.shown("update-phase preparing"));
    app.click_outside_dialog();
    assert_eq!(app.mock.update_installs(), 1);
    let simulated = app.text(keys::UPDATE_SIMULATED_TITLE);
    assert!(app.toasts().contains(&simulated));
}

#[gpui::test]
fn escape_cancels_the_download_as_cancel_does(cx: &mut TestAppContext) {
    let mut app = confirming(cx, |_| {});
    app.update_and_draw(|s, cx| s.confirm_update(cx));
    app.press("escape");
    assert_eq!(phase(&mut app), None);
    assert_eq!(app.mock.update_installs(), 0);
    assert!(app.shown(UPDATE_NOTICE_INSTALL));
}

#[gpui::test]
fn the_dialog_opens_again_only_once_a_cancelled_download_has_returned(cx: &mut TestAppContext) {
    // The demo scenario has runtimes billing, so a quit asks first.
    let mut app = confirming(cx, |_| {});
    app.update_and_draw(|s, cx| {
        s.confirm_update(cx);
        s.request_quit(cx);
        assert!(matches!(s.overlay(), Some(Overlay::Quit(_))));
        s.close_overlay(cx);
        s.begin_update(cx);
        assert!(s.update_prompt().is_none());
    });
    app.settle();
    assert_eq!(app.mock.update_installs(), 0);
    app.click(UPDATE_NOTICE_INSTALL);
    assert!(app.shown("update-phase confirm"));
}

#[gpui::test]
fn a_cancel_once_the_new_version_is_being_put_in_place_does_not_stop_it(cx: &mut TestAppContext) {
    // 1 prepare + 16 download + 1 verify + 1 install waits in the mock simulation.
    let mut app = confirming(cx, |_| {});
    app.cancel_switch.arm(18);
    app.click(UPDATE_CONFIRM);
    assert_eq!(phase(&mut app), None);
    assert_eq!(app.mock.update_installs(), 0);
    app.click(UPDATE_NOTICE_INSTALL);
    app.cancel_switch.arm(19);
    app.click(UPDATE_CONFIRM);
    assert_eq!(app.mock.update_installs(), 1);
}

#[gpui::test]
fn only_the_release_the_dialog_names_is_installed(cx: &mut TestAppContext) {
    let current = Version::parse(update::CURRENT_VERSION).expect("semver");
    let saved = format!("{}.{}.{}", current.major, current.minor, current.patch + 2);
    let mut app = TestApp::with(
        cx,
        with_available(|_| {}).settings(format!(
            r#"{{ "check_updates": false, "update_latest": "{saved}" }}"#
        )),
    );
    app.go(Route::Settings);
    app.click(UPDATE_INSTALL_SELECTOR);
    let named =
        |app: &mut TestApp<'_>| app.read(|s, _| s.update_prompt().map(|p| p.version.clone()));
    assert_eq!(named(&mut app), Some(saved));
    // A check finds another release while the dialog is open.
    app.update(|s, cx| s.check_updates_now(cx));
    app.click(UPDATE_CONFIRM);
    assert_eq!(app.mock.update_installs(), 0);
    assert!(app.shown("update-phase confirm"));
    assert_eq!(named(&mut app), Some(next_version()));
    app.click(UPDATE_CONFIRM);
    assert_eq!(app.mock.update_installs(), 1);
}

#[gpui::test]
fn an_unverified_download_is_not_installed_and_never_offered_by_hand(cx: &mut TestAppContext) {
    let mut app = confirming(cx, |f| f.update_unverified = true);
    app.click(UPDATE_CONFIRM);
    assert!(app.shown("update-phase failed unverified"));
    assert!(!app.shown(UPDATE_OPEN_PAGE));
    assert!(!app.shown(UPDATE_RETRY));
    assert_eq!(app.mock.update_installs(), 0);
    assert_eq!(
        app.saved_settings().and_then(|s| s.update_unverified),
        Some(next_version())
    );
    app.click("overlay-cancel");
    assert!(!app.shown(UPDATE_NOTICE_SELECTOR));
    app.go(Route::Settings);
    assert!(app.shown("update-status unverified"));
    assert!(!app.shown(UPDATE_OPEN_SELECTOR));
    app.update(|s, cx| s.open_update_page(cx));
    assert_eq!(app.opened_url(), None);
}

#[gpui::test]
fn after_a_restart_an_unverified_release_stays_unoffered(cx: &mut TestAppContext) {
    let version = next_version();
    let saved = format!(r#"{{ "update_latest": "{version}", "update_unverified": "{version}" }}"#);
    let mut app = TestApp::with(
        cx,
        Options::default()
            .fail(|f| f.update_unsupported = true)
            .settings(saved),
    );
    assert!(!app.shown(UPDATE_NOTICE_SELECTOR));
    app.go(Route::Settings);
    assert!(app.shown("update-status unverified"));
    assert!(!app.shown(UPDATE_OPEN_SELECTOR));
}

#[gpui::test]
fn a_failed_download_or_install_keeps_this_version_and_offers_the_way_on(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, with_available(|_| {}));
    app.advance(POLL_CHECK);
    for fail in [
        (|f: &mut MockFailures| f.update_download_fails = true) as fn(&mut MockFailures),
        |f| f.update_install_fails = true,
    ] {
        app.fail(|f| {
            f.update_available = true;
            fail(f);
        });
        app.click(UPDATE_NOTICE_INSTALL);
        app.click(UPDATE_CONFIRM);
        assert!(app.shown("update-phase failed error"));
        assert_eq!(app.mock.update_installs(), 0);
        app.click(UPDATE_OPEN_PAGE);
        assert_eq!(
            app.opened_url(),
            update::this_app_release_page(&next_version())
        );
        app.click("overlay-cancel");
    }
    app.fail(|f| f.update_available = true);
    app.click(UPDATE_NOTICE_INSTALL);
    app.fail(|f| {
        f.update_available = true;
        f.update_install_fails = true;
    });
    app.click(UPDATE_CONFIRM);
    app.fail(|f| f.update_available = true);
    app.click(UPDATE_RETRY);
    assert_eq!(app.mock.update_installs(), 1);
}

#[gpui::test]
fn a_copy_that_cannot_replace_itself_says_why_and_offers_the_download_page(
    cx: &mut TestAppContext,
) {
    let mut app = TestApp::with(cx, with_available(|f| f.update_unsupported = true));
    app.advance(POLL_CHECK);
    assert_eq!(
        app.read(|s, _| s.self_update().cloned()),
        Some(SelfUpdate::Unsupported(Unsupported::NotWritable {
            folder: mock_app_folder().to_owned()
        }))
    );
    assert!(app.shown(UPDATE_NOTICE_OPEN));
    assert!(!app.shown(UPDATE_NOTICE_INSTALL));
    app.update(|s, cx| s.begin_update(cx));
    assert_eq!(phase(&mut app), None);
    app.go(Route::Settings);
    assert!(app.shown("update-status available-manual"));
    assert!(app.shown(UPDATE_OPEN_SELECTOR));
    assert!(!app.shown(UPDATE_INSTALL_SELECTOR));
    app.click(UPDATE_OPEN_SELECTOR);
    assert_eq!(
        app.opened_url(),
        update::this_app_release_page(&next_version())
    );
}

#[gpui::test]
fn updating_waits_while_a_deployment_runs(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, with_available(|_| {}));
    app.advance(POLL_CHECK);
    app.go(Route::Plugins);
    app.click("plugin-run llama-cpp");
    app.update_and_draw(|s, cx| {
        s.edit_run_form(|f| f.existing = Some("a100-7f3a".into()), cx);
        s.start_run(
            vec![("repo".into(), "unsloth/Qwen3-0.6B-GGUF".into())],
            String::new(),
            cx,
        );
        s.begin_update(cx);
        assert_eq!(s.update_block(), Some(keys::UPDATE_BLOCKED_RUN));
        s.confirm_update(cx);
        assert!(matches!(
            s.update_prompt().map(|p| &p.phase),
            Some(UpdatePhase::Confirm)
        ));
    });
    assert!(app.shown("update-blocked"));
    app.settle();
    assert_eq!(app.mock.update_installs(), 0);
}

#[gpui::test]
fn the_restart_quits_without_asking_again_once_the_update_is_in_place(cx: &mut TestAppContext) {
    // The demo scenario has runtimes billing, which would otherwise open the quit prompt.
    let mut app = confirming(cx, |f| f.update_relaunch = true);
    app.click(UPDATE_CONFIRM);
    assert_eq!(app.mock.update_installs(), 1);
    assert_eq!(app.mock.update_relaunches(), 1);
    assert!(app.read(|s, _| s.quit_approved()));
    assert!(!matches!(app.overlay(), Some(Overlay::Quit(_))));
}

#[gpui::test]
fn when_the_new_version_cannot_be_started_the_app_says_so_and_stays(cx: &mut TestAppContext) {
    let mut app = confirming(cx, |f| {
        f.update_relaunch = true;
        f.update_relaunch_fails = true;
    });
    app.click(UPDATE_CONFIRM);
    assert!(app.shown("update-phase restart-failed"));
    assert!(!app.read(|s, _| s.quit_approved()));
    app.click(UPDATE_QUIT);
    assert!(matches!(app.overlay(), Some(Overlay::Quit(_))));
}
