use std::sync::Arc;
use std::time::Duration;

use crate::clock::{Clock, ManualClock, SystemClock};
use crate::defaults::Defaults;
use crate::sessions::Accelerator;

use super::{LEFT_RUNNING_SESSION, LLAMA_CPP};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockLoginFailure {
    CancelledBeforeUrl,
    InvalidCode,
    VerificationFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockFailures {
    pub cli_missing: bool,
    pub install_fails: bool,
    pub install_off_path: bool,
    pub keyring_unavailable: bool,
    pub login: Option<MockLoginFailure>,
    pub not_entitled: Vec<Accelerator>,
    pub allocation_hangs: Vec<Accelerator>,
    pub unavailable: Vec<Accelerator>,
    pub unavailable_requests: u32,
    pub a100_vram_sequence: Vec<u32>,
    pub ssh_busy_attempts: u32,
    pub plugin_fail_stage: Option<String>,
    pub code_fails: bool,
    pub usage_fetch_fails: bool,
    pub unadopted_slot: bool,
    pub interrupted_add: bool,
    pub watchdog_restart_fails: bool,
    pub update_available: bool,
    pub update_check_fails: bool,
    pub update_unsupported: bool,
    pub update_download_fails: bool,
    pub update_unverified: bool,
    pub update_install_fails: bool,
    pub update_relaunch: bool,
    pub update_relaunch_fails: bool,
    pub runtimes_listing_fails: bool,
    pub plugin_unloadable: bool,
    pub unlisted_accounts: Vec<String>,
    pub drive_consent_missed: bool,
}

impl Default for MockFailures {
    fn default() -> Self {
        MockFailures {
            cli_missing: false,
            install_fails: false,
            install_off_path: false,
            keyring_unavailable: false,
            login: None,
            not_entitled: vec![],
            allocation_hangs: vec![],
            unavailable: vec![],
            unavailable_requests: 0,
            a100_vram_sequence: vec![40_960, 81_920],
            ssh_busy_attempts: 0,
            plugin_fail_stage: None,
            code_fails: false,
            usage_fetch_fails: false,
            unadopted_slot: false,
            interrupted_add: false,
            watchdog_restart_fails: false,
            update_available: false,
            update_check_fails: false,
            update_unsupported: false,
            update_download_fails: false,
            update_unverified: false,
            update_install_fails: false,
            update_relaunch: false,
            update_relaunch_fails: false,
            runtimes_listing_fails: false,
            plugin_unloadable: false,
            unlisted_accounts: vec![],
            drive_consent_missed: false,
        }
    }
}

pub const ALLOCATION_HANG: Duration = Duration::from_secs(120);

pub const UNAVAILABLE_ANSWER: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub struct MockAccount {
    pub email: String,
    pub balance_cu: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MockRuntime {
    pub account: usize,
    pub name: Option<String>,
    pub cli_name: Option<String>,
    pub accelerator: Accelerator,
    pub managed: bool,
    pub run: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MockScenario {
    pub accounts: Vec<MockAccount>,
    pub runtimes: Vec<MockRuntime>,
}

impl MockScenario {
    pub fn demo() -> Self {
        let rt = |account, name: Option<&str>, accelerator, managed| MockRuntime {
            account,
            name: name.map(str::to_owned),
            cli_name: None,
            accelerator,
            managed,
            run: None,
        };
        MockScenario {
            accounts: vec![
                MockAccount {
                    email: "ada@example.com".into(),
                    balance_cu: 87.5,
                },
                MockAccount {
                    email: "lin@example.com".into(),
                    balance_cu: 240.0,
                },
            ],
            runtimes: vec![
                rt(0, Some("a100-7f3a"), Accelerator::A100, true),
                rt(0, Some("t4-91c2"), Accelerator::T4, true),
                rt(0, None, Accelerator::L4, false),
                rt(1, Some("cpu-0b5e"), Accelerator::None, true),
            ],
        }
    }

    pub fn outside() -> Self {
        let mut s = Self::single();
        s.runtimes = vec![
            MockRuntime {
                account: 0,
                name: None,
                cli_name: Some("finetune".into()),
                accelerator: Accelerator::T4,
                managed: false,
                run: None,
            },
            MockRuntime {
                account: 0,
                name: None,
                cli_name: None,
                accelerator: Accelerator::L4,
                managed: false,
                run: None,
            },
        ];
        s
    }

    pub fn single() -> Self {
        MockScenario {
            accounts: vec![MockAccount {
                email: "ada@example.com".into(),
                balance_cu: 100.0,
            }],
            runtimes: vec![],
        }
    }

    pub fn left_running() -> Self {
        let mut scenario = Self::single();
        scenario.runtimes.push(MockRuntime {
            account: 0,
            name: Some(LEFT_RUNNING_SESSION.into()),
            cli_name: None,
            accelerator: Accelerator::A100,
            managed: true,
            run: Some(LLAMA_CPP.into()),
        });
        scenario
    }

    pub fn signed_out() -> Self {
        MockScenario {
            accounts: vec![],
            runtimes: vec![],
        }
    }
}

#[derive(Clone)]
pub struct MockConfig {
    pub clock: Arc<dyn Clock>,
    pub step_delay: Duration,
    pub failures: MockFailures,
    pub scenario: MockScenario,
    pub defaults: Defaults,
}

impl MockConfig {
    pub fn headless(scenario: MockScenario) -> (MockConfig, ManualClock) {
        let clock = ManualClock::fixed();
        (
            MockConfig {
                clock: Arc::new(clock.clone()),
                step_delay: Duration::from_secs(5),
                failures: MockFailures::default(),
                scenario,
                defaults: Defaults::default(),
            },
            clock,
        )
    }

    pub fn interactive(step_delay: Duration) -> MockConfig {
        MockConfig {
            clock: Arc::new(SystemClock),
            step_delay,
            failures: MockFailures::default(),
            scenario: MockScenario::demo(),
            defaults: Defaults::default(),
        }
    }
}
