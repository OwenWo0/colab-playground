use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::accounts::{Account, AccountId, AccountsView};
use crate::clock::CancelToken;
use crate::defaults::Defaults;
use crate::drive::DriveStep;
use crate::error::{Error, ErrorKind, Result};
use crate::guard::Decision;
use crate::hf::HfModel;
use crate::host::{Line, ProbeReport};
use crate::outside::CliSession;
use crate::plugins::{InputValue, PluginInfo, PluginList, PluginPreview, ResolvedEndpoint};
use crate::provision::{ProvisionEvent, ProvisionOutcome, ProvisionSpec};
use crate::quant::GgufListing;
use crate::sessions::{Accelerator, HardwareRate, StopReason, TrackedSession, WatchdogInfo};
use crate::tunnel::{TunnelEvent, TunnelId, TunnelInfo, TunnelSpec};
use crate::updater::{Installed, SelfUpdate, Unsupported, UpdateProgress};
use crate::usage::{BalancePoint, UsageSnapshot};
use crate::vm::RunStatus;

pub type Events<T> = Sender<T>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    Real,
    Mock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallMethod {
    Uv,
    InstallUvThenCli,
    PipUser,
}

pub trait LoginFlow: Send {
    fn auth_url(&self) -> &str;
    fn submit_code(self: Box<Self>, code: &str, cancel: &CancelToken) -> Result<Account>;
    fn cancel(self: Box<Self>) -> Result<()>;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RuntimeRef {
    pub account: AccountId,
    pub endpoint: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Runtime {
    pub id: RuntimeRef,
    pub account_email: Option<String>,
    pub on_active_account: bool,
    pub accelerator: Option<Accelerator>,
    pub hardware: String,
    pub high_mem: bool,
    #[serde(default)]
    pub region: Option<String>,
    pub managed: bool,
    pub tracked: Option<TrackedSession>,
    #[serde(default)]
    pub cli_session: Option<CliSession>,
    pub estimated_rate_cu_per_hour: Option<f64>,
    pub estimated_spend_cu: Option<f64>,
    #[serde(default, with = "crate::clock::serde_secs::option")]
    pub auto_stop_at: Option<SystemTime>,
    pub tunnels: Vec<TunnelId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountError {
    pub account: AccountId,
    pub error: Error,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RuntimesView {
    pub runtimes: Vec<Runtime>,
    pub errors: Vec<AccountError>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Extension {
    pub runtime: Duration,
    pub watchdog: WatchdogInfo,
    pub set_at: SystemTime,
}

impl Extension {
    pub fn auto_stop_at(&self) -> SystemTime {
        let app = self.set_at + self.runtime;
        self.watchdog
            .enforced_deadline()
            .map_or(app, |runtime| runtime.min(app))
    }
}

pub fn extension_due(time_left: Duration, by: Duration) -> bool {
    time_left <= by
}

pub(crate) fn extend_if_due(time_left: Duration, by: Duration) -> Result<Duration> {
    if extension_due(time_left, by) {
        return Ok(time_left + by);
    }
    Err(Error::new(ErrorKind::ExtensionNotDue).detail(format!(
        "{} s left before the auto-stop, more than the {} s an extension adds",
        time_left.as_secs_f64().ceil(),
        by.as_secs()
    )))
}

pub(crate) fn set_if_none(time_left: Duration, runtime: Duration) -> Result<Duration> {
    if time_left.is_zero() {
        return Ok(runtime);
    }
    Err(Error::new(ErrorKind::HasAutoStop).detail(format!(
        "{} s left before the auto-stop, which only an extension moves",
        time_left.as_secs_f64().ceil()
    )))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StopOptions {
    pub reason: StopReason,
}

impl Default for StopOptions {
    fn default() -> Self {
        StopOptions {
            reason: StopReason::User,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountUsageView {
    pub account: AccountId,
    pub email: Option<String>,
    pub snapshot: Option<UsageSnapshot>,
    #[serde(default, with = "crate::clock::serde_dur::option")]
    pub eta: Option<Duration>,
    pub history: Vec<BalancePoint>,
    pub unmanaged_runtimes: u32,
    #[serde(default)]
    pub ownership_verified: bool,
    pub session_rates: BTreeMap<String, f64>,
    pub last_error: Option<Error>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuardDecision {
    pub session: RuntimeRef,
    pub decision: Decision,
    pub stopped: bool,
    pub error: Option<Error>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GuardReport {
    pub decisions: Vec<GuardDecision>,
    pub vanished: Vec<RuntimeRef>,
    pub usage: Vec<AccountUsageView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SwitchImpact {
    pub from: Option<AccountId>,
    pub to: AccountId,
    pub tunnels_closing: Vec<TunnelInfo>,
    pub sessions_left_running: Vec<TrackedSession>,
    #[serde(default)]
    pub unmanaged_left_running: Option<Vec<RuntimeRef>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunTarget {
    Existing { name: String },
    Provision(ProvisionSpec),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginRunSpec {
    pub plugin: String,
    pub inputs: BTreeMap<String, InputValue>,
    pub target: RunTarget,
    pub stop_on_failure: bool,
    #[serde(default)]
    pub drive: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum PluginRunEvent {
    Provision(ProvisionEvent),
    Drive {
        account: AccountId,
        session: String,
        step: DriveStep,
    },
    Launched {
        session: String,
        run_id: String,
    },
    Status(RunStatus),
    Log {
        lines: Vec<String>,
    },
    LogSkipped {
        path: String,
    },
    LogWithheld {
        path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginRunOutcome {
    pub session: String,
    pub account: AccountId,
    pub run_id: String,
    pub status: RunStatus,
    pub endpoints: Vec<ResolvedEndpoint>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeLanguage {
    #[default]
    Python,
    Bash,
}

impl CodeLanguage {
    pub const ALL: [CodeLanguage; 2] = [CodeLanguage::Python, CodeLanguage::Bash];

    pub fn as_str(self) -> &'static str {
        match self {
            CodeLanguage::Python => "python",
            CodeLanguage::Bash => "bash",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeRun {
    pub runtime: RuntimeRef,
    pub session: String,
    pub id: String,
    pub dir: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodePoll {
    pub output: String,
    pub offset: u64,
    pub size: u64,
    pub skipped: u64,
    pub running: bool,
    pub exit_code: Option<i32>,
}

pub trait Backend: Send + Sync {
    fn kind(&self) -> BackendKind;
    fn defaults(&self) -> Defaults;
    fn set_defaults(&self, defaults: Defaults);
    fn now(&self) -> SystemTime;

    // ---- environment
    fn probe(&self, cancel: &CancelToken) -> Result<ProbeReport>;
    fn install_cli(
        &self,
        method: InstallMethod,
        log: Events<Line>,
        cancel: &CancelToken,
    ) -> Result<()>;

    // ---- accounts
    fn accounts(&self, cancel: &CancelToken) -> Result<AccountsView>;
    fn adopt_active_account(&self, cancel: &CancelToken) -> Result<Account>;
    fn begin_add_account(&self, cancel: &CancelToken) -> Result<Box<dyn LoginFlow>>;
    fn switch_impact(&self, to: &AccountId) -> Result<SwitchImpact>;
    fn switch_account(&self, to: &AccountId, cancel: &CancelToken) -> Result<AccountsView>;
    fn remove_account(&self, id: &AccountId, cancel: &CancelToken) -> Result<()>;

    // ---- usage
    fn refresh_usage(
        &self,
        accounts: &[AccountId],
        cancel: &CancelToken,
    ) -> Result<Vec<AccountUsageView>>;
    fn usage(&self) -> Vec<AccountUsageView>;
    fn usage_poll_due(&self) -> bool;
    fn measured_rates(&self) -> Vec<HardwareRate>;

    // ---- runtimes and sessions
    fn runtimes(&self, cancel: &CancelToken) -> Result<RuntimesView>;
    fn new_session_name(&self, prefix: Option<&str>) -> String;
    fn provision(
        &self,
        spec: ProvisionSpec,
        events: Events<ProvisionEvent>,
        cancel: &CancelToken,
    ) -> Result<ProvisionOutcome>;
    fn stop_session(
        &self,
        target: &RuntimeRef,
        options: StopOptions,
        cancel: &CancelToken,
    ) -> Result<()>;
    fn extend_session(
        &self,
        target: &RuntimeRef,
        by: Duration,
        cancel: &CancelToken,
    ) -> Result<Extension>;
    fn extend_session_if_due(
        &self,
        target: &RuntimeRef,
        by: Duration,
        cancel: &CancelToken,
    ) -> Result<Extension>;
    fn set_auto_stop(
        &self,
        target: &RuntimeRef,
        runtime: Duration,
        cancel: &CancelToken,
    ) -> Result<Extension>;
    fn set_auto_stop_if_none(
        &self,
        target: &RuntimeRef,
        runtime: Duration,
        cancel: &CancelToken,
    ) -> Result<Extension>;
    fn cancel_auto_stop(&self, target: &RuntimeRef, cancel: &CancelToken) -> Result<()>;
    fn guard_poll(&self, cancel: &CancelToken) -> Result<GuardReport>;

    // ---- tunnels
    fn open_tunnel(&self, spec: TunnelSpec, events: Events<TunnelEvent>) -> Result<TunnelId>;
    fn close_tunnel(&self, id: TunnelId) -> Result<()>;
    fn tunnels(&self) -> Vec<TunnelInfo>;

    // ---- plugins
    fn plugins(&self) -> Result<PluginList>;
    fn plugin_run_template(&self, plugin: &str) -> Result<PluginRunSpec>;
    fn inspect_plugin_folder(&self, path: &Path) -> Result<PluginPreview>;
    fn inspect_plugin_git(&self, url: &str, cancel: &CancelToken) -> Result<PluginPreview>;
    fn install_plugin(&self, preview: &PluginPreview) -> Result<PluginInfo>;
    fn discard_plugin_preview(&self, preview: &PluginPreview);
    fn set_plugin_enabled(&self, id: &str, enabled: bool) -> Result<()>;
    fn remove_plugin(&self, id: &str) -> Result<()>;
    fn remove_failed_plugin(&self, folder: &str) -> Result<()>;
    fn run_plugin(
        &self,
        spec: PluginRunSpec,
        events: Events<PluginRunEvent>,
        cancel: &CancelToken,
    ) -> Result<PluginRunOutcome>;
    fn reattach_run(
        &self,
        target: &RuntimeRef,
        events: Events<PluginRunEvent>,
        cancel: &CancelToken,
    ) -> Result<PluginRunOutcome>;
    fn confirm_drive_access(&self, account: &AccountId, session: &str) -> Result<()>;

    // ---- code on a runtime
    fn start_code(
        &self,
        target: &RuntimeRef,
        language: CodeLanguage,
        code: &str,
        cancel: &CancelToken,
    ) -> Result<CodeRun>;
    fn poll_code(&self, run: &CodeRun, offset: u64, cancel: &CancelToken) -> Result<CodePoll>;
    fn stop_code(&self, run: &CodeRun, cancel: &CancelToken) -> Result<bool>;

    // ---- app secrets (stored in the keyring vault; never returned to the UI)
    fn set_secret(&self, name: &str, value: &str, cancel: &CancelToken) -> Result<()>;
    fn has_secret(&self, name: &str, cancel: &CancelToken) -> Result<bool>;
    fn delete_secret(&self, name: &str, cancel: &CancelToken) -> Result<()>;

    // ---- Hugging Face
    fn hf_search(&self, query: &str, limit: u32, cancel: &CancelToken) -> Result<Vec<HfModel>>;
    fn hf_files(&self, repo: &str, cancel: &CancelToken) -> Result<GgufListing>;
    // ---- updates
    fn check_for_update(&self, cancel: &CancelToken) -> Result<crate::update::UpdateStatus> {
        let _ = cancel;
        Err(Error::new(ErrorKind::Unsupported).detail("this backend cannot check for updates"))
    }
    fn self_update(&self) -> SelfUpdate {
        SelfUpdate::Unsupported(Unsupported::DevelopmentBuild)
    }
    fn install_update(
        &self,
        release: &crate::update::Release,
        events: Events<UpdateProgress>,
        cancel: &CancelToken,
    ) -> Result<Installed> {
        let _ = (release, events, cancel);
        Err(Error::new(ErrorKind::Unsupported).detail("this backend cannot install updates"))
    }
    fn relaunch(&self, installed: &Installed) -> Result<()> {
        let _ = installed;
        Err(Error::new(ErrorKind::Unsupported).detail("this backend cannot restart the app"))
    }
    fn remove_update_leftovers(&self) {}
}

pub fn generate_session_name(prefix: &str, taken: &[String]) -> String {
    let mut p: String = prefix
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    p = p
        .trim_matches('-')
        .chars()
        .take(20)
        .collect::<String>()
        .trim_end_matches('-')
        .to_owned();
    if p.is_empty() {
        p = "session".into();
    }
    loop {
        let name = format!("{p}-{}", &crate::accounts::nonce()[..4]);
        if !taken.contains(&name) {
            return name;
        }
    }
}

pub fn accelerator_prefix(a: Accelerator) -> String {
    if a == Accelerator::None {
        "cpu".into()
    } else {
        a.as_str().to_ascii_lowercase()
    }
}

pub fn run_template(info: &PluginInfo, defaults: &Defaults, taken: &[String]) -> PluginRunSpec {
    let m = &info.manifest;
    let mut spec = defaults.provision_spec(generate_session_name(&m.id, taken));
    if let Some(a) = m.provision.accelerator {
        spec.accelerator = a;
    }
    spec.high_mem = m.provision.high_mem || spec.high_mem;
    spec.min_vram_mib = (m.provision.min_vram_mib > 0)
        .then_some(m.provision.min_vram_mib)
        .or(spec.min_vram_mib);
    if !spec.accelerator.is_gpu() {
        spec.min_vram_mib = None;
    }
    let inputs = m
        .inputs
        .iter()
        .filter_map(|i| i.default.clone().map(|d| (i.id.clone(), d)))
        .collect();
    PluginRunSpec {
        plugin: m.id.clone(),
        inputs,
        target: RunTarget::Provision(spec),
        stop_on_failure: true,
        drive: false,
    }
}

pub fn usage_view(
    account: &AccountId,
    email: Option<String>,
    usage: &crate::usage::AccountUsage,
    known_sessions: usize,
) -> AccountUsageView {
    AccountUsageView {
        account: account.clone(),
        email,
        snapshot: usage.snapshot,
        eta: usage.snapshot.and_then(|s| s.eta()),
        history: usage.history.points(),
        unmanaged_runtimes: usage.unmanaged_runtimes(known_sessions),
        ownership_verified: usage.ownership_verified,
        session_rates: usage.attribution.rates(),
        last_error: usage.last_error.clone(),
    }
}

pub(crate) fn target_name(target: &RuntimeRef) -> Result<String> {
    target
        .name
        .clone()
        .ok_or_else(|| Error::invalid("name", "the session has no local name"))
}

pub(crate) fn make_run_id(prefix: &str) -> String {
    format!("{prefix}-{}", &crate::accounts::nonce()[..8])
}

pub(crate) fn check_removable_account(
    active: Option<&AccountId>,
    id: &AccountId,
    has_live: bool,
) -> Result<()> {
    if active == Some(id) {
        return Err(Error::invalid(
            "account",
            "switch to another account before removing this one",
        ));
    }
    if has_live {
        return Err(Error::invalid("account", "stop its sessions first")
            .next(crate::error::NextStep::StopASession));
    }
    Ok(())
}

pub(crate) fn provision_for_run(
    backend: &dyn Backend,
    spec: ProvisionSpec,
    events: &Events<PluginRunEvent>,
    cancel: &CancelToken,
) -> Result<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let ev = events.clone();
    let fwd = std::thread::spawn(move || {
        for e in rx {
            let _ = ev.send(PluginRunEvent::Provision(e));
        }
    });
    let r = backend.provision(spec, tx, cancel);
    let _ = fwd.join();
    Ok(r?.name)
}

pub(crate) fn evaluate_guard_session(
    e: &TrackedSession,
    now: SystemTime,
    snapshot: Option<&UsageSnapshot>,
    rate: Option<f64>,
    update_spend: impl FnOnce(crate::guard::SpendMeter),
    stop: impl FnOnce(&RuntimeRef, StopReason) -> Result<()>,
) -> GuardDecision {
    let mut meter = e.spend.clone();
    meter.record(now, rate);
    update_spend(meter.clone());
    let decision = crate::guard::evaluate(&e.policy, now, snapshot, &meter);
    let target = RuntimeRef {
        account: e.account.clone(),
        endpoint: e.endpoint.clone().unwrap_or_default(),
        name: Some(e.name.clone()),
    };
    let (mut stopped, mut error) = (false, None);
    if let Decision::Stop(concern) = &decision {
        match stop(
            &target,
            StopReason::Guard {
                concern: concern.clone(),
            },
        ) {
            Ok(()) => stopped = true,
            Err(err) => error = Some(err),
        }
    }
    GuardDecision {
        session: target,
        decision,
        stopped,
        error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_names_are_short_valid_and_unique() {
        let taken = vec![];
        let n = generate_session_name("llama-cpp", &taken);
        assert!(
            n.starts_with("llama-cpp-") && n.len() == "llama-cpp-".len() + 4,
            "{n}"
        );
        crate::sessions::validate_session_name(&n).unwrap();
        let n = generate_session_name("  Weird Name!! ", &taken);
        assert!(n.starts_with("weird-name-"), "{n}");
        assert!(generate_session_name("", &taken).starts_with("session-"));
        assert_eq!(accelerator_prefix(Accelerator::None), "cpu");
        assert_eq!(accelerator_prefix(Accelerator::TpuV5e1), "v5e1");
        let a = generate_session_name("x", &taken);
        let b = generate_session_name("x", std::slice::from_ref(&a));
        assert_ne!(a, b);
    }

    #[test]
    fn the_trait_is_object_safe() {
        fn takes(_: Option<&dyn Backend>) {}
        takes(None);
        fn send_sync<T: Send + Sync + ?Sized>() {}
        send_sync::<dyn Backend>();
    }

    #[test]
    fn a_language_is_named_as_it_is_serialized() {
        assert_eq!(CodeLanguage::ALL[0], CodeLanguage::default());
        for language in CodeLanguage::ALL {
            assert_eq!(
                serde_json::to_value(language).expect("serializes"),
                language.as_str()
            );
        }
    }
}
