//! Plugins over the headless mock: quick deploy to a ready endpoint, a run failing at a stage,
//! installing from a fixture folder (with the confirmation), a folder that fails to load,
//! choosing what the Overview shows, secrets staying secret, and the link to the community list.

use std::path::PathBuf;

use colab_playground::{
    i18n::{self, keys},
    route::Route,
    settings::LanguagePref,
    state::{
        InstallPrompt, Load, Op, Overlay, PluginView, RUN_LOG_LINES_KEPT, RunPhase, TargetLost,
    },
    ui::{
        overlays::{INSTALL_CONFIRM, REMOVE_CONFIRM, STOP_CONFIRM},
        pages::{
            overview::{INSTALL_SELECTOR, QUICK_DEPLOY_SELECTOR, deploy_selector},
            plugins::{
                COMMUNITY_LINK, COMMUNITY_PLUGINS_PAGE, ENDPOINT_SELECTOR, INSTALL_CHECK,
                RUN_DRIVE, RUN_DRIVE_STEP, RUN_SESSION_UNKNOWN_SELECTOR, RUN_START, RUN_STOP,
                RUN_TARGET_DRIVE, check_failed_selector, failed_selector, hf_result_selector,
                overview_selector, plugin_selector, remove_failed_selector, run_selector,
            },
        },
    },
};
use colab_playground_core::{
    Error, ErrorKind,
    accounts::AccountId,
    backend::{Backend, PluginRunEvent, PluginRunOutcome, RuntimeRef},
    drive::DriveStep,
    mock::{LEFT_RUNNING_SESSION, MOCK_DRIVE_FOLDER, MockRuntime, MockScenario, UNLOADABLE_PLUGIN},
    plugins::InputValue,
    provision::ProvisionEvent,
    quant::{INPUT_QUANT, QUANT_AUTO},
    sessions::Accelerator,
    tunnel::TunnelState,
    vm::RunState,
};
use gpui::TestAppContext;

use crate::support::{Options, TestApp};

const REPO: &str = "unsloth/Qwen3-0.6B-GGUF";
const TARGET_ENDED: &str = "run-target-ended";

const DRIVE_MANIFEST: &str = r#"api = 1
id = "drive-demo"
version = "0.1.0"
needs = ["drive"]

[name]
en = "Back up to Drive"

[provision]
accelerator = "NONE"

[run]
script = "run.sh"

[[stages]]
id = "copy"
[stages.label]
en = "Copy the files"
"#;

const FIXTURE_MANIFEST: &str = r#"api = 1
id = "hello-web"
version = "0.2.0"
needs = ["hf_token"]

[name]
en = "Hello web server"
zh-CN = "你好网页服务"
zh-TW = "你好網頁服務"

[description]
en = "Serves a page that says hello."

[[inputs]]
id = "greeting"
type = "text"
default = "hello"
[inputs.label]
en = "Greeting"

[run]
script = "run.sh"

[[stages]]
id = "start"
[stages.label]
en = "Start"

[[endpoints]]
id = "web"
port = 9000
[endpoints.label]
en = "Web page"
"#;

fn run_phase(app: &mut TestApp<'_>) -> Option<RunPhase> {
    app.read(|s, _| s.plugin_run().map(|r| r.phase.clone()))
}

fn ready_run(app: &mut TestApp<'_>) -> PluginRunOutcome {
    match run_phase(app) {
        Some(RunPhase::Ready(outcome)) => *outcome,
        other => panic!("expected ready run, got {other:?}"),
    }
}

fn failed_run(app: &mut TestApp<'_>) -> Error {
    match run_phase(app) {
        Some(RunPhase::Failed(error)) => error,
        other => panic!("expected failed run, got {other:?}"),
    }
}

fn forwards(app: &mut TestApp<'_>) -> Vec<(u16, TunnelState)> {
    app.read(|s, _| {
        s.tunnels()
            .map(|t| (t.spec.remote_port, t.state.clone()))
            .collect()
    })
}

fn fill_field(app: &mut TestApp<'_>, id: &str, value: &str) {
    app.fill(|i| i.field(id).expect("run field"), value);
}

fn field_text(app: &mut TestApp<'_>, id: &str) -> String {
    app.read_root(|r, cx| {
        r.inputs()
            .field(id)
            .map(|f| f.read(cx).text().to_owned())
            .unwrap_or_default()
    })
}

fn fixture_dir(manifest: &str, script: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("fixture folder");
    std::fs::write(dir.path().join("plugin.toml"), manifest).expect("manifest");
    std::fs::write(dir.path().join("run.sh"), script).expect("script");
    dir
}

fn hello_fixture() -> tempfile::TempDir {
    fixture_dir(FIXTURE_MANIFEST, "#!/bin/bash\necho hello\n")
}

fn install_fixture(app: &mut TestApp<'_>, dir: &tempfile::TempDir) {
    app.go(Route::Plugins);
    let folder = dir.path().display().to_string();
    app.fill(|i| i.plugin_source.clone(), &folder);
    app.click(INSTALL_CHECK);
    app.click(INSTALL_CONFIRM);
}

/// Quick deploy from the Overview: the run form opens pre-filled.
fn open_deploy_form(app: &mut TestApp<'_>) {
    assert!(app.shown(&deploy_selector("llama-cpp")));
    app.click(&deploy_selector("llama-cpp"));
    assert_eq!(app.route(), Route::Plugins);
    assert_eq!(app.read(|s, _| s.plugin_view()), PluginView::Form);
    let quant = app.read(|s, _| s.run_form()?.values.get(INPUT_QUANT).cloned());
    assert_eq!(quant, Some(InputValue::Text(QUANT_AUTO.into())));
}

fn open_deploy_form_from_plugins(app: &mut TestApp<'_>) {
    app.click("plugin-run llama-cpp");
    assert_eq!(app.read(|s, _| s.plugin_view()), PluginView::Form);
}

/// Installs a plugin that asks for Google Drive and opens its run form; the folder is removed
/// when what this returns is dropped.
fn open_drive_form(app: &mut TestApp<'_>) -> tempfile::TempDir {
    let dir = fixture_dir(DRIVE_MANIFEST, "ls \"$PLUGIN_DRIVE_DIR\"\n");
    install_fixture(app, &dir);
    app.click(&run_selector("drive-demo"));
    assert_eq!(app.read(|s, _| s.plugin_view()), PluginView::Form);
    dir
}

fn drive_switch_on(app: &mut TestApp<'_>) -> Option<bool> {
    app.read(|s, _| s.run_form().map(|f| f.drive))
}

fn new_session_name(app: &mut TestApp<'_>) -> String {
    app.read_root(|r, cx| r.inputs().run_session_name.read(cx).text().to_owned())
}

/// Allows access as the user would, at the first `times` consent pages a run on `session`
/// waits on.
fn allow_drive_access(app: &mut TestApp<'_>, session: String, times: usize) {
    let mock = app.mock.clone();
    let account = app
        .read(|s, _| s.accounts().ready().and_then(|v| v.active.clone()))
        .expect("active account");
    let mut allowed = 0;
    app.wait_hook.set(move || {
        if mock.confirm_drive_access(&account, &session).is_ok() {
            allowed += 1;
        }
        allowed == times
    });
}

fn drive_step(app: &mut TestApp<'_>) -> Option<DriveStep> {
    app.read(|s, _| s.plugin_run()?.drive.as_ref().map(|d| d.step.clone()))
}

/// The run's log as the app keeps it: how many lines, the oldest and the newest.
fn log_ends(app: &mut TestApp<'_>) -> (usize, String, String) {
    app.read(|s, _| {
        let log = &s.plugin_run().expect("run").log;
        let mut lines = log.lines();
        let oldest = lines.next().unwrap_or_default().to_owned();
        let newest = lines.next_back().unwrap_or_default().to_owned();
        (log.len(), oldest, newest)
    })
}

/// The copies the mock backend has staged of the plugin `id`. Tests share its staging folder,
/// so a test looks for an id that only it installs.
fn staged_copies(id: &str) -> Vec<PathBuf> {
    let staging =
        std::env::temp_dir().join(format!("colab-playground-mock-{}", std::process::id()));
    let Ok(entries) = std::fs::read_dir(staging) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|dir| {
            std::fs::read_to_string(dir.join("plugin.toml"))
                .is_ok_and(|m| m.contains(&format!("id = \"{id}\"")))
        })
        .collect()
}

fn lin_id(app: &mut TestApp<'_>) -> AccountId {
    app.read(|s, _| {
        s.accounts()
            .ready()?
            .accounts
            .iter()
            .find(|a| a.email.as_deref() == Some("lin@example.com"))
            .map(|a| a.id.clone())
    })
    .expect("lin@example.com")
}

/// Makes the demo's second account the active one.
fn switch_to_lin(app: &mut TestApp<'_>) {
    let lin = lin_id(app);
    app.update(|s, cx| s.request_switch(lin, cx));
    app.update(|s, cx| s.confirm_switch(cx));
}

/// The run form on the demo's managed session, and that session.
fn form_on_a100(app: &mut TestApp<'_>) -> RuntimeRef {
    app.go(Route::Plugins);
    app.click("plugin-run llama-cpp");
    let picked = app
        .read(|s, _| {
            s.runtimes()
                .ready()?
                .runtimes
                .iter()
                .find(|r| r.id.name.as_deref() == Some("a100-7f3a"))
                .map(|r| r.id.clone())
        })
        .expect("a100-7f3a");
    app.update(|s, cx| s.pick_run_target(Some("a100-7f3a".into()), cx));
    picked
}

fn form_target(app: &mut TestApp<'_>) -> Option<String> {
    app.read(|s, _| s.run_form()?.existing.clone())
}

fn target_lost(app: &mut TestApp<'_>) -> Option<TargetLost> {
    app.read(|s, _| s.run_form()?.target_lost.clone())
}

#[gpui::test]
fn quick_deploy_runs_to_a_ready_endpoint(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    open_deploy_form(&mut app);

    // Search, pick a result, see which quantisation fits.
    app.fill(|i| i.hf_query.clone(), "qwen3");
    app.click("hf-search");
    assert!(app.shown(&hf_result_selector(REPO)), "search results");
    app.click(&hf_result_selector(REPO));
    assert_eq!(
        app.read(|s, _| s.run_form()?.hf.repo.clone()).as_deref(),
        Some(REPO)
    );
    assert!(app.shown("quant-preview 40960"), "an A100 can be 40 GB…");
    assert!(app.shown("quant-preview 81920"), "…or 80 GB");

    app.click(RUN_START);
    let outcome = ready_run(&mut app);
    assert_eq!(app.read(|s, _| s.plugin_view()), PluginView::Run);
    assert!(!outcome.endpoints.is_empty());
    let endpoint = &outcome.endpoints[0];
    assert!(app.shown(&format!("{ENDPOINT_SELECTOR} {}", endpoint.id)));
    assert_eq!(
        forwards(&mut app),
        [(endpoint.remote_port, TunnelState::Up)]
    );
    assert_eq!(
        app.read(|s, _| s.plugin_run()?.status.as_ref().map(|st| st.state)),
        Some(RunState::Ready)
    );
}

#[gpui::test]
fn a_deployment_left_running_comes_back_after_a_restart(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::left_running());
    assert_eq!(app.route(), Route::Overview);
    let outcome = ready_run(&mut app);
    let (session, provisions, logged) = app.read(|s, _| {
        let run = s.plugin_run().expect("run");
        (run.session.clone(), run.provisions, run.log.len())
    });
    assert_eq!(session.as_deref(), Some(LEFT_RUNNING_SESSION));
    assert!(provisions);
    assert!(logged > 0);
    assert!(
        app.toasts()
            .iter()
            .any(|t| t.contains("Reconnected to") && t.contains(LEFT_RUNNING_SESSION))
    );

    // Its endpoint is forwarded again and has its card on the run view.
    let endpoint = &outcome.endpoints[0];
    assert_eq!(
        forwards(&mut app),
        [(endpoint.remote_port, TunnelState::Up)]
    );
    app.update(|s, cx| s.show_plugin_run(cx));
    assert!(app.shown(&format!("{ENDPOINT_SELECTOR} {}", endpoint.id)));
    assert_eq!(app.read(|s, _| s.settings().ready_count), 0);

    // Picked up once: later listings leave the run shown alone.
    app.update(|s, cx| s.load_runtimes(cx));
    assert_eq!(
        run_phase(&mut app),
        Some(RunPhase::Ready(Box::new(outcome)))
    );
}

#[gpui::test]
fn a_deployment_that_failed_while_the_app_was_closed_stops_its_runtime(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::scenario(MockScenario::left_running())
            .fail(|f| f.plugin_fail_stage = Some("download".into())),
    );
    assert!(failed_run(&mut app).is(ErrorKind::PluginRunFailed));
    app.update(|s, cx| s.load_runtimes(cx));
    assert!(
        !app.runtime_names()
            .contains(&LEFT_RUNNING_SESSION.to_owned())
    );
}

#[gpui::test]
fn a_deployment_on_another_account_is_not_picked_up(cx: &mut TestAppContext) {
    let mut scenario = MockScenario::demo();
    scenario.runtimes.push(MockRuntime {
        account: 1,
        name: Some(LEFT_RUNNING_SESSION.into()),
        cli_name: None,
        accelerator: Accelerator::A100,
        managed: true,
        run: Some("llama-cpp".into()),
    });
    let mut app = TestApp::scenario(cx, scenario);
    assert_eq!(run_phase(&mut app), None);
}

#[gpui::test]
fn a_long_log_keeps_its_newest_lines_whatever_adds_them(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    open_deploy_form(&mut app);
    app.fill(|i| i.hf_query.clone(), "qwen3");
    app.click("hf-search");
    app.click(&hf_result_selector(REPO));
    app.click(RUN_START);
    let _ = ready_run(&mut app);

    // One event with more lines than are kept, as a poll of short lines brings.
    let batch = RUN_LOG_LINES_KEPT + 3;
    app.update(|s, cx| {
        let lines = (0..batch).map(|i| format!("line {i}")).collect();
        s.apply_run_event(PluginRunEvent::Log { lines }, cx);
    });
    assert_eq!(
        log_ends(&mut app),
        (
            RUN_LOG_LINES_KEPT,
            "line 3".to_owned(),
            format!("line {}", batch - 1)
        )
    );

    app.update(|s, cx| {
        s.apply_run_event(
            PluginRunEvent::LogSkipped {
                path: "/root/run.log".into(),
            },
            cx,
        );
    });
    let (len, oldest, newest) = log_ends(&mut app);
    assert_eq!((len, oldest.as_str()), (RUN_LOG_LINES_KEPT, "line 4"));
    assert!(newest.contains("/root/run.log"), "{newest}");
}

#[gpui::test]
fn a_failed_stage_says_whether_the_runtime_still_bills(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::scenario(MockScenario::single())
            .fail(|f| f.plugin_fail_stage = Some("download".into())),
    );
    open_deploy_form(&mut app);
    fill_field(&mut app, "repo", REPO);
    app.click(RUN_START);
    let _ = failed_run(&mut app);
    assert!(app.shown("error-run"));
    assert!(app.mock_runtimes().is_empty());

    // Again, keeping the session: it is still billing and Stop is right there.
    app.click("run-again");
    app.update(|s, cx| s.edit_run_form(|f| f.stop_on_failure = false, cx));
    fill_field(&mut app, "repo", REPO);
    app.click(RUN_START);
    let _ = failed_run(&mut app);
    assert_eq!(app.mock_runtimes().len(), 1);
    assert!(app.shown(RUN_STOP));
    app.click(RUN_STOP);
    app.click(STOP_CONFIRM);
    assert!(app.mock_runtimes().is_empty());
}

#[gpui::test]
fn a_runtime_is_only_called_stopped_when_its_account_was_listed(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::scenario(MockScenario::single())
            .fail(|f| f.plugin_fail_stage = Some("download".into())),
    );
    open_deploy_form(&mut app);
    fill_field(&mut app, "repo", REPO);
    app.click(RUN_START);
    let _ = failed_run(&mut app);
    assert!(app.shown("run-session-stopped"));
    app.fail(|f| f.unlisted_accounts = vec!["ada@example.com".into()]);
    app.update(|s, cx| s.load_runtimes(cx));
    assert!(!app.shown("run-session-stopped"));
    assert!(app.shown(RUN_SESSION_UNKNOWN_SELECTOR));
}

#[gpui::test]
fn drive_is_connected_for_a_run_once_the_user_allows_access(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    let _fixture = open_drive_form(&mut app);
    assert!(app.shown(RUN_DRIVE));
    assert_eq!(drive_switch_on(&mut app), Some(false));
    app.click(RUN_DRIVE);
    assert_eq!(drive_switch_on(&mut app), Some(true));

    let session = new_session_name(&mut app);
    allow_drive_access(&mut app, session.clone(), 1);
    app.click(RUN_START);
    let _ = ready_run(&mut app);
    assert_eq!(
        drive_step(&mut app),
        Some(DriveStep::Connected {
            folder: MOCK_DRIVE_FOLDER.into()
        })
    );
    assert!(app.shown(&format!("{RUN_DRIVE_STEP} connected")));

    // The runtime's card says so, and so does a form that would run anything there.
    app.go(Route::Sessions);
    assert!(app.shown(&format!("runtime-drive {session}")));
    app.update(|s, cx| s.open_run_form("llama-cpp".into(), cx));
    assert!(!app.shown(RUN_DRIVE));
    assert!(!app.shown(RUN_TARGET_DRIVE));
    app.update(|s, cx| s.pick_run_target(Some(session), cx));
    assert!(app.shown(RUN_TARGET_DRIVE));
}

#[gpui::test]
fn a_consent_colab_did_not_get_is_asked_for_again(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::scenario(MockScenario::single()).fail(|f| f.drive_consent_missed = true),
    );
    let _fixture = open_drive_form(&mut app);
    app.click(RUN_DRIVE);
    let session = new_session_name(&mut app);
    allow_drive_access(&mut app, session, 2);
    app.click(RUN_START);
    let _ = ready_run(&mut app);
    assert_eq!(
        app.read(|s, _| s.plugin_run()?.drive.as_ref().map(|d| d.missed)),
        Some(false)
    );
}

#[gpui::test]
fn a_run_nobody_allows_drive_access_for_stops_the_runtime_it_started(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    let _fixture = open_drive_form(&mut app);
    app.click(RUN_DRIVE);
    app.click(RUN_START);
    assert!(failed_run(&mut app).is(ErrorKind::DriveNotConnected));
    assert!(app.shown("error-run"));
    assert!(app.shown(&format!("{RUN_DRIVE_STEP} ended")));
    assert!(app.mock_runtimes().is_empty());
}

#[gpui::test]
fn the_install_card_opens_the_community_list(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    app.go(Route::Plugins);
    app.click(COMMUNITY_LINK);
    assert_eq!(app.opened_url().as_deref(), Some(COMMUNITY_PLUGINS_PAGE));
}

#[gpui::test]
fn a_plugin_from_a_folder_is_installed_after_confirming(cx: &mut TestAppContext) {
    let fixture = hello_fixture();
    let mut app = TestApp::new(cx);
    app.go(Route::Plugins);
    assert!(app.shown(&plugin_selector("llama-cpp")));

    let folder = fixture.path().display().to_string();
    app.fill(|i| i.plugin_source.clone(), &folder);
    app.click(INSTALL_CHECK);
    let Some(Overlay::InstallPlugin(InstallPrompt::Preview(preview))) = app.overlay() else {
        panic!("expected confirmation, got {:?}", app.overlay());
    };
    assert_eq!(preview.manifest.id, "hello-web");
    assert!(app.read(|s, _| s.plugin("hello-web").is_none()));
    assert!(app.shown(INSTALL_CONFIRM));

    app.click(INSTALL_CONFIRM);
    assert!(app.overlay().is_none());
    assert!(app.read(|s, _| s.plugin("hello-web").is_some()));
    assert!(app.shown(&plugin_selector("hello-web")));
    let installed = app
        .cx
        .update(|_, cx| i18n::tr_args(cx, keys::PLUGIN_INSTALLED, &[("name", "Hello web server")]));
    assert!(app.toasts().contains(&installed));

    // It can be removed (after confirming); built-in plugins cannot.
    app.click("plugin-remove hello-web");
    app.click(REMOVE_CONFIRM);
    assert!(app.read(|s, _| s.plugin("hello-web").is_none()));
}

#[gpui::test]
fn the_overview_shows_the_enabled_plugins_left_on_it(cx: &mut TestAppContext) {
    let fixture = hello_fixture();
    let mut app = TestApp::scenario(cx, MockScenario::single());
    install_fixture(&mut app, &fixture);

    // An installed plugin shows on the Overview without being asked to, beside the built-in one.
    app.go(Route::Overview);
    assert!(app.shown(&deploy_selector("hello-web")));
    assert!(app.shown(&deploy_selector("llama-cpp")));

    // Taken off, it is still on the Plugins page, and the choice is saved.
    app.go(Route::Plugins);
    app.click(&overview_selector("hello-web"));
    assert!(app.shown(&plugin_selector("hello-web")));
    app.go(Route::Overview);
    assert!(!app.shown(&deploy_selector("hello-web")));
    assert!(app.shown(&deploy_selector("llama-cpp")));
    let hidden = app
        .saved_settings()
        .map(|s| s.overview_hidden.into_iter().collect::<Vec<_>>());
    assert_eq!(hidden, Some(vec!["hello-web".to_owned()]));

    // The built-in ones come off without being turned off; with no card left, no section.
    app.go(Route::Plugins);
    app.click(&overview_selector("llama-cpp"));
    app.click(&overview_selector("notebook-job"));
    app.go(Route::Overview);
    assert!(!app.shown(QUICK_DEPLOY_SELECTOR));
    assert!(app.read(|s, _| s.plugin("llama-cpp").is_some_and(|p| p.enabled)));

    // Put back, it shows again.
    app.go(Route::Plugins);
    app.click(&overview_selector("hello-web"));
    app.go(Route::Overview);
    assert!(app.shown(&deploy_selector("hello-web")));
}

#[gpui::test]
fn a_plugin_folder_that_fails_to_load_says_why_and_can_be_removed(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, Options::default().fail(|f| f.plugin_unloadable = true));
    app.go(Route::Plugins);
    assert!(app.shown(&failed_selector(UNLOADABLE_PLUGIN)));
    let details: Vec<_> = app.read(|s, _| {
        s.failed_plugins()
            .iter()
            .map(|f| f.error.detail.clone())
            .collect()
    });
    assert_eq!(details, ["api: unsupported api version"]);

    app.click(&remove_failed_selector(UNLOADABLE_PLUGIN));
    app.click(REMOVE_CONFIRM);
    assert!(app.overlay().is_none());
    assert!(!app.shown(&failed_selector(UNLOADABLE_PLUGIN)));
    let removed = app
        .cx
        .update(|_, cx| i18n::tr_args(cx, keys::PLUGIN_REMOVED, &[("name", UNLOADABLE_PLUGIN)]));
    assert!(app.toasts().contains(&removed));
    assert!(app.shown(&plugin_selector("llama-cpp")));
}

#[gpui::test]
fn a_run_form_whose_plugin_is_gone_gives_way_to_the_list(cx: &mut TestAppContext) {
    let fixture = hello_fixture();
    let mut app = TestApp::new(cx);
    install_fixture(&mut app, &fixture);
    app.click(&run_selector("hello-web"));
    assert_eq!(app.read(|s, _| s.plugin_view()), PluginView::Form);

    // Its folder goes while another page is open, as when it is deleted or broken by hand.
    app.go(Route::Overview);
    app.mock.remove_plugin("hello-web").expect("installed");
    app.go(Route::Plugins);
    assert_eq!(app.read(|s, _| s.plugin_view()), PluginView::List);
    assert!(app.read(|s, _| s.run_form().is_none()));
    assert!(app.shown(&plugin_selector("llama-cpp")));
}

#[gpui::test]
fn a_read_asked_for_while_one_runs_follows_it(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    let before = app.mock.plugin_listings();
    app.update(|s, cx| {
        s.refresh_plugins(cx);
        s.refresh_plugins(cx);
        s.refresh_plugins(cx);
    });
    assert_eq!(app.mock.plugin_listings() - before, 2);
}

#[gpui::test]
fn the_plugins_folder_is_read_again_when_plugins_opens_and_on_check_again(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.go(Route::Plugins);
    assert!(!app.shown(&failed_selector(UNLOADABLE_PLUGIN)));

    // A folder put there while another page is open shows once Plugins opens.
    app.go(Route::Overview);
    app.fail(|f| f.plugin_unloadable = true);
    app.go(Route::Plugins);
    assert!(app.shown(&failed_selector(UNLOADABLE_PLUGIN)));

    // Fixed while the page is open, it goes on "Check again".
    app.fail(|_| {});
    assert!(app.shown(&failed_selector(UNLOADABLE_PLUGIN)));
    app.click(&check_failed_selector(UNLOADABLE_PLUGIN));
    assert!(!app.shown(&failed_selector(UNLOADABLE_PLUGIN)));
}

#[gpui::test]
fn closing_the_install_confirmation_drops_the_staged_copy(cx: &mut TestAppContext) {
    const ID: &str = "hello-closed";
    let fixture = fixture_dir(
        &FIXTURE_MANIFEST.replace("hello-web", ID),
        "#!/bin/bash\necho hello\n",
    );
    let mut app = TestApp::new(cx);
    app.go(Route::Plugins);
    let folder = fixture.path().display().to_string();

    let check = |app: &mut TestApp| {
        app.fill(|i| i.plugin_source.clone(), &folder);
        app.click(INSTALL_CHECK);
        let Some(Overlay::InstallPlugin(InstallPrompt::Preview(preview))) = app.overlay() else {
            panic!("expected confirmation");
        };
        assert_eq!(staged_copies(ID), std::slice::from_ref(&preview.staged_dir));
        preview.staged_dir
    };

    check(&mut app);
    app.press("escape");
    assert!(app.overlay().is_none());
    assert!(staged_copies(ID).is_empty());

    check(&mut app);
    app.update(|s, cx| s.close_overlay(cx));
    assert!(staged_copies(ID).is_empty());
    assert!(app.read(|s, _| s.plugin(ID).is_none()));

    app.update(|s, cx| {
        s.inspect_plugin(folder.clone(), cx);
        s.close_overlay(cx);
    });
    assert!(app.overlay().is_none());
    assert!(staged_copies(ID).is_empty());

    check(&mut app);
    app.update(|s, cx| s.request_quit(cx));
    assert!(matches!(app.overlay(), Some(Overlay::Quit(_))));
    assert!(staged_copies(ID).is_empty());
    app.update(|s, cx| s.close_overlay(cx));

    let staged = check(&mut app);
    std::fs::remove_file(staged.join("run.sh")).expect("staged script");
    app.click(INSTALL_CONFIRM);
    assert!(matches!(
        app.overlay(),
        Some(Overlay::InstallPlugin(InstallPrompt::Failed(_)))
    ));
    assert!(staged_copies(ID).is_empty());
}

#[gpui::test]
fn a_click_outside_does_not_stop_the_check(cx: &mut TestAppContext) {
    let fixture = hello_fixture();
    let folder = fixture.path().display().to_string();
    let mut app = TestApp::new(cx);
    app.go(Route::Plugins);

    // Drawn while it checks: a headless backend call runs to its end only at the next settle,
    // which comes after the click has been handled.
    app.update_and_draw(|s, cx| s.inspect_plugin(folder, cx));
    assert!(matches!(
        app.overlay(),
        Some(Overlay::InstallPlugin(InstallPrompt::Checking))
    ));
    app.click_outside_dialog();
    assert!(matches!(
        app.overlay(),
        Some(Overlay::InstallPlugin(InstallPrompt::Preview(_)))
    ));
    app.click_outside_dialog();
    assert!(app.overlay().is_none());
}

#[gpui::test]
fn closing_the_install_dialog_stops_its_check(cx: &mut TestAppContext) {
    let fixture = hello_fixture();
    let folder = fixture.path().display().to_string();
    let mut app = TestApp::new(cx);
    app.go(Route::Plugins);

    let source = folder.clone();
    app.update(|s, cx| {
        s.inspect_plugin(source.clone(), cx);
        assert!(matches!(
            s.overlay(),
            Some(Overlay::InstallPlugin(InstallPrompt::Checking))
        ));
        s.close_overlay(cx);
        assert!(s.is_cancelling(Op::InspectPlugin));
        s.inspect_plugin(source, cx);
        assert!(s.overlay().is_none());
    });
    assert!(app.read(|s, _| !s.is_busy(Op::InspectPlugin)));
    assert!(app.overlay().is_none());

    app.fill(|i| i.plugin_source.clone(), &folder);
    app.click(INSTALL_CHECK);
    assert!(matches!(
        app.overlay(),
        Some(Overlay::InstallPlugin(InstallPrompt::Preview(_)))
    ));
}

#[gpui::test]
fn secrets_never_show_up_anywhere(cx: &mut TestAppContext) {
    const SECRET: &str = "sk-very-secret-4711";
    const TOKEN: &str = "hf_token-secret-0815";
    let mut app = TestApp::scenario(cx, MockScenario::single());

    // The Hugging Face token: saved from the masked field, which is then emptied.
    app.go(Route::Plugins);
    app.fill(|i| i.hf_token.clone(), TOKEN);
    app.click("hf-token-save");
    assert_eq!(app.read(|s, _| s.hf_token().ready().copied()), Some(true));
    assert!(app.read_root(|r, cx| r.inputs().hf_token.read(cx).text().is_empty()));

    // A secret run input.
    open_deploy_form_from_plugins(&mut app);
    fill_field(&mut app, "repo", REPO);
    fill_field(&mut app, "api_key", SECRET);
    app.click(RUN_START);
    let _ = ready_run(&mut app);

    assert!(field_text(&mut app, "api_key").is_empty());
    let seen = app.read(|s, _| {
        format!(
            "{:?}\n{:?}\n{:?}",
            s.plugin_run(),
            s.run_form(),
            s.tunnels().collect::<Vec<_>>()
        )
    });
    for secret in [SECRET, TOKEN] {
        assert!(!seen.contains(secret));
        assert!(!app.toasts().iter().any(|t| t.contains(secret)));
        if let Some(file) = app.settings_file() {
            assert!(
                !std::fs::read_to_string(file)
                    .unwrap_or_default()
                    .contains(secret)
            );
        }
    }

    // Running again asks for the secret again.
    app.click("run-again");
    assert!(field_text(&mut app, "api_key").is_empty());
}

#[gpui::test]
fn a_rejected_deploy_keeps_the_secret_typed(cx: &mut TestAppContext) {
    const SECRET: &str = "sk-very-secret-4711";
    let mut app = TestApp::scenario(cx, MockScenario::single());
    app.go(Route::Plugins);
    open_deploy_form_from_plugins(&mut app);
    let rejected = |app: &mut TestApp<'_>| {
        app.read(|s, _| {
            s.plugin_view() == PluginView::Form
                && s.plugin_run().is_none()
                && s.run_form().and_then(|f| f.error.as_ref()).map(|e| e.kind)
                    == Some(ErrorKind::InvalidInput)
        })
    };

    // The required model is missing.
    fill_field(&mut app, "repo", "");
    fill_field(&mut app, "api_key", SECRET);
    app.click(RUN_START);
    assert!(rejected(&mut app));
    assert_eq!(field_text(&mut app, "api_key"), SECRET);

    // A number that does not parse.
    fill_field(&mut app, "repo", REPO);
    fill_field(&mut app, "ctx", "1.2.3");
    app.click(RUN_START);
    assert!(rejected(&mut app));
    assert_eq!(field_text(&mut app, "api_key"), SECRET);

    fill_field(&mut app, "ctx", "");
    app.click(RUN_START);
    let _ = ready_run(&mut app);
    assert!(field_text(&mut app, "api_key").is_empty());
}

#[gpui::test]
fn cancelling_a_deployment_leaves_nothing_billing(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    open_deploy_form(&mut app);
    fill_field(&mut app, "repo", REPO);
    // Wait 2 of the run is the hardware probe of its fresh session: a VM exists by then.
    app.cancel_switch.arm(2);
    app.click(RUN_START);
    assert_eq!(run_phase(&mut app), Some(RunPhase::Cancelled));
    let provision = app.read(|s, _| {
        s.plugin_run()
            .map(|r| r.provision.events.clone())
            .unwrap_or_default()
    });
    assert!(
        provision
            .iter()
            .any(|e| matches!(e, ProvisionEvent::Releasing { .. })),
        "{provision:?}"
    );
    assert!(app.mock_runtimes().is_empty());
}

#[gpui::test]
fn plugins_are_listed_before_the_cli_is_installed(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::scenario(MockScenario::signed_out()).fail(|f| f.cli_missing = true),
    );
    app.go(Route::Plugins);
    assert!(app.shown(&plugin_selector("llama-cpp")));
    let token = app.read(|s, _| s.hf_token().clone());
    assert!(
        matches!(&token, Load::Failed(e) if e.is(ErrorKind::NotInstalled)),
        "{token:?}"
    );

    app.go(Route::Overview);
    app.click(INSTALL_SELECTOR);
    assert_eq!(app.read(|s, _| s.hf_token().clone()), Load::Ready(false));
}

#[gpui::test]
fn accounts_cannot_change_while_a_deployment_runs(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    let lin = lin_id(&mut app);
    app.go(Route::Plugins);
    app.click("plugin-run llama-cpp");
    app.update(|s, cx| {
        s.edit_run_form(|f| f.existing = Some("a100-7f3a".into()), cx);
        s.start_run(vec![("repo".into(), REPO.into())], String::new(), cx);
        assert!(s.is_running_plugin());
        assert!(s.account_change_block().is_some());
        s.request_switch(lin, cx);
        s.open_add_account(cx);
        assert!(s.dialog().is_none());
    });
    let blocked = app.text(keys::ACCOUNT_CHANGE_BLOCKED);
    assert!(app.toasts().contains(&blocked));
}

#[gpui::test]
fn the_forms_fields_follow_the_language(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    app.go(Route::Plugins);
    app.click("plugin-run llama-cpp");
    fill_field(&mut app, "repo", REPO);
    let field = |app: &mut TestApp<'_>| app.read_root(|r, _| r.inputs().fields["repo"].clone());
    let before = field(&mut app);

    app.update(|s, cx| s.set_language(LanguagePref::ZhCn, cx));
    let after = field(&mut app);
    assert_ne!(before.entity_id(), after.entity_id());
    assert_eq!(
        app.cx.update(|_, cx| after.read(cx).text().to_owned()),
        REPO
    );
}

#[gpui::test]
fn a_stopped_session_is_no_longer_the_forms_target(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    let picked = form_on_a100(&mut app);
    app.update(|s, cx| s.load_runtimes(cx));
    assert_eq!(form_target(&mut app).as_deref(), Some("a100-7f3a"));
    assert!(!app.shown(TARGET_ENDED));

    app.update(|s, cx| {
        s.request_stop(picked, cx);
        s.confirm_stop(cx);
    });
    assert_eq!(form_target(&mut app), None);
    assert!(app.shown(TARGET_ENDED));
    assert_eq!(
        target_lost(&mut app),
        Some(TargetLost::Ended("a100-7f3a".into()))
    );

    app.update(|s, cx| s.pick_run_target(None, cx));
    assert!(!app.shown(TARGET_ENDED));
}

#[gpui::test]
fn a_target_left_on_another_account_is_not_called_ended(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    form_on_a100(&mut app);
    switch_to_lin(&mut app);
    // It cannot be run on from here, and the form does not say it has ended.
    assert!(app.runtime_names().contains(&"a100-7f3a".to_owned()));
    assert_eq!(form_target(&mut app), None);
    assert_eq!(
        target_lost(&mut app),
        Some(TargetLost::OtherAccount("a100-7f3a".into()))
    );
    app.go(Route::Plugins);
    assert!(app.shown("run-target-other-account"));
    assert!(!app.shown(TARGET_ENDED));
}

#[gpui::test]
fn a_session_of_the_same_name_on_the_account_switched_to_is_not_the_target(
    cx: &mut TestAppContext,
) {
    // A name is unique within an account only.
    let mut scenario = MockScenario::demo();
    scenario.runtimes.push(MockRuntime {
        account: 1,
        name: Some("a100-7f3a".into()),
        cli_name: None,
        accelerator: Accelerator::T4,
        managed: true,
        run: None,
    });
    let mut app = TestApp::scenario(cx, scenario);
    form_on_a100(&mut app);
    switch_to_lin(&mut app);
    assert!(app.read(|s, _| {
        s.runtimes().ready().is_some_and(|v| {
            v.runtimes
                .iter()
                .any(|r| r.on_active_account && r.id.name.as_deref() == Some("a100-7f3a"))
        })
    }));
    assert_eq!(form_target(&mut app), None);
    assert_eq!(
        target_lost(&mut app),
        Some(TargetLost::OtherAccount("a100-7f3a".into()))
    );
}

#[gpui::test]
fn another_account_that_cannot_be_listed_does_not_keep_a_stopped_target(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::default().fail(|f| f.unlisted_accounts = vec!["lin@example.com".into()]),
    );
    let picked = form_on_a100(&mut app);
    app.update(|s, cx| {
        s.request_stop(picked, cx);
        s.confirm_stop(cx);
    });
    assert_eq!(form_target(&mut app), None);
    assert!(app.shown(TARGET_ENDED));
}

#[gpui::test]
fn a_target_is_kept_while_its_own_account_cannot_be_listed(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    form_on_a100(&mut app);
    app.fail(|f| f.unlisted_accounts = vec!["ada@example.com".into()]);
    app.update(|s, cx| s.load_runtimes(cx));
    assert_eq!(
        app.read(|s, _| s.runtimes().ready().map(|v| v.errors.len())),
        Some(1)
    );
    assert_eq!(form_target(&mut app).as_deref(), Some("a100-7f3a"));
    assert!(!app.shown(TARGET_ENDED));
}

// Several iterations shuffle task scheduling so the older search can finish last.
#[gpui::test(iterations = 12)]
fn only_the_latest_search_is_shown(cx: &mut TestAppContext) {
    let mut app = TestApp::scenario(cx, MockScenario::single());
    open_deploy_form(&mut app);
    app.update(|s, cx| {
        s.search_hf("qwen3".into(), cx);
        s.search_hf("8b".into(), cx);
    });
    let results: Vec<String> = app.read(|s, _| {
        s.run_form()
            .and_then(|f| f.hf.results.ready().cloned())
            .unwrap_or_default()
            .into_iter()
            .map(|m| m.id)
            .collect()
    });
    assert!(!results.is_empty());
    assert!(
        results
            .iter()
            .all(|id| id.to_ascii_lowercase().contains("8b")),
        "{results:?}"
    );
}
