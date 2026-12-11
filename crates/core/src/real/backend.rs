//! [`Backend`] through the Colab CLI, the helper and the host.

use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

use crate::accounts::{Account, AccountId, AccountsView, RemoteAssignment};
use crate::allocations::starting_limit;
use crate::backend::*;
use crate::clock::CancelToken;
use crate::defaults::Defaults;
use crate::error::{Error, ErrorKind, Result};
use crate::host::{ConfiguredProbe, Host, Line, LineAction, ProbeReport, ScriptRequest, tail};
use crate::provision::{self, ProvisionEvent, ProvisionOutcome, ProvisionSpec};
use crate::sessions::{HardwareRate, TrackedSession};
use crate::tunnel::{TunnelCtx, TunnelEvent, TunnelId, TunnelInfo, TunnelSpec};
use crate::updater::{self, Installed, SelfUpdate, UpdateProgress};
use crate::usage::{
    UnmanagedRateInput, estimate_unmanaged_rates, estimate_unmanaged_spend, poll_due,
};
use crate::vm;
use crate::watchdog;

use super::slot::slot_write;
use super::{Inner, RealBackend, SLOT_TIMEOUT};

fn install_script(method: InstallMethod) -> &'static str {
    match method {
        InstallMethod::Uv => {
            // The probe also finds `uv` in `~/.local/bin` (see `PROBE_SCRIPT`).
            "PATH=\"$PATH:$HOME/.local/bin\"\ncommand -v uv >/dev/null 2>&1 || { echo 'uv: command not found' >&2; exit 127; }\nuv tool install --upgrade google-colab-cli"
        }
        InstallMethod::InstallUvThenCli => {
            "curl -LsSf https://astral.sh/uv/install.sh | sh || exit 1\n\"$HOME/.local/bin/uv\" tool install --upgrade google-colab-cli"
        }
        InstallMethod::PipUser => "python3 -m pip install --user --upgrade google-colab-cli",
    }
}

impl Backend for RealBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Real
    }

    fn defaults(&self) -> Defaults {
        self.inner.st().defaults.clone()
    }

    fn set_defaults(&self, defaults: Defaults) {
        self.inner.st().defaults = defaults;
    }

    fn now(&self) -> SystemTime {
        self.inner.now()
    }

    fn probe(&self, cancel: &CancelToken) -> Result<ProbeReport> {
        let Some(configured) = self.inner.cfg.toolchain.clone() else {
            let report = self.inner.cfg.host.probe_cancel(cancel)?;
            if let Some(t) = report.toolchain() {
                self.inner.st().toolchain = Some(t);
            }
            return Ok(report);
        };
        let probed = match self.inner.cfg.host.probe_with_toolchain(
            &configured,
            &self.inner.cfg.base_env,
            cancel,
        ) {
            Ok(p) => p,
            Err(e) => {
                self.inner.st().toolchain = Some(configured);
                return Err(e);
            }
        };
        let (mut report, resolved, version) = match probed {
            ConfiguredProbe::HostNotReady(report) => {
                self.inner.st().toolchain = Some(configured);
                return Ok(report);
            }
            ConfiguredProbe::Ready {
                report,
                toolchain,
                version,
            } => (report, toolchain, version),
        };
        self.inner.keepalive.ensure();
        match crate::cli::parse_version_output(&version) {
            Ok(ver) => {
                report.colab = Some(resolved.colab.clone());
                report.colab_version = Some(ver);
                report.helper_python = Some(resolved.helper_python.clone());
                self.inner.st().toolchain = Some(resolved);
                Ok(report)
            }
            Err(e) => {
                let colab = resolved.colab.clone();
                self.inner.st().toolchain = Some(resolved);
                // The checklist answers `NotInstalled` by offering to install the CLI. That
                // leaves a path set in Settings alone, so the offer could never get past this.
                if e.is(ErrorKind::NotInstalled) {
                    let what = "nothing runs at this colab path; correct it in Settings, \
                                or clear it to use the colab on PATH";
                    return Err(Error::invalid("colab_path", what).with("value", colab));
                }
                Err(e)
            }
        }
    }

    fn install_cli(
        &self,
        method: InstallMethod,
        log: Events<Line>,
        cancel: &CancelToken,
    ) -> Result<()> {
        let mut req = ScriptRequest::new(install_script(method))
            .login_shell()
            .timeout(Duration::from_secs(1800));
        req.env = self.inner.cfg.base_env.clone();
        let out = self.inner.cfg.host.run(req, cancel, &mut |l| {
            let _ = log.send(l.clone());
            LineAction::Continue
        })?;
        if !out.success() {
            return Err(Error::new(ErrorKind::InstallFailed)
                .with(
                    "exit_code",
                    out.code.map(|c| c.to_string()).unwrap_or_default(),
                )
                .detail(tail(&out.stderr, 600)));
        }
        if self.inner.cfg.toolchain.is_none() {
            self.inner.st().toolchain = None;
            let _ = self.inner.toolchain();
        }
        Ok(())
    }

    fn accounts(&self, cancel: &CancelToken) -> Result<AccountsView> {
        self.inner.accounts_view(cancel, true)
    }

    fn adopt_active_account(&self, cancel: &CancelToken) -> Result<Account> {
        let _g = slot_write(&self.inner.slot, SLOT_TIMEOUT)?;
        self.inner.adopt_locked(cancel)
    }

    fn begin_add_account(&self, cancel: &CancelToken) -> Result<Box<dyn LoginFlow>> {
        self.begin_login(cancel)
    }

    fn switch_impact(&self, to: &AccountId) -> Result<SwitchImpact> {
        let st = self.inner.st();
        if st.accounts.get(to).is_none() {
            return Err(Error::new(ErrorKind::AccountNotFound).with("account", to));
        }
        let from = st.active.clone();
        let sessions_left_running = from
            .as_ref()
            .filter(|from| *from != to)
            .map(|from| st.ledger.live_of(from).cloned().collect())
            .unwrap_or_default();
        drop(st);
        let tunnels_closing = if self.inner.st().active.as_ref() == Some(to) {
            vec![]
        } else {
            self.inner
                .tunnels
                .list()
                .into_iter()
                .filter(|t| !t.state.is_terminal())
                .collect()
        };
        // Unmanaged runtimes on the account being left, listed through the
        // helper (no switch needed). The usage reading cannot stand in for
        // the list: it is older than the question, and the sessions to
        // subtract from it may have ended.
        let mut unmanaged_left_running = Some(Vec::new());
        if let Some(f) = from.as_ref().filter(|f| *f != to) {
            let live = self.inner.live_names(f);
            let tracked: BTreeSet<String> = self
                .inner
                .st()
                .ledger
                .live_of(f)
                .filter_map(|e| e.endpoint.clone())
                .collect();
            // The helper reports a failure for one account inside an `Ok`, and
            // an account missing from its answer was not listed either.
            let listed = self
                .inner
                .helper()
                .and_then(|h| h.assignments(std::slice::from_ref(f), &CancelToken::new()))
                .ok()
                .and_then(|results| results.into_iter().find(|(a, _)| a == f))
                .and_then(|(_, res)| res.ok());
            unmanaged_left_running = listed.map(|assignments| {
                let needs_names = assignments.iter().any(|a| !tracked.contains(&a.endpoint));
                let names = if needs_names {
                    self.inner
                        .state_names(f, &CancelToken::new())
                        .unwrap_or_default()
                } else {
                    std::collections::BTreeMap::new()
                };
                assignments
                    .into_iter()
                    .filter_map(|a| {
                        let name = names.get(&a.endpoint).cloned();
                        let managed = tracked.contains(&a.endpoint)
                            || name.as_ref().is_some_and(|n| live.contains(n));
                        (!managed).then(|| RuntimeRef {
                            account: f.clone(),
                            endpoint: a.endpoint,
                            name,
                        })
                    })
                    .collect()
            });
        }
        Ok(SwitchImpact {
            from,
            to: to.clone(),
            tunnels_closing,
            sessions_left_running,
            unmanaged_left_running,
        })
    }

    fn switch_account(&self, to: &AccountId, cancel: &CancelToken) -> Result<AccountsView> {
        if self.inner.st().accounts.get(to).is_none() {
            return Err(Error::new(ErrorKind::AccountNotFound).with("account", to));
        }
        if self.inner.active(cancel)?.as_ref() != Some(to) {
            // The slot first: a switch that has to give up leaves the forwards open.
            let _g = slot_write(&self.inner.slot, SLOT_TIMEOUT)?;
            for t in self.inner.tunnels.list() {
                let _ = self.inner.tunnels.close(t.id);
            }
            self.inner
                .helper()?
                .use_account(to, &self.inner.known(), cancel)?;
            let mut st = self.inner.st();
            st.active = Some(to.clone());
            st.active_known = true;
        }
        self.inner.accounts_view(cancel, false)
    }

    fn remove_account(&self, id: &AccountId, cancel: &CancelToken) -> Result<()> {
        check_removable_account(
            self.inner.active(cancel)?.as_ref(),
            id,
            !self.inner.live_names(id).is_empty(),
        )?;
        let _g = slot_write(&self.inner.slot, SLOT_TIMEOUT)?;
        self.inner
            .helper()?
            .remove(id, &self.inner.known(), cancel)?;
        let mut st = self.inner.st();
        st.accounts.remove(id)?;
        st.usage.remove(id);
        st.outside.remove_account(id);
        Ok(())
    }

    fn refresh_usage(
        &self,
        accounts: &[AccountId],
        cancel: &CancelToken,
    ) -> Result<Vec<AccountUsageView>> {
        let ids = if accounts.is_empty() {
            self.inner.known()
        } else {
            accounts.to_vec()
        };
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let (verified, _) = self.inner.reconcile_accounts(&ids, cancel);
        match self.inner.helper()?.usage_many(&ids, cancel) {
            Ok(results) => self.inner.record_usage(results, &verified),
            Err(e) => self.inner.record_usage(
                ids.iter().map(|i| (i.clone(), Err(e.clone()))).collect(),
                &verified,
            ),
        }
        let _ = self.inner.st().ledger.save_changes();
        Ok(self.inner.usage_views())
    }

    fn usage(&self) -> Vec<AccountUsageView> {
        self.inner.usage_views()
    }

    fn measured_rates(&self) -> Vec<HardwareRate> {
        self.inner.st().ledger.measured_rates()
    }

    fn usage_poll_due(&self) -> bool {
        let now = self.inner.now();
        let st = self.inner.st();
        st.accounts.all().iter().any(|a| {
            let usage = st.usage.get(&a.id);
            let has_sessions = st.ledger.live_of(&a.id).next().is_some()
                || usage
                    .and_then(|u| u.snapshot)
                    .is_some_and(|s| s.assignments > 0)
                || st.outside.has_for(&a.id);
            let last = usage.and_then(|u| u.last_attempt);
            poll_due(last, now, has_sessions, &st.defaults)
        })
    }

    fn runtimes(&self, cancel: &CancelToken) -> Result<RuntimesView> {
        let ids = self.inner.known();
        let mut view = RuntimesView::default();
        if ids.is_empty() {
            return Ok(view);
        }
        let active = self.inner.active(cancel).ok().flatten();
        let sample = self.inner.reconciliation_sample();
        let listed = self.inner.helper()?.assignments(&ids, cancel)?;
        let tunnels = self.inner.tunnels.list();
        let mut accounts = Vec::new();
        for (account, res) in listed {
            let list: Vec<RemoteAssignment> = match res {
                Ok(l) => l,
                Err(error) => {
                    view.errors.push(AccountError { account, error });
                    continue;
                }
            };
            let needs_names = !list.is_empty() && {
                let st = self.inner.st();
                sample
                    .get(&account)
                    .is_some_and(|entries| entries.iter().any(|e| e.endpoint.is_none()))
                    || list
                        .iter()
                        .any(|a| st.ledger.live_by_endpoint(&account, &a.endpoint).is_none())
            };
            let names = if needs_names {
                self.inner.state_names(&account, cancel)
            } else {
                None
            };
            self.inner
                .reconcile(&account, &list, names.as_ref(), &sample);
            let names = names.unwrap_or_default();
            let st = self.inner.st();
            let resolved: Vec<(Option<String>, Option<TrackedSession>)> = list
                .iter()
                .map(|a| {
                    let name = names.get(&a.endpoint).cloned().or_else(|| {
                        st.ledger
                            .live_by_endpoint(&account, &a.endpoint)
                            .map(|e| e.name.clone())
                    });
                    let tracked = name
                        .as_ref()
                        .and_then(|n| st.ledger.live(&account, n).cloned());
                    (name, tracked)
                })
                .collect();
            drop(st);
            accounts.push((account, list, resolved));
        }
        // Not only runtimes without a name: adopting an account copies the CLI's default state
        // file into the account's, so a runtime the CLI started before is named but not tracked.
        let outside: Vec<(AccountId, Vec<String>)> = accounts
            .iter()
            .map(|(account, list, resolved)| {
                let endpoints = list
                    .iter()
                    .zip(resolved)
                    .filter(|(_, (_, tracked))| tracked.is_none())
                    .map(|(a, _)| a.endpoint.clone())
                    .collect();
                (account.clone(), endpoints)
            })
            .collect();
        self.inner.look_up_cli_sessions(&outside, cancel)?;
        let now = self.inner.now();
        let st = self.inner.st();
        let measured = st.ledger.measured_rates();
        for (account, list, resolved) in accounts {
            let email = st.accounts.get(&account).and_then(|a| a.email.clone());
            let usage = st.usage.get(&account);
            let mut managed_rates = Vec::new();
            let mut unmanaged_inputs = Vec::new();
            for (a, (name, tracked)) in list.iter().zip(&resolved) {
                if tracked.is_some() {
                    managed_rates.push(
                        name.as_ref()
                            .and_then(|n| usage.and_then(|u| u.attribution.rate_of(n))),
                    );
                } else {
                    unmanaged_inputs.push(UnmanagedRateInput {
                        accelerator: a.accelerator,
                        high_mem: a.high_mem,
                        vram_mib: a.metrics.as_ref().and_then(|m| m.gpu_vram_mib()),
                    });
                }
            }
            let mut managed_iter = managed_rates.iter().copied();
            let mut unmanaged_iter = estimate_unmanaged_rates(
                &unmanaged_inputs,
                usage.and_then(|u| u.snapshot.as_ref()),
                &managed_rates,
                &measured,
            )
            .into_iter();
            for (a, (name, tracked)) in list.into_iter().zip(resolved) {
                let managed = tracked.is_some();
                let cli_session = (!managed)
                    .then(|| st.outside.found(&account, &a.endpoint).cloned())
                    .flatten();
                let observed_since = (!managed)
                    .then(|| st.outside.observed(&account, &a.endpoint))
                    .flatten();
                let estimated_rate_cu_per_hour = if managed {
                    managed_iter.next().flatten()
                } else {
                    unmanaged_iter.next().flatten()
                };
                let estimated_spend_cu = if let Some(t) = tracked.as_ref() {
                    t.spend.spend()
                } else {
                    let started = cli_session
                        .as_ref()
                        .and_then(|s| s.created_at)
                        .or_else(|| observed_since.filter(|o| o.from_appearance).map(|o| o.at));
                    estimate_unmanaged_spend(estimated_rate_cu_per_hour, started, now)
                };
                view.runtimes.push(Runtime {
                    on_active_account: active.as_ref() == Some(&account),
                    account_email: email.clone(),
                    accelerator: a.accelerator,
                    hardware: if a.accelerator_label == "NONE" {
                        "CPU".into()
                    } else {
                        a.accelerator_label.clone()
                    },
                    high_mem: a.high_mem,
                    region: a.region.clone(),
                    metrics: a.metrics.clone(),
                    managed,
                    estimated_rate_cu_per_hour,
                    estimated_spend_cu,
                    auto_stop_at: tracked.as_ref().and_then(|t| t.auto_stop_at()),
                    tunnels: tunnels
                        .iter()
                        .filter(|t| {
                            t.spec.account == account && Some(&t.spec.session) == name.as_ref()
                        })
                        .map(|t| t.id)
                        .collect(),
                    tracked,
                    cli_session,
                    observed_since,
                    id: RuntimeRef {
                        account: account.clone(),
                        endpoint: a.endpoint.clone(),
                        name,
                    },
                });
            }
        }
        view.runtimes.sort_by_key(|r| !r.on_active_account);
        Ok(view)
    }

    fn new_session_name(&self, prefix: Option<&str>) -> String {
        let st = self.inner.st();
        let mut taken = st.ledger.names();
        taken.extend(st.starting.iter().cloned());
        let p = prefix
            .map(str::to_owned)
            .unwrap_or_else(|| accelerator_prefix(st.defaults.accelerator));
        generate_session_name(&p, &taken)
    }

    fn provision(
        &self,
        spec: ProvisionSpec,
        events: Events<ProvisionEvent>,
        cancel: &CancelToken,
    ) -> Result<ProvisionOutcome> {
        let (_g, cli, state, account) = self.inner.active_cli(cancel)?;
        let layout = self.inner.layout(cancel)?;
        let limit = {
            let mut st = self.inner.st();
            let limit = starting_limit(&st.starting, st.defaults.session_limit(), &spec.name)?;
            st.starting.push(spec.name.clone());
            limit
        };
        struct Release<'a>(&'a Inner, &'a str);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.st().starting.retain(|name| name != self.1);
            }
        }
        let _release = Release(&self.inner, &spec.name);
        let ops = self
            .inner
            .ops(&cli, &account, &state, layout.host_scratch());
        let outcome = provision::provision(
            &ops,
            &spec,
            limit,
            self.inner.cfg.clock.as_ref(),
            cancel,
            &|e| {
                let _ = events.send(e);
            },
        )?;
        let endpoint = self
            .inner
            .state_names(&account, &CancelToken::new())
            .unwrap_or_default()
            .into_iter()
            .find(|(_, n)| n == &outcome.name)
            .map(|(e, _)| e);
        self.inner
            .st()
            .ledger
            .upsert(TrackedSession::from_provision(
                account, endpoint, &spec, &outcome,
            ))?;
        Ok(outcome)
    }

    fn stop_session(
        &self,
        target: &RuntimeRef,
        options: StopOptions,
        cancel: &CancelToken,
    ) -> Result<()> {
        self.inner.stop(target, &options, cancel)
    }

    fn extend_session(
        &self,
        target: &RuntimeRef,
        by: Duration,
        cancel: &CancelToken,
    ) -> Result<Extension> {
        self.move_auto_stop(target, |left| Ok(left + by), cancel)
    }

    fn extend_session_if_due(
        &self,
        target: &RuntimeRef,
        by: Duration,
        cancel: &CancelToken,
    ) -> Result<Extension> {
        self.move_auto_stop(target, |left| extend_if_due(left, by), cancel)
    }

    fn set_auto_stop(
        &self,
        target: &RuntimeRef,
        runtime: Duration,
        cancel: &CancelToken,
    ) -> Result<Extension> {
        self.move_auto_stop(target, |_| Ok(runtime), cancel)
    }

    fn set_auto_stop_if_none(
        &self,
        target: &RuntimeRef,
        runtime: Duration,
        cancel: &CancelToken,
    ) -> Result<Extension> {
        self.move_auto_stop(target, |left| set_if_none(left, runtime), cancel)
    }

    fn cancel_auto_stop(&self, target: &RuntimeRef, cancel: &CancelToken) -> Result<()> {
        let name = target_name(target)?;
        let (_g, cli, state) = self.inner.cli_for(&target.account, cancel)?;
        let v = cli.exec_json(&state, &name, &[], &watchdog::cancel_snippet(), 60, cancel)?;
        let reply = watchdog::parse_reply(&v, self.inner.now())?;
        let _ = self.inner.st().ledger.update(&target.account, &name, |e| {
            e.watchdog = Some(reply.info.clone());
            e.policy.max_runtime = None;
        });
        Ok(())
    }

    fn guard_poll(&self, cancel: &CancelToken) -> Result<GuardReport> {
        let mut report = GuardReport::default();
        let live: Vec<TrackedSession> = self.inner.st().ledger.all_live().cloned().collect();
        let ids: Vec<AccountId> = live
            .iter()
            .map(|e| e.account.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if ids.is_empty() {
            // The record of the last session's stop can still be waiting for a write that
            // failed.
            let _ = self.inner.st().ledger.save_changes();
            report.usage = self.inner.usage_views();
            return Ok(report);
        }
        let helper = self.inner.helper()?;
        let (verified, vanished) = self.inner.reconcile_accounts(&ids, cancel);
        report.vanished = vanished;
        let live: Vec<TrackedSession> = self
            .inner
            .st()
            .ledger
            .all_live()
            .filter(|e| ids.contains(&e.account))
            .cloned()
            .collect();
        let fresh: BTreeSet<AccountId> = match helper.usage_many(&ids, cancel) {
            Ok(results) => {
                let ok = results
                    .iter()
                    .filter(|(_, r)| r.is_ok())
                    .map(|(i, _)| i.clone())
                    .collect();
                self.inner.record_usage(results, &verified);
                ok
            }
            Err(e) => {
                self.inner.record_usage(
                    ids.iter().map(|i| (i.clone(), Err(e.clone()))).collect(),
                    &verified,
                );
                BTreeSet::new()
            }
        };
        let now = self.inner.now();
        let vanished: BTreeSet<(AccountId, String)> = report
            .vanished
            .iter()
            .filter_map(|r| r.name.clone().map(|n| (r.account.clone(), n)))
            .collect();
        for e in live {
            if vanished.contains(&(e.account.clone(), e.name.clone())) {
                continue;
            }
            let (snapshot, rate) = {
                let st = self.inner.st();
                let u = st.usage.get(&e.account);
                (
                    u.and_then(|u| u.snapshot),
                    u.and_then(|u| u.attribution.rate_of(&e.name)),
                )
            };
            let rate = fresh.contains(&e.account).then_some(rate).flatten();
            report.decisions.push(evaluate_guard_session(
                &e,
                now,
                snapshot.as_ref(),
                rate,
                |meter| {
                    self.inner
                        .st()
                        .ledger
                        .change(&e.account, &e.name, |x| x.spend = meter);
                },
                |target, reason| {
                    // A stop can take long and the app can quit before it returns: save first.
                    let _ = self.inner.st().ledger.save_changes();
                    self.inner.stop(target, &StopOptions { reason }, cancel)
                },
            ));
        }
        let _ = self.inner.st().ledger.save_changes();
        report.usage = self.inner.usage_views();
        Ok(report)
    }

    fn open_tunnel(&self, spec: TunnelSpec, events: Events<TunnelEvent>) -> Result<TunnelId> {
        let cancel = CancelToken::new();
        let (_g, _cli, state) = self.inner.cli_for(&spec.account, &cancel)?;
        let ctx = TunnelCtx {
            host: self.inner.cfg.host.clone(),
            python: self.inner.toolchain()?.helper_python,
            base_env: self.inner.cfg.base_env.clone(),
            state_file: state,
            clock: self.inner.cfg.clock.clone(),
        };
        self.inner.tunnels.open(ctx, spec, Some(events))
    }

    fn close_tunnel(&self, id: TunnelId) -> Result<()> {
        self.inner.tunnels.close(id)
    }

    fn tunnels(&self) -> Vec<TunnelInfo> {
        self.inner.tunnels.list()
    }

    fn start_code(
        &self,
        target: &RuntimeRef,
        language: CodeLanguage,
        code: &str,
        cancel: &CancelToken,
    ) -> Result<CodeRun> {
        let session = target_name(target)?;
        let (_g, cli, state) = self.inner.cli_for(&target.account, cancel)?;
        let id = make_run_id("code");
        let env = [(vm::ENV_RUN_ID.to_owned(), id.clone())];
        let snippet = vm::code_launch_snippet(language, code.as_bytes());
        let started = cli.exec_json(&state, &session, &env, &snippet, 120, cancel)?;
        Ok(CodeRun {
            runtime: target.clone(),
            session,
            dir: vm::parse_code_launch(&started)?,
            id,
        })
    }

    fn poll_code(&self, run: &CodeRun, offset: u64, cancel: &CancelToken) -> Result<CodePoll> {
        let (_g, cli, state) = self.inner.cli_for(&run.runtime.account, cancel)?;
        let env = [
            (vm::ENV_RUN_ID.to_owned(), run.id.clone()),
            (vm::ENV_LOG_OFFSET.to_owned(), offset.to_string()),
        ];
        let read = cli.exec_json(
            &state,
            &run.session,
            &env,
            &vm::code_poll_snippet(),
            60,
            cancel,
        )?;
        vm::parse_code_poll(&read)
    }

    fn stop_code(&self, run: &CodeRun, cancel: &CancelToken) -> Result<bool> {
        let (_g, cli, state) = self.inner.cli_for(&run.runtime.account, cancel)?;
        let env = [(vm::ENV_RUN_ID.to_owned(), run.id.clone())];
        let stopped = cli.exec_json(
            &state,
            &run.session,
            &env,
            &vm::code_stop_snippet(),
            60,
            cancel,
        )?;
        Ok(stopped
            .get("signalled")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false))
    }

    fn check_for_update(&self, cancel: &CancelToken) -> Result<crate::update::UpdateStatus> {
        crate::update::check_this_app(&*self.inner.cfg.http, cancel)
    }

    fn self_update(&self) -> SelfUpdate {
        match updater::layout::this_copy() {
            Ok(_) => SelfUpdate::Supported,
            Err(reason) => SelfUpdate::Unsupported(reason),
        }
    }

    fn install_update(
        &self,
        release: &crate::update::Release,
        events: Events<UpdateProgress>,
        cancel: &CancelToken,
    ) -> Result<Installed> {
        let (install, platform, target) = updater::layout::this_copy().map_err(|reason| {
            Error::new(ErrorKind::Unsupported)
                .detail(format!("this copy cannot update itself: {reason:?}"))
        })?;
        let (owner, repo) =
            crate::update::repo_slug(crate::update::REPOSITORY).ok_or_else(|| {
                Error::new(ErrorKind::Other)
                    .with("repository", crate::update::REPOSITORY)
                    .detail("the package repository is not a GitHub URL")
            })?;
        // `ditto` and `codesign` run on this computer (scripts run in WSL on Windows).
        let local = Host::Local;
        let mac = updater::SystemMacTools {
            host: &local,
            cancel,
        };
        updater::Update {
            http: &*self.inner.cfg.http,
            mac: &mac,
            install,
            platform,
            target,
            owner: &owner,
            repo: &repo,
            release: release.clone(),
            keys: updater::verify::trusted_keys()?,
            args: updater::restart_args(),
        }
        .run(&events, cancel)
    }

    fn relaunch(&self, installed: &Installed) -> Result<()> {
        let Some(relaunch) = &installed.relaunch else {
            return Ok(());
        };
        if !relaunch.launcher {
            return Host::Local.launch_detached(&relaunch.program, &relaunch.args);
        }
        let program = relaunch.program.to_string_lossy();
        let out = Host::Local.run_program(
            &program,
            &relaunch.args,
            &[],
            &CancelToken::new(),
            Some(LAUNCHER_TIMEOUT),
        )?;
        if out.success() {
            Ok(())
        } else {
            Err(Error::new(ErrorKind::Io).detail(format!(
                "{program}: {}",
                crate::host::tail(&out.stderr, 300)
            )))
        }
    }

    fn remove_update_leftovers(&self) {
        let Ok((install, ..)) = updater::layout::this_copy() else {
            return;
        };
        let Some(folder) = install.folder() else {
            return;
        };
        // On Windows the replaced program can be deleted only once it has exited, which the
        // version that started this one does moments after starting it. (A folder an update in
        // another copy still uses is left too, and tried again.)
        for _ in 0..LEFTOVER_TRIES {
            if updater::replace::remove_leftovers(folder) == 0 {
                return;
            }
            std::thread::sleep(LEFTOVER_RETRY);
        }
    }
}

const LEFTOVER_TRIES: u32 = 20;
const LEFTOVER_RETRY: Duration = Duration::from_millis(500);
/// How long `open` may take to hand the new version to Launch Services.
const LAUNCHER_TIMEOUT: Duration = Duration::from_secs(60);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_script_upgrades_existing_cli() {
        for method in [
            InstallMethod::Uv,
            InstallMethod::InstallUvThenCli,
            InstallMethod::PipUser,
        ] {
            let script = install_script(method);
            assert!(
                script.contains("--upgrade"),
                "{method:?} script must pass --upgrade so outdated CLIs actually upgrade: {script}"
            );
        }
    }
}
