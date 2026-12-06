use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::clock::serde_dur;
use crate::guard::GuardPolicy;
use crate::provision::{OnExhausted, ProvisionSpec, SessionLimit};
use crate::sessions::Accelerator;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Defaults {
    #[serde(with = "serde_dur::option")]
    pub max_runtime: Option<Duration>,
    pub max_spend_cu: Option<f64>,
    pub min_balance_cu: Option<f64>,
    #[serde(with = "serde_dur::option")]
    pub idle_timeout: Option<Duration>,
    pub max_concurrent_sessions: u32,
    pub max_attempts: u32,
    #[serde(with = "serde_dur")]
    pub retry_delay: Duration,
    #[serde(with = "serde_dur")]
    pub max_wait: Duration,
    pub on_exhausted: OnExhausted,
    #[serde(with = "serde_dur")]
    pub usage_poll_active: Duration,
    #[serde(with = "serde_dur")]
    pub usage_poll_idle: Duration,
    pub accelerator: Accelerator,
    pub high_mem: bool,
    pub min_vram_mib: Option<u32>,
    #[serde(with = "serde_dur")]
    pub winddown_grace: Duration,
}

impl Default for Defaults {
    fn default() -> Self {
        Defaults {
            max_runtime: Some(Duration::from_secs(2 * 3600)),
            max_spend_cu: None,
            min_balance_cu: None,
            idle_timeout: None,
            max_concurrent_sessions: 2,
            max_attempts: 3,
            retry_delay: Duration::from_secs(20),
            max_wait: Duration::from_secs(30 * 60),
            on_exhausted: OnExhausted::StopAndFail,
            usage_poll_active: Duration::from_secs(30),
            usage_poll_idle: Duration::from_secs(5 * 60),
            accelerator: Accelerator::A100,
            high_mem: false,
            min_vram_mib: None,
            winddown_grace: Duration::from_secs(300),
        }
    }
}

impl Defaults {
    pub fn guard_policy(&self) -> GuardPolicy {
        GuardPolicy {
            max_runtime: self.max_runtime,
            max_spend_cu: self.max_spend_cu,
            min_balance_cu: self.min_balance_cu,
            idle_timeout: self.idle_timeout,
        }
    }

    pub fn provision_spec(&self, name: impl Into<String>) -> ProvisionSpec {
        ProvisionSpec {
            name: name.into(),
            accelerator: self.accelerator,
            high_mem: self.high_mem,
            min_vram_mib: self.min_vram_mib,
            max_attempts: self.max_attempts,
            retry_delay: self.retry_delay,
            max_wait: self.max_wait,
            on_exhausted: self.on_exhausted,
            guard: self.guard_policy(),
        }
    }

    pub fn session_limit(&self) -> SessionLimit {
        SessionLimit {
            max_concurrent: self.max_concurrent_sessions,
            starting: Vec::new(),
        }
    }

    pub fn usage_poll_interval(&self, has_sessions: bool) -> Duration {
        if has_sessions {
            self.usage_poll_active
        } else {
            self.usage_poll_idle
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_defaults() {
        let d = Defaults::default();
        assert_eq!(d.max_runtime, Some(Duration::from_secs(7200)));
        assert_eq!(d.max_concurrent_sessions, 2);
        assert_eq!(d.max_attempts, 3);
        assert_eq!(d.retry_delay, Duration::from_secs(20));
        assert_eq!(d.max_wait, Duration::from_secs(1800));
        assert_eq!(d.on_exhausted, OnExhausted::StopAndFail);
        assert_eq!(d.usage_poll_interval(true), Duration::from_secs(30));
        assert_eq!(d.usage_poll_interval(false), Duration::from_secs(300));
        assert_eq!(d.max_spend_cu, None);
    }

    #[test]
    fn old_files_keep_loading_and_values_round_trip() {
        let d: Defaults = serde_json::from_str(r#"{"max_attempts": 5}"#).unwrap();
        assert_eq!(d.max_attempts, 5);
        assert_eq!(d.max_concurrent_sessions, 2);
        let d: Defaults =
            serde_json::from_str(r#"{"max_runtime": null, "unknown_future_field": 1}"#).unwrap();
        assert_eq!(d.max_runtime, None);
        let custom = Defaults {
            idle_timeout: Some(Duration::from_secs(900)),
            ..Defaults::default()
        };
        let back: Defaults =
            serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(back, custom);
    }

    #[test]
    fn builders_use_the_defaults() {
        let d = Defaults {
            max_attempts: 4,
            accelerator: Accelerator::L4,
            ..Defaults::default()
        };
        let spec = d.provision_spec("s1");
        assert_eq!(spec.max_attempts, 4);
        assert_eq!(spec.max_wait, d.max_wait);
        assert_eq!(spec.accelerator, Accelerator::L4);
        assert_eq!(spec.guard.max_runtime, d.max_runtime);
        assert_eq!(d.session_limit().max_concurrent, 2);
    }
}
