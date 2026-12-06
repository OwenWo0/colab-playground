use colab_playground::{
    i18n::{Language, keys},
    route::Route,
    settings::{AppearancePref, LanguagePref},
    ui::{
        metrics::WINDOW_MIN_SIZE,
        pages::settings::{
            APPEARANCE_SELECTOR, FILE_PATH_SELECTOR, FILE_SELECTOR, LANGUAGE_SELECTOR,
            OPEN_FOLDER_SELECTOR, PROGRAM_COPY_SELECTOR, PROGRAM_PATH_SELECTOR, PROGRAM_SELECTOR,
        },
        root::PAGE_SELECTOR,
    },
};
use ely_gpui_component::theme::Mode;
use gpui::TestAppContext;

use crate::support::{ConfigDir, Options, TestApp};

const LANGUAGES: usize = LanguagePref::ALL.len();

fn index(pref: LanguagePref) -> usize {
    LanguagePref::ALL
        .iter()
        .position(|each| *each == pref)
        .expect("offered")
}

fn open_settings(cx: &mut TestAppContext, options: Options) -> TestApp<'_> {
    let mut app = TestApp::with(cx, options);
    app.go(Route::Settings);
    app
}

#[gpui::test]
fn picking_a_language_redraws_in_it_and_saves_it(cx: &mut TestAppContext) {
    let mut app = open_settings(cx, Options::default());
    assert_eq!(app.language(), Language::EnUs);
    assert!(app.shown("page settings Settings"));

    for (pref, lang, page, sessions) in [
        (
            LanguagePref::ZhCn,
            Language::ZhCn,
            "page settings 设置",
            "会话",
        ),
        (
            LanguagePref::ZhTw,
            Language::ZhTw,
            "page settings 設定",
            "工作階段",
        ),
        (
            LanguagePref::JaJp,
            Language::JaJp,
            "page settings 設定",
            "セッション",
        ),
        (
            LanguagePref::KoKr,
            Language::KoKr,
            "page settings 설정",
            "세션",
        ),
        (
            LanguagePref::EnUs,
            Language::EnUs,
            "page settings Settings",
            "Sessions",
        ),
    ] {
        app.pick_option(LANGUAGE_SELECTOR, index(pref), LANGUAGES);
        assert_eq!(app.language(), lang);
        assert_eq!(app.read(|s, _| s.settings().language), pref);
        assert!(app.shown(page), "{pref:?}");
        if pref == LanguagePref::ZhCn {
            assert!(!app.shown("page settings Settings"));
        }
        assert_eq!(app.text(keys::NAV_SESSIONS), sessions);
        assert_eq!(app.saved_settings().map(|s| s.language), Some(pref));
    }
}

#[gpui::test]
fn system_language_follows_the_os_locale(cx: &mut TestAppContext) {
    let mut app = open_settings(cx, Options::default().locale(Some("zh-HK")));
    assert_eq!(app.read(|s, _| s.settings().language), LanguagePref::System);
    assert_eq!(app.language(), Language::ZhTw);
    assert!(app.shown("page settings 設定"));

    app.pick_option(LANGUAGE_SELECTOR, index(LanguagePref::EnUs), LANGUAGES);
    assert_eq!(app.language(), Language::EnUs);
    app.pick_option(LANGUAGE_SELECTOR, index(LanguagePref::System), LANGUAGES);
    assert_eq!(app.language(), Language::ZhTw);
    assert_eq!(
        app.saved_settings().map(|s| s.language),
        Some(LanguagePref::System)
    );
}

#[gpui::test]
fn ely_component_strings_follow_the_app_language(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    let ely = |app: &mut TestApp<'_>, key: &str| {
        app.cx
            .update(|_, cx| ely_gpui_component::i18n::text(cx, key, &[]))
    };
    assert_eq!(ely(&mut app, "theme.light"), "Light");
    for (pref, expected) in [
        (LanguagePref::ZhCn, "浅色"),
        (LanguagePref::ZhTw, "淺色"),
        (LanguagePref::JaJp, "ライト"),
        (LanguagePref::KoKr, "밝게"),
    ] {
        app.update(|s, cx| s.set_language(pref, cx));
        assert_eq!(ely(&mut app, "theme.light"), expected);
    }
}

#[gpui::test]
fn clicking_an_appearance_switches_the_theme_and_saves_it(cx: &mut TestAppContext) {
    let mut app = open_settings(cx, Options::default());
    assert!(app.shown(APPEARANCE_SELECTOR));
    assert_eq!(app.mode(), Mode::Light);

    app.click("segment theme.dark");
    assert_eq!(app.mode(), Mode::Dark);
    assert_eq!(
        app.read(|s, _| s.settings().appearance),
        AppearancePref::Dark
    );
    assert_eq!(
        app.saved_settings().map(|s| s.appearance),
        Some(AppearancePref::Dark)
    );

    app.click("segment theme.light");
    assert_eq!(app.mode(), Mode::Light);

    app.click("segment theme.dark");
    app.click("segment theme.system");
    assert_eq!(app.mode(), Mode::Light);
    assert_eq!(
        app.saved_settings().map(|s| s.appearance),
        Some(AppearancePref::System)
    );
}

/// gpui's `simulate_appearance_change` is crate-private, so drive `system_appearance_changed` directly.
#[gpui::test]
fn system_appearance_changes_are_followed_only_under_system(cx: &mut TestAppContext) {
    let mut app = TestApp::new(cx);
    assert_eq!(app.mode(), Mode::Light);
    app.update(|s, cx| s.system_appearance_changed(Mode::Dark, cx));
    assert_eq!(app.mode(), Mode::Dark);
    app.update(|s, cx| s.set_appearance(AppearancePref::Light, cx));
    assert_eq!(app.mode(), Mode::Light);
    app.update(|s, cx| s.system_appearance_changed(Mode::Light, cx));
    app.update(|s, cx| s.system_appearance_changed(Mode::Dark, cx));
    assert_eq!(app.mode(), Mode::Light);
    app.update(|s, cx| s.set_appearance(AppearancePref::System, cx));
    assert_eq!(app.mode(), Mode::Dark);
}

#[gpui::test]
fn saved_settings_apply_at_startup(cx: &mut TestAppContext) {
    let mut app = TestApp::with(
        cx,
        Options::default().settings(r#"{ "language": "zh-TW", "appearance": "dark" }"#),
    );
    assert_eq!(app.language(), Language::ZhTw);
    assert_eq!(app.mode(), Mode::Dark);
    assert!(app.shown("page overview 總覽"));
    assert!(app.toasts().is_empty());
}

#[gpui::test]
fn a_corrupt_settings_file_starts_with_defaults_and_says_so(cx: &mut TestAppContext) {
    let mut app = TestApp::with(cx, Options::default().settings("{ this is not json"));
    assert_eq!(app.language(), Language::EnUs);
    assert_eq!(app.mode(), Mode::Light);
    let reset = app.text(keys::TOAST_SETTINGS_RESET_TITLE);
    assert_eq!(app.toasts(), [reset]);
    let dir = app.config_dir().expect("temp dir").to_path_buf();
    assert_eq!(
        std::fs::read_to_string(dir.join("settings.json.corrupt")).expect("kept aside"),
        "{ this is not json"
    );
    app.update(|s, cx| s.set_appearance(AppearancePref::Dark, cx));
    assert_eq!(
        app.saved_settings().map(|s| s.appearance),
        Some(AppearancePref::Dark)
    );
}

#[gpui::test]
fn without_a_config_dir_settings_still_apply(cx: &mut TestAppContext) {
    let mut app = open_settings(cx, Options::default().config(ConfigDir::None));
    assert!(app.read(|s, _| s.store().file().is_none()));
    app.click("segment theme.dark");
    assert_eq!(app.mode(), Mode::Dark);
    assert!(app.toasts().is_empty());
}

#[gpui::test]
fn the_settings_file_path_fits_the_row_at_the_minimum_window_size(cx: &mut TestAppContext) {
    let deep = ["colab-playground-settings-live-here"; 6].join("/");
    let mut app = open_settings(cx, Options::default().config(ConfigDir::TempNested(deep)));
    for window in [crate::support::WINDOW, WINDOW_MIN_SIZE] {
        app.resize(window);
        let page = app.bounds(PAGE_SELECTOR).expect("page");
        let control = app.bounds(FILE_SELECTOR).expect("file control");
        let path = app.bounds(FILE_PATH_SELECTOR).expect("path");
        let open = app.bounds(OPEN_FOLDER_SELECTOR).expect("open button");
        assert!(control.right() <= page.right(), "{window:?}");
        assert!(open.right() <= control.right() && open.left() > path.right());
        assert!(path.size.width > gpui::px(40.0));
    }
}

#[gpui::test]
fn the_command_line_section_copies_the_program_to_run(cx: &mut TestAppContext) {
    let mut app = open_settings(cx, Options::default());
    app.resize(WINDOW_MIN_SIZE);
    let page = app.bounds(PAGE_SELECTOR).expect("page");
    let control = app.bounds(PROGRAM_SELECTOR).expect("program control");
    let path = app.bounds(PROGRAM_PATH_SELECTOR).expect("path");
    let copy = app.bounds(PROGRAM_COPY_SELECTOR).expect("copy button");
    assert!(control.right() <= page.right());
    assert!(copy.right() <= control.right() && copy.left() > path.right());

    app.click(PROGRAM_COPY_SELECTOR);
    let program = colab_playground_core::host::current_program().expect("program");
    assert_eq!(
        app.cx.read_from_clipboard().and_then(|item| item.text()),
        Some(program.display().to_string())
    );
}

#[gpui::test]
fn open_folder_creates_and_opens_the_config_folder(cx: &mut TestAppContext) {
    let mut app = open_settings(
        cx,
        Options::default().config(ConfigDir::TempNested("not-created-yet".into())),
    );
    let dir = app.config_dir().expect("config dir").to_path_buf();
    assert!(!dir.exists());
    app.click(OPEN_FOLDER_SELECTOR);
    assert!(dir.is_dir());
    let opened = app.opened_url().expect("URL opened");
    assert!(
        opened.starts_with("file:///") && opened.ends_with("/not-created-yet/"),
        "{opened}"
    );
    assert!(app.toasts().is_empty());
}
