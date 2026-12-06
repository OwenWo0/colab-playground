use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::clock::serde_secs;
use crate::defaults::Defaults;
use crate::error::Error;
use crate::provision::ProvisionSpec;
use crate::sessions::{Accelerator, HardwareRate};
pub const HISTORY_CAPACITY: usize = 120;

const NO_RATE: f64 = 1e-9;

// Runtimes stopped together can drop off Colab's account burn rate at different times, so the rate
// must hold steady before measuring a session from it.
const MEASURE_HOLD: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub balance_cu: f64,
    pub rate_cu_per_hour: f64,
    pub assignments: u32,
}

impl Usage {
    pub fn sole_session<'a>(&self, live: &'a BTreeSet<String>) -> Option<&'a str> {
        let burning = self.rate_cu_per_hour.is_finite() && self.rate_cu_per_hour > NO_RATE;
        if self.assignments != 1 || live.len() != 1 || !burning {
            return None;
        }
        live.first().map(String::as_str)
    }
}

pub fn published_rate(
    accelerator: Accelerator,
    high_mem: bool,
    vram_gib: Option<u32>,
) -> Option<f64> {
    let high_mem = high_mem && accelerator.supports_high_mem();
    let rate = match (accelerator, high_mem, vram_gib) {
        (Accelerator::None, false, _) => 0.08,
        (Accelerator::None, true, _) => 0.26,
        (Accelerator::T4, false, _) => 1.07,
        (Accelerator::T4, true, _) => 1.41,
        (Accelerator::L4, ..) => 1.54,
        (Accelerator::G4, ..) => 11.20,
        (Accelerator::A100, false, Some(40)) => 9.59,
        (Accelerator::A100, true, Some(80)) => 13.10,
        (Accelerator::A100, ..) => return None,
        (Accelerator::H100, ..) => 18.05,
        (Accelerator::TpuV5e1, ..) => 2.92,
        (Accelerator::TpuV6e1, ..) => 4.08,
    };
    Some(rate)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RateFigure {
    Measured(RateReading),
    Published(f64),
}

impl RateFigure {
    pub fn cu_per_hour(self) -> f64 {
        match self {
            RateFigure::Measured(reading) => reading.cu_per_hour,
            RateFigure::Published(rate) => rate,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExpectedRate {
    pub vram_gib: Option<u32>,
    pub figure: Option<RateFigure>,
}

pub fn expected_rates(spec: &ProvisionSpec, measured: &[HardwareRate]) -> Vec<ExpectedRate> {
    let sizes: Vec<Option<u32>> = match spec.accelerator.vram_choices_gib() {
        [_, _, ..] => spec.possible_vram_gib().into_iter().map(Some).collect(),
        _ => vec![None],
    };
    sizes
        .into_iter()
        .map(|vram_gib| {
            let reading = measured
                .iter()
                .find(|r| r.matches(spec.accelerator, spec.high_mem) && r.vram_gib == vram_gib)
                .map(|r| r.reading);
            let figure = match reading {
                Some(reading) => Some(RateFigure::Measured(reading)),
                None => published_rate(spec.accelerator, spec.high_mem, vram_gib)
                    .map(RateFigure::Published),
            };
            ExpectedRate { vram_gib, figure }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RateReading {
    pub cu_per_hour: f64,
    #[serde(with = "serde_secs")]
    pub at: SystemTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct UsageSnapshot {
    pub balance_cu: f64,
    pub rate_cu_per_hour: f64,
    pub assignments: u32,
    #[serde(with = "serde_secs")]
    pub fetched_at: SystemTime,
    pub stale: bool,
}

impl UsageSnapshot {
    pub fn new(usage: Usage, at: SystemTime) -> Self {
        UsageSnapshot {
            balance_cu: usage.balance_cu,
            rate_cu_per_hour: usage.rate_cu_per_hour,
            assignments: usage.assignments,
            fetched_at: at,
            stale: false,
        }
    }

    pub fn usage(&self) -> Usage {
        Usage {
            balance_cu: self.balance_cu,
            rate_cu_per_hour: self.rate_cu_per_hour,
            assignments: self.assignments,
        }
    }

    pub fn eta(&self) -> Option<Duration> {
        if self.balance_cu <= 0.0 {
            return Some(Duration::ZERO);
        }
        if self.rate_cu_per_hour <= 0.0 || !self.rate_cu_per_hour.is_finite() {
            return None;
        }
        Some(Duration::from_secs_f64(
            (self.balance_cu / self.rate_cu_per_hour * 3600.0).min(1e12),
        ))
    }

    pub fn projected_balance(&self, now: SystemTime) -> f64 {
        let age_h = now
            .duration_since(self.fetched_at)
            .unwrap_or_default()
            .as_secs_f64()
            / 3600.0;
        self.balance_cu - self.rate_cu_per_hour.max(0.0) * age_h
    }

    pub fn is_fresh(&self, now: SystemTime, max_age: Duration) -> bool {
        !self.stale && now.duration_since(self.fetched_at).unwrap_or_default() <= max_age
    }
}

pub fn poll_due(
    last_attempt: Option<SystemTime>,
    now: SystemTime,
    has_sessions: bool,
    defaults: &Defaults,
) -> bool {
    match last_attempt {
        None => true,
        Some(t) => {
            now.duration_since(t).unwrap_or_default() >= defaults.usage_poll_interval(has_sessions)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BalancePoint {
    #[serde(with = "serde_secs")]
    pub at: SystemTime,
    pub balance_cu: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BalanceHistory {
    capacity: usize,
    points: VecDeque<BalancePoint>,
}

impl Default for BalanceHistory {
    fn default() -> Self {
        BalanceHistory::with_capacity(HISTORY_CAPACITY)
    }
}

impl BalanceHistory {
    pub fn with_capacity(capacity: usize) -> Self {
        BalanceHistory {
            capacity: capacity.max(1),
            points: VecDeque::new(),
        }
    }

    pub fn push(&mut self, at: SystemTime, balance_cu: f64) {
        if let Some(last) = self.points.back_mut()
            && last.at == at
        {
            last.balance_cu = balance_cu;
            return;
        }
        self.points.push_back(BalancePoint { at, balance_cu });
        while self.points.len() > self.capacity {
            self.points.pop_front();
        }
    }

    pub fn points(&self) -> Vec<BalancePoint> {
        self.points.iter().copied().collect()
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RateAttribution {
    last_rate: Option<f64>,
    rates: BTreeMap<String, Option<f64>>,
    #[serde(default)]
    measured: BTreeMap<String, f64>,
    #[serde(skip)]
    last_assignments: Option<u32>,
    #[serde(skip)]
    remainder: Option<Remainder>,
}

#[derive(Debug, Clone, PartialEq)]
struct Remainder {
    name: String,
    sessions: BTreeSet<String>,
    followed: bool,
    since: SystemTime,
    replaced: Option<Option<f64>>,
}

impl RateAttribution {
    pub fn observe(&mut self, account_rate: f64, assignments: u32, live: &BTreeSet<String>) {
        let rate = account_rate.max(0.0);
        let mut freed = 0.0;
        self.rates.retain(|name, r| {
            if live.contains(name) {
                true
            } else {
                freed += r.unwrap_or(0.0);
                false
            }
        });
        let started: Vec<String> = live
            .iter()
            .filter(|n| !self.rates.contains_key(*n))
            .cloned()
            .collect();
        let delta_share = match self.last_rate {
            Some(prev) if !started.is_empty() => {
                let delta = rate - prev + freed;
                (delta > NO_RATE).then(|| delta / started.len() as f64)
            }
            _ => None,
        };
        for name in started {
            self.rates.insert(name, delta_share);
        }
        let unknown: Vec<String> = self
            .rates
            .iter()
            // A cache written before zero shares were left unknown can hold one.
            .filter(|(_, r)| r.is_none_or(|r| r <= NO_RATE))
            .map(|(n, _)| n.clone())
            .collect();
        if !unknown.is_empty() {
            let known: f64 = self.rates.values().flatten().sum();
            let unmanaged = (assignments as usize).saturating_sub(live.len());
            let share = (rate - known).max(0.0) / (unknown.len() + unmanaged) as f64;
            if share > NO_RATE {
                for name in unknown {
                    self.rates.insert(name, Some(share));
                }
            }
        }
        self.last_rate = Some(rate);
    }

    pub fn observe_at(
        &mut self,
        now: SystemTime,
        account_rate: f64,
        assignments: u32,
        live: &BTreeSet<String>,
        verified: bool,
    ) {
        let rate = account_rate.max(0.0);
        let moved = self.last_rate.map(|last| (last - rate).abs() > NO_RATE);
        let recounted = self.last_assignments.replace(assignments) != Some(assignments);
        let gone = self.rates.keys().any(|name| !live.contains(name));
        self.observe(account_rate, assignments, live);
        self.measured.retain(|name, _| live.contains(name));
        // A runtime outside the app burns a part of the account rate that no
        // measurement covers.
        if live.len() != assignments as usize {
            self.remainder = None;
            return;
        }
        let mut remainder = match self.remainder.take() {
            Some(mut remainder) if remainder.sessions == *live => {
                if moved == Some(true) {
                    // The rate moved with nothing coming or going, so what
                    // this spell measured may have been only part of its way.
                    if let Some(before) = remainder.replaced.take() {
                        match before {
                            Some(r) => self.measured.insert(remainder.name.clone(), r),
                            None => self.measured.remove(&remainder.name),
                        };
                    }
                    remainder.followed = true;
                    remainder.since = now;
                } else if now < remainder.since {
                    // The system time was set back.
                    remainder.since = now;
                }
                remainder
            }
            _ => {
                // The account's only runtime needs no other measurement, so it
                // is measured again even if it was before.
                let candidates: Vec<&String> = if live.len() == 1 {
                    live.iter().collect()
                } else {
                    live.iter()
                        .filter(|name| !self.measured.contains_key(*name))
                        .collect()
                };
                let [name] = candidates.as_slice() else {
                    self.remainder = None;
                    return;
                };
                Remainder {
                    name: (*name).clone(),
                    sessions: live.clone(),
                    // The first reading has nothing to compare with. With no
                    // session gone and as many runtimes as before, the new
                    // session is most likely one the account already ran while
                    // the app set it up; one that took the place of a runtime
                    // outside the app moves the rate before the hold is over,
                    // as long as the rate follows within it.
                    followed: moved != Some(false) || (!recounted && !gone),
                    since: now,
                    replaced: None,
                }
            }
        };
        let held = now.duration_since(remainder.since).unwrap_or_default() >= MEASURE_HOLD;
        let beside: Option<f64> = remainder
            .sessions
            .iter()
            .filter(|name| **name != remainder.name)
            .map(|name| self.measured.get(name).copied())
            .sum();
        if let Some(left) = beside.map(|beside| rate - beside)
            && verified
            && remainder.followed
            && held
            && left.is_finite()
            && left > NO_RATE
        {
            let before = self.measured.insert(remainder.name.clone(), left);
            remainder.replaced.get_or_insert(before);
        }
        self.remainder = Some(remainder);
    }

    pub fn rate_of(&self, name: &str) -> Option<f64> {
        self.measured
            .get(name)
            .copied()
            .or_else(|| self.rates.get(name).copied().flatten())
    }

    pub fn rates(&self) -> BTreeMap<String, f64> {
        self.rates
            .keys()
            .filter_map(|n| self.rate_of(n).map(|r| (n.clone(), r)))
            .collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AccountUsage {
    pub snapshot: Option<UsageSnapshot>,
    #[serde(default)]
    pub managed_at_reading: Option<usize>,
    #[serde(default)]
    pub ownership_verified: bool,
    pub history: BalanceHistory,
    pub attribution: RateAttribution,
    #[serde(default, with = "serde_secs::option")]
    pub last_attempt: Option<SystemTime>,
    pub last_error: Option<Error>,
}

impl AccountUsage {
    pub fn record_success(
        &mut self,
        usage: Usage,
        now: SystemTime,
        live: &BTreeSet<String>,
        verified: bool,
    ) {
        self.snapshot = Some(UsageSnapshot::new(usage, now));
        self.managed_at_reading = Some(live.len());
        self.ownership_verified = live.is_empty() || verified;
        self.history.push(now, usage.balance_cu);
        self.attribution.observe_at(
            now,
            usage.rate_cu_per_hour,
            usage.assignments,
            live,
            verified,
        );
        self.last_attempt = Some(now);
        self.last_error = None;
    }

    pub fn record_failure(&mut self, error: Error, now: SystemTime) {
        if let Some(s) = self.snapshot.as_mut() {
            s.stale = true;
        }
        self.last_attempt = Some(now);
        self.last_error = Some(error);
    }

    pub fn unmanaged_runtimes(&self, known: usize) -> u32 {
        self.snapshot
            .map(|s| {
                s.assignments
                    .saturating_sub(self.managed_at_reading.unwrap_or(known) as u32)
            })
            .unwrap_or(0)
    }
}

pub fn totals<'a>(snapshots: impl IntoIterator<Item = Option<&'a UsageSnapshot>>) -> UsageTotals {
    let mut t = UsageTotals {
        balance_cu: 0.0,
        rate_cu_per_hour: 0.0,
        accounts: 0,
        complete: true,
        any_stale: false,
    };
    for s in snapshots {
        match s {
            Some(s) => {
                t.balance_cu += s.balance_cu;
                t.rate_cu_per_hour += s.rate_cu_per_hour;
                t.accounts += 1;
                t.any_stale |= s.stale;
            }
            None => t.complete = false,
        }
    }
    t
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct UsageTotals {
    pub balance_cu: f64,
    pub rate_cu_per_hour: f64,
    pub accounts: u32,
    pub complete: bool,
    pub any_stale: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + s)
    }
    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }
    fn u(b: f64, r: f64, n: u32) -> Usage {
        Usage {
            balance_cu: b,
            rate_cu_per_hour: r,
            assignments: n,
        }
    }

    #[test]
    fn cadence() {
        let d = Defaults::default();
        assert!(poll_due(None, t(0), false, &d));
        assert!(!poll_due(Some(t(0)), t(29), true, &d));
        assert!(poll_due(Some(t(0)), t(30), true, &d));
        assert!(!poll_due(Some(t(0)), t(299), false, &d));
        assert!(poll_due(Some(t(0)), t(300), false, &d));
        let fast = Defaults {
            usage_poll_active: Duration::from_secs(5),
            ..Defaults::default()
        };
        assert!(poll_due(Some(t(0)), t(5), true, &fast));
    }

    #[test]
    fn a_reading_measures_the_only_runtime_of_an_account() {
        let one = set(&["s1"]);
        assert_eq!(u(50.0, 4.82, 1).sole_session(&one), Some("s1"));
        // A runtime the app does not manage, a second session, or no rate yet.
        assert_eq!(u(50.0, 6.58, 2).sole_session(&one), None);
        assert_eq!(u(50.0, 6.58, 2).sole_session(&set(&["s1", "s2"])), None);
        assert_eq!(u(50.0, 0.0, 1).sole_session(&one), None);
        assert_eq!(u(50.0, 4.82, 1).sole_session(&set(&[])), None);
    }

    #[test]
    fn published_rates_follow_the_machine_shape_and_the_card() {
        assert_eq!(published_rate(Accelerator::T4, false, None), Some(1.07));
        assert_eq!(published_rate(Accelerator::T4, true, None), Some(1.41));
        // An L4 has one machine shape, so the high-RAM option changes nothing.
        assert_eq!(
            published_rate(Accelerator::L4, true, None),
            published_rate(Accelerator::L4, false, None)
        );
        // Published: a 40 GB A100 on the standard shape and an 80 GB one on the high-RAM shape.
        assert_eq!(
            published_rate(Accelerator::A100, false, Some(40)),
            Some(9.59)
        );
        assert_eq!(
            published_rate(Accelerator::A100, true, Some(80)),
            Some(13.10)
        );
        assert_eq!(published_rate(Accelerator::A100, false, Some(80)), None);
        assert_eq!(published_rate(Accelerator::A100, true, Some(40)), None);
    }

    #[test]
    fn expected_rates_give_one_figure_per_card_a_runtime_can_get() {
        use crate::provision::OnExhausted;
        let spec = |accelerator, high_mem, min_vram_mib| ProvisionSpec {
            high_mem,
            min_vram_mib,
            ..ProvisionSpec::new("s", accelerator, &Defaults::default())
        };
        let measured = |high_mem, vram_gib, cu_per_hour| HardwareRate {
            accelerator: Accelerator::A100,
            high_mem,
            vram_gib,
            reading: RateReading {
                cu_per_hour,
                at: t(0),
            },
        };
        let cards = |spec: &ProvisionSpec, rates: &[HardwareRate]| {
            expected_rates(spec, rates)
                .into_iter()
                .map(|e| (e.vram_gib, e.figure.map(RateFigure::cu_per_hour)))
                .collect::<Vec<_>>()
        };

        // Hardware that comes in one size has one figure, as before.
        assert_eq!(
            cards(&spec(Accelerator::T4, false, None), &[]),
            [(None, Some(1.07))]
        );
        // An A100 can be either card; nobody published the other pairing of each shape.
        let standard = spec(Accelerator::A100, false, None);
        assert_eq!(
            cards(&standard, &[]),
            [(Some(40), Some(9.59)), (Some(80), None)]
        );
        assert_eq!(
            cards(&spec(Accelerator::A100, true, None), &[]),
            [(Some(40), None), (Some(80), Some(13.10))]
        );
        // A measurement counts for its own card and machine shape only.
        let big = measured(false, Some(80), 6.1);
        let big_high_ram = measured(true, Some(80), 7.9);
        let rates = expected_rates(&standard, &[big_high_ram, big]);
        assert_eq!(rates[0].figure, Some(RateFigure::Published(9.59)));
        assert_eq!(rates[1].figure, Some(RateFigure::Measured(big.reading)));

        // A minimum that only the 80 GB card meets leaves that card, unless the last attempt
        // keeps a smaller one; a minimum no card meets leaves them all.
        let at_least_70 = spec(Accelerator::A100, false, Some(70_000));
        assert_eq!(cards(&at_least_70, &[big]), [(Some(80), Some(6.1))]);
        let keep_last = ProvisionSpec {
            on_exhausted: OnExhausted::KeepLast,
            ..at_least_70
        };
        assert_eq!(cards(&keep_last, &[big]).len(), 2);
        assert_eq!(
            cards(&spec(Accelerator::A100, false, Some(200_000)), &[]).len(),
            2
        );
    }

    #[test]
    fn eta_and_projection() {
        let s = UsageSnapshot::new(u(10.0, 4.0, 1), t(0));
        assert_eq!(s.eta(), Some(Duration::from_secs(9000)));
        assert_eq!(UsageSnapshot::new(u(10.0, 0.0, 0), t(0)).eta(), None);
        assert_eq!(
            UsageSnapshot::new(u(0.0, 4.0, 1), t(0)).eta(),
            Some(Duration::ZERO)
        );
        assert!((s.projected_balance(t(1800)) - 8.0).abs() < 1e-9);
        assert!(s.is_fresh(t(60), Duration::from_secs(300)));
        assert!(!s.is_fresh(t(301), Duration::from_secs(300)));
    }

    #[test]
    fn failure_marks_stale_and_keeps_values() {
        let mut a = AccountUsage::default();
        a.record_failure(Error::new(crate::ErrorKind::Http), t(0));
        assert!(a.snapshot.is_none(), "unknown stays unknown, not zero");
        a.record_success(u(50.0, 5.0, 1), t(30), &set(&["s1"]), true);
        a.record_failure(Error::new(crate::ErrorKind::Http), t(60));
        let s = a.snapshot.unwrap();
        assert!(s.stale);
        assert_eq!(s.balance_cu, 50.0);
        assert_eq!(a.last_attempt, Some(t(60)));
        assert!(!s.is_fresh(t(61), Duration::from_secs(300)));
    }

    #[test]
    fn history_is_a_ring_buffer() {
        let mut h = BalanceHistory::with_capacity(3);
        for i in 0..5 {
            h.push(t(i), i as f64);
        }
        h.push(t(4), 40.0);
        let p = h.points();
        assert_eq!(p.len(), 3);
        assert_eq!(p[0].balance_cu, 2.0);
        assert_eq!(p[2].balance_cu, 40.0);
    }

    #[test]
    fn attribution_from_rate_deltas() {
        let mut a = RateAttribution::default();
        a.observe(0.0, 0, &set(&[]));
        // s1 starts: rate goes 0 -> 11.8, all of it is s1.
        a.observe(11.8, 1, &set(&["s1"]));
        assert_eq!(a.rate_of("s1"), Some(11.8));
        // s2 (a T4) starts: +1.8.
        a.observe(13.6, 2, &set(&["s1", "s2"]));
        assert!((a.rate_of("s2").unwrap() - 1.8).abs() < 1e-9);
        assert_eq!(a.rate_of("s1"), Some(11.8));
        // s1 stops and s3 starts in the same interval: s3 gets the change plus s1's freed rate.
        a.observe(7.0, 2, &set(&["s2", "s3"]));
        assert!((a.rate_of("s3").unwrap() - 5.2).abs() < 1e-9);
        assert_eq!(a.rate_of("s1"), None);
    }

    #[test]
    fn ambiguous_starts_split_evenly_with_unmanaged() {
        let mut a = RateAttribution::default();
        // First reading ever: two sessions plus one unmanaged runtime share 9 CU/h.
        a.observe(9.0, 3, &set(&["a", "b"]));
        assert_eq!(a.rate_of("a"), Some(3.0));
        assert_eq!(a.rate_of("b"), Some(3.0));
        // Two start together: the increase is split evenly.
        a.observe(13.0, 5, &set(&["a", "b", "c", "d"]));
        assert_eq!(a.rate_of("c"), Some(2.0));
        assert_eq!(a.rate_of("d"), Some(2.0));
        // A start without a rate increase (already billed at the previous
        // reading) falls back to the unexplained remainder.
        let mut b = RateAttribution::default();
        b.observe(5.0, 1, &set(&[]));
        b.observe(5.0, 1, &set(&["late"]));
        assert_eq!(b.rate_of("late"), Some(5.0));
    }

    #[test]
    fn a_start_the_rate_lags_behind_stays_unknown_until_its_rate_shows() {
        let mut a = RateAttribution::default();
        a.observe(0.0, 0, &set(&[]));
        a.observe(0.0, 1, &set(&["h"]));
        assert_eq!(a.rate_of("h"), None);
        a.observe(0.0, 1, &set(&["h"]));
        assert_eq!(a.rate_of("h"), None);
        a.observe(18.3, 1, &set(&["h"]));
        assert_eq!(a.rate_of("h"), Some(18.3));
        // Beside a known session it gets the remainder once that shows.
        a.observe(18.3, 2, &set(&["h", "t"]));
        assert_eq!(a.rate_of("t"), None);
        a.observe(20.06, 2, &set(&["h", "t"]));
        assert!((a.rate_of("t").unwrap() - 1.76).abs() < 1e-9);
        assert_eq!(a.rate_of("h"), Some(18.3));
        // On the first reading too.
        let mut first = RateAttribution::default();
        first.observe(0.0, 1, &set(&["x"]));
        assert_eq!(first.rate_of("x"), None);
        assert!(first.rates().is_empty());
    }

    #[test]
    fn a_lagging_start_beside_an_unmanaged_runtime_takes_its_share_at_once() {
        // An estimate the spend cap can stop on, rather than unknown for as long as it runs.
        let mut a = RateAttribution::default();
        a.observe(5.0, 1, &set(&[]));
        a.observe(5.0, 2, &set(&["m"]));
        assert_eq!(a.rate_of("m"), Some(2.5));
    }

    #[test]
    fn spend_of_a_start_the_rate_lags_behind_counts_from_its_start() {
        use crate::guard::{Concern, Decision, GuardPolicy, Limit, SpendMeter, evaluate};
        let policy = GuardPolicy {
            max_spend_cu: Some(9.0),
            ..GuardPolicy::unlimited()
        };
        let mut a = RateAttribution::default();
        let mut meter = SpendMeter::new(t(0));
        a.observe(0.0, 0, &set(&[]));
        a.observe(0.0, 1, &set(&["h"]));
        meter.record(t(30), a.rate_of("h"));
        assert_eq!(
            evaluate(&policy, t(30), None, &meter),
            Decision::Warn(vec![Concern::UsageUnknown {
                limit: Limit::Spend
            }])
        );
        a.observe(18.3, 1, &set(&["h"]));
        meter.record(t(1800), a.rate_of("h"));
        assert!((meter.spend().unwrap() - 9.15).abs() < 1e-9);
        assert!(matches!(
            evaluate(&policy, t(1800), None, &meter),
            Decision::Stop(_)
        ));
    }

    #[test]
    fn a_zero_share_from_an_older_cache_is_worked_out_again() {
        let mut a: RateAttribution =
            serde_json::from_value(serde_json::json!({"last_rate": 0.0, "rates": {"h": 0.0}}))
                .unwrap();
        a.observe(18.3, 1, &set(&["h"]));
        assert_eq!(a.rate_of("h"), Some(18.3));
    }

    fn read(a: &mut RateAttribution, at: u64, rate: f64, assignments: u32, live: &[&str]) {
        a.observe_at(t(at), rate, assignments, &set(live), true);
    }

    fn rate(a: &RateAttribution, name: &str) -> Option<f64> {
        a.rate_of(name).map(|r| (r * 1e6).round() / 1e6)
    }

    fn a100_and_t4_together() -> RateAttribution {
        let mut a = RateAttribution::default();
        read(&mut a, 0, 0.0, 0, &[]);
        read(&mut a, 30, 13.53, 2, &["a100", "t4"]);
        assert_eq!(rate(&a, "t4"), Some(6.765));
        a
    }

    #[test]
    fn a_session_left_alone_is_measured_once_the_rate_holds() {
        let mut a = a100_and_t4_together();
        // The A100 stops, and the rate falls in the same reading.
        read(&mut a, 600, 1.76, 1, &["t4"]);
        for at in [630, 660, 690] {
            read(&mut a, at, 1.76, 1, &["t4"]);
            assert_eq!(rate(&a, "t4"), Some(6.765), "at {at}");
        }
        read(&mut a, 720, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(1.76));
        assert_eq!(a.rates(), BTreeMap::from([("t4".to_owned(), 1.76)]));
    }

    #[test]
    fn a_rate_that_has_yet_to_fall_measures_nothing() {
        let mut a = a100_and_t4_together();
        // The A100 stops, and the account rate keeps its share for five minutes.
        for at in (600..=900).step_by(30) {
            read(&mut a, at, 13.53, 1, &["t4"]);
            assert_eq!(rate(&a, "t4"), Some(6.765), "at {at}");
        }
        read(&mut a, 930, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(6.765));
        read(&mut a, 1050, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(1.76));
    }

    fn two_runtimes_leave(cpu_falls: u64) -> RateAttribution {
        let mut a = RateAttribution::default();
        read(&mut a, 0, 0.08, 1, &[]);
        read(&mut a, 30, 13.61, 3, &["a100", "t4"]);
        assert_eq!(rate(&a, "t4"), Some(6.765));
        for at in (600..cpu_falls).step_by(30) {
            read(&mut a, at, 1.84, 1, &["t4"]);
        }
        a
    }

    #[test]
    fn runtimes_that_leave_the_rate_one_after_the_other_are_measured_after_both() {
        let mut a = two_runtimes_leave(660);
        assert_eq!(rate(&a, "t4"), Some(6.765));
        for at in (660..=750).step_by(30) {
            read(&mut a, at, 1.76, 1, &["t4"]);
            assert_eq!(rate(&a, "t4"), Some(6.765), "at {at}");
        }
        read(&mut a, 780, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(1.76));
    }

    #[test]
    fn a_rate_that_moves_after_a_measurement_takes_it_back() {
        // The CPU's rate leaves three minutes after the A100's: the first
        // fall held for two minutes, so it was taken for the T4's.
        let mut a = two_runtimes_leave(780);
        assert_eq!(rate(&a, "t4"), Some(1.84));
        read(&mut a, 780, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(6.765));
        read(&mut a, 900, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(1.76));
    }

    #[test]
    fn a_rate_that_moves_after_a_measurement_puts_back_the_one_before() {
        let mut a = RateAttribution::default();
        read(&mut a, 0, 0.0, 0, &[]);
        read(&mut a, 30, 1.76, 1, &["t4"]);
        read(&mut a, 150, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(1.76));
        // An A100 and an unmanaged CPU join and go again; the rate falls by
        // the A100 first, and by the CPU three minutes later.
        read(&mut a, 300, 13.61, 3, &["a100", "t4"]);
        assert_eq!(rate(&a, "t4"), Some(1.76));
        for at in (600..780).step_by(30) {
            read(&mut a, at, 1.84, 1, &["t4"]);
        }
        assert_eq!(rate(&a, "t4"), Some(1.84));
        read(&mut a, 780, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(1.76));
    }

    #[test]
    fn a_reading_the_listing_did_not_verify_measures_nothing() {
        let mut a = a100_and_t4_together();
        for at in (600..=720).step_by(30) {
            a.observe_at(t(at), 1.76, 1, &set(&["t4"]), false);
        }
        assert_eq!(rate(&a, "t4"), Some(6.765));
        read(&mut a, 750, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(1.76));
    }

    #[test]
    fn a_measurement_stays_beside_new_sessions_and_ends_with_its_session() {
        let mut a = a100_and_t4_together();
        read(&mut a, 600, 1.76, 1, &["t4"]);
        read(&mut a, 720, 1.76, 1, &["t4"]);
        // An L4 (4.82) starts: its estimate is the rise, as before.
        read(&mut a, 750, 6.58, 2, &["l4", "t4"]);
        assert_eq!(rate(&a, "t4"), Some(1.76));
        assert_eq!(rate(&a, "l4"), Some(4.82));
        read(&mut a, 780, 4.82, 1, &["l4"]);
        assert_eq!(rate(&a, "t4"), None);
        assert_eq!(a.rates(), BTreeMap::from([("l4".to_owned(), 4.82)]));
    }

    #[test]
    fn a_session_alone_from_the_first_reading_is_measured_once_the_rate_holds() {
        // The app starts while the account rate still holds a runtime that
        // went just before: the first reading takes it for the T4's.
        let mut a = RateAttribution::default();
        read(&mut a, 0, 13.53, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(13.53));
        read(&mut a, 60, 1.76, 1, &["t4"]);
        read(&mut a, 150, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(13.53));
        read(&mut a, 180, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(1.76));
    }

    #[test]
    fn a_system_time_set_back_starts_the_hold_again() {
        let mut a = a100_and_t4_together();
        read(&mut a, 600, 1.76, 1, &["t4"]);
        read(&mut a, 300, 1.76, 1, &["t4"]);
        read(&mut a, 390, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(6.765));
        read(&mut a, 420, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(1.76));
    }

    #[test]
    fn sessions_none_of_which_was_measured_keep_their_estimates() {
        let mut a = a100_and_t4_together();
        for at in (60..=600).step_by(30) {
            read(&mut a, at, 13.53, 2, &["a100", "t4"]);
        }
        assert_eq!(rate(&a, "a100"), Some(6.765));
        assert_eq!(rate(&a, "t4"), Some(6.765));
    }

    fn t4_measured_after_the_a100() -> RateAttribution {
        let mut a = a100_and_t4_together();
        read(&mut a, 600, 1.76, 1, &["t4"]);
        read(&mut a, 720, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(1.76));
        a
    }

    #[test]
    fn a_session_beside_a_measured_one_is_measured_once_the_rate_holds() {
        let mut a = t4_measured_after_the_a100();
        // A CPU (0.08) is set up: a reading shows its runtime and its rate
        // before the app has the session, so the session brings no rise, and
        // the T4's old share leaves it nothing.
        read(&mut a, 750, 1.84, 2, &["t4"]);
        for at in (780..=870).step_by(30) {
            read(&mut a, at, 1.84, 2, &["cpu", "t4"]);
            assert_eq!(rate(&a, "cpu"), None, "at {at}");
        }
        read(&mut a, 900, 1.84, 2, &["cpu", "t4"]);
        assert_eq!(rate(&a, "cpu"), Some(0.08));
        assert_eq!(rate(&a, "t4"), Some(1.76));
    }

    #[test]
    fn a_session_beside_a_measured_one_waits_for_its_rise() {
        let mut a = t4_measured_after_the_a100();
        // The CPU's rate shows two and a half minutes after the session.
        read(&mut a, 750, 1.76, 2, &["cpu", "t4"]);
        read(&mut a, 870, 1.76, 2, &["cpu", "t4"]);
        assert_eq!(rate(&a, "cpu"), None);
        read(&mut a, 900, 1.84, 2, &["cpu", "t4"]);
        read(&mut a, 990, 1.84, 2, &["cpu", "t4"]);
        assert_eq!(rate(&a, "cpu"), None);
        read(&mut a, 1020, 1.84, 2, &["cpu", "t4"]);
        assert_eq!(rate(&a, "cpu"), Some(0.08));
    }

    #[test]
    fn a_session_that_went_while_the_count_held_waits_for_the_rate_to_move() {
        let mut a = a100_and_t4_together();
        // The listing fails in the round in which Colab already counts one
        // runtime, so the A100 is still a session then. Its rate stays for
        // five minutes.
        a.observe_at(t(600), 13.53, 1, &set(&["a100", "t4"]), false);
        for at in (630..=900).step_by(30) {
            read(&mut a, at, 13.53, 1, &["t4"]);
            assert_eq!(rate(&a, "t4"), Some(6.765), "at {at}");
        }
        read(&mut a, 930, 1.76, 1, &["t4"]);
        read(&mut a, 1050, 1.76, 1, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(1.76));
    }

    #[test]
    fn a_session_in_place_of_another_runtime_is_measured_after_both_show() {
        let mut a = RateAttribution::default();
        read(&mut a, 0, 0.0, 0, &[]);
        read(&mut a, 30, 1.76, 1, &["t4"]);
        read(&mut a, 150, 1.76, 1, &["t4"]);
        // A CPU outside the app joins the T4.
        read(&mut a, 180, 1.84, 2, &["t4"]);
        // Between two readings the CPU stops and an A100 starts in its place.
        // The rate shows the A100 90 s later and loses the CPU 90 s after
        // that; until then the A100 takes the 0.08 the T4 leaves.
        read(&mut a, 210, 1.84, 2, &["a100", "t4"]);
        assert_eq!(rate(&a, "a100"), Some(0.08));
        for at in (300..=360).step_by(30) {
            read(&mut a, at, 13.61, 2, &["a100", "t4"]);
            assert_eq!(rate(&a, "a100"), Some(0.08), "at {at}");
        }
        for at in (390..=480).step_by(30) {
            read(&mut a, at, 13.53, 2, &["a100", "t4"]);
            assert_eq!(rate(&a, "a100"), Some(0.08), "at {at}");
        }
        read(&mut a, 510, 13.53, 2, &["a100", "t4"]);
        assert_eq!(rate(&a, "a100"), Some(11.77));
    }

    #[test]
    fn two_sessions_beside_a_measured_one_are_measured_once_one_is_left() {
        let mut a = t4_measured_after_the_a100();
        // An A100 and a CPU start together and share their rise.
        for at in (750..=1050).step_by(30) {
            read(&mut a, at, 13.61, 3, &["a100", "cpu", "t4"]);
        }
        assert_eq!(rate(&a, "a100"), Some(5.925));
        assert_eq!(rate(&a, "cpu"), Some(5.925));
        read(&mut a, 1080, 1.84, 2, &["cpu", "t4"]);
        read(&mut a, 1170, 1.84, 2, &["cpu", "t4"]);
        assert_eq!(rate(&a, "cpu"), Some(5.925));
        read(&mut a, 1200, 1.84, 2, &["cpu", "t4"]);
        assert_eq!(rate(&a, "cpu"), Some(0.08));
    }

    #[test]
    fn sessions_beside_a_runtime_outside_the_app_measure_nothing() {
        let mut a = t4_measured_after_the_a100();
        // A CPU outside the app joins the T4, then an A100 starts. A runtime
        // that came does not take back what the T4 alone measured.
        read(&mut a, 750, 1.84, 2, &["t4"]);
        assert_eq!(rate(&a, "t4"), Some(1.76));
        for at in (780..=1050).step_by(30) {
            read(&mut a, at, 13.61, 3, &["a100", "t4"]);
        }
        assert_eq!(rate(&a, "a100"), Some(11.77));
    }

    #[test]
    fn an_estimate_that_holds_a_runtime_outside_the_app_is_measured_once_it_stops() {
        let mut a = t4_measured_after_the_a100();
        // An A100 starts in the reading in which a CPU outside the app does,
        // so its rise holds both.
        for at in (750..=1050).step_by(30) {
            read(&mut a, at, 13.61, 3, &["a100", "t4"]);
        }
        assert_eq!(rate(&a, "a100"), Some(11.85));
        read(&mut a, 1080, 13.53, 2, &["a100", "t4"]);
        read(&mut a, 1170, 13.53, 2, &["a100", "t4"]);
        assert_eq!(rate(&a, "a100"), Some(11.85));
        read(&mut a, 1200, 13.53, 2, &["a100", "t4"]);
        assert_eq!(rate(&a, "a100"), Some(11.77));
    }

    #[test]
    fn unmanaged_and_totals() {
        let mut a = AccountUsage::default();
        a.record_success(u(80.0, 13.6, 3), t(0), &set(&["s1", "s2"]), true);
        assert_eq!(a.unmanaged_runtimes(2), 1);
        let s1 = UsageSnapshot::new(u(10.0, 1.0, 1), t(0));
        let mut s2 = UsageSnapshot::new(u(5.0, 2.0, 1), t(0));
        s2.stale = true;
        let tot = totals([Some(&s1), Some(&s2), None]);
        assert_eq!(tot.balance_cu, 15.0);
        assert_eq!(tot.accounts, 2);
        assert!(!tot.complete);
        assert!(tot.any_stale);
    }

    #[test]
    fn unmanaged_count_stays_with_the_reading() {
        let mut a = AccountUsage::default();
        assert_eq!(a.unmanaged_runtimes(0), 0);
        a.record_success(u(80.0, 13.6, 3), t(0), &set(&["s1", "s2"]), true);
        assert_eq!(
            a.unmanaged_runtimes(1),
            1,
            "a stop does not change the reading"
        );
        assert_eq!(
            a.unmanaged_runtimes(3),
            1,
            "a start does not hide a runtime"
        );
        a.record_failure(Error::new(crate::ErrorKind::Http), t(30));
        assert_eq!(a.unmanaged_runtimes(3), 1);
        a.record_success(u(79.0, 13.6, 5), t(60), &set(&["s1", "s2", "s3"]), true);
        assert_eq!(
            a.unmanaged_runtimes(0),
            2,
            "a successful reading updates the count"
        );
        a.record_success(u(78.0, 13.6, 1), t(90), &set(&["s1", "s2"]), true);
        assert_eq!(a.unmanaged_runtimes(0), 0, "subtraction saturates");
    }

    #[test]
    fn older_usage_caches_fall_back_to_known_sessions() {
        let mut a = AccountUsage::default();
        a.record_success(u(80.0, 13.6, 3), t(0), &set(&["s1", "s2"]), true);
        let mut value = serde_json::to_value(&a).unwrap();
        value.as_object_mut().unwrap().remove("managed_at_reading");
        value.as_object_mut().unwrap().remove("ownership_verified");
        let legacy: AccountUsage = serde_json::from_value(value).unwrap();
        assert_eq!(legacy.managed_at_reading, None);
        assert!(!legacy.ownership_verified);
        assert_eq!(legacy.unmanaged_runtimes(2), 1);
        let restored: AccountUsage =
            serde_json::from_value(serde_json::to_value(&a).unwrap()).unwrap();
        assert_eq!(restored.unmanaged_runtimes(0), 1);
    }
}
