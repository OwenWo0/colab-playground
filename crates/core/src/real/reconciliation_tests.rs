use super::*;
use crate::guard::{GuardPolicy, SpendMeter};
use crate::sessions::Accelerator;

fn test_backend() -> (tempfile::TempDir, RealBackend, AccountId) {
    let dir = tempfile::tempdir().unwrap();
    let mut config = RealConfig::for_app(Defaults::default()).unwrap();
    config.local_dir = dir.path().to_owned();
    let backend = RealBackend::new(config).unwrap();
    (dir, backend, AccountId::new("alice").unwrap())
}

fn entry(account: &AccountId, name: &str, endpoint: Option<&str>) -> TrackedSession {
    TrackedSession {
        name: name.into(),
        account: account.clone(),
        endpoint: endpoint.map(Into::into),
        accelerator: Accelerator::T4,
        high_mem: false,
        gpu: None,
        vram_mib: None,
        policy: GuardPolicy::default(),
        spend: SpendMeter::new(SystemTime::UNIX_EPOCH),
        watchdog: None,
        stopped: None,
        measured_rate: None,
        drive_connected_at: None,
        run: None,
    }
}

fn listing(endpoints: &[&str]) -> Vec<RemoteAssignment> {
    endpoints
        .iter()
        .map(|ep| RemoteAssignment {
            endpoint: (*ep).into(),
            accelerator: Some(Accelerator::T4),
            accelerator_label: "T4".into(),
            variant: "GPU".into(),
            high_mem: false,
            region: None,
            metrics: None,
        })
        .collect()
}

#[test]
fn entries_started_after_the_listing_sample_are_not_marked_vanished() {
    let (_dir, backend, account) = test_backend();
    backend
        .inner
        .st()
        .ledger
        .upsert(entry(&account, "old", Some("endpoint-old")))
        .unwrap();
    let sample = backend.inner.reconciliation_sample();
    backend
        .inner
        .st()
        .ledger
        .upsert(entry(&account, "new", Some("endpoint-new")))
        .unwrap();
    let vanished = backend.inner.reconcile(&account, &[], None, &sample);
    assert_eq!(vanished.len(), 1);
    assert_eq!(vanished[0].name.as_deref(), Some("old"));
    assert!(backend.inner.st().ledger.live(&account, "new").is_some());
}

#[test]
fn a_session_that_ended_is_reported_even_when_the_ledger_cannot_be_saved() {
    let (dir, backend, account) = test_backend();
    for name in ["first", "second"] {
        let ep = format!("endpoint-{name}");
        backend
            .inner
            .st()
            .ledger
            .upsert(entry(&account, name, Some(&ep)))
            .unwrap();
    }
    let sample = backend.inner.reconciliation_sample();
    // A directory where the file was makes every save fail.
    let ledger = dir.path().join("ledger.json");
    std::fs::remove_file(&ledger).unwrap();
    std::fs::create_dir(&ledger).unwrap();
    assert!(backend.inner.st().ledger.save().is_err());

    let vanished = backend.inner.reconcile(&account, &[], None, &sample);
    let names: Vec<_> = vanished.iter().filter_map(|r| r.name.as_deref()).collect();
    assert_eq!(names, ["first", "second"]);
    assert!(backend.inner.st().ledger.live(&account, "first").is_none());
    assert!(backend.inner.st().ledger.live(&account, "second").is_none());
}

#[test]
fn a_session_without_an_endpoint_takes_only_a_listed_one_and_outlasts_a_stale_record() {
    let (_dir, backend, account) = test_backend();
    backend
        .inner
        .st()
        .ledger
        .upsert(entry(&account, "reused", None))
        .unwrap();
    let endpoint = || {
        backend
            .inner
            .st()
            .ledger
            .live(&account, "reused")
            .unwrap()
            .endpoint
            .clone()
    };

    // Only the record of an earlier session with this name: nothing to go by.
    let stale = BTreeMap::from([("a-earlier".into(), "reused".into())]);
    let sample = backend.inner.reconciliation_sample();
    let vanished =
        backend
            .inner
            .reconcile(&account, &listing(&["b-current"]), Some(&stale), &sample);
    assert!(vanished.is_empty());
    assert_eq!(endpoint(), None);

    // Both records: the listed one is the session's.
    let both = BTreeMap::from([
        ("a-earlier".into(), "reused".into()),
        ("b-current".into(), "reused".into()),
    ]);
    let vanished =
        backend
            .inner
            .reconcile(&account, &listing(&["b-current"]), Some(&both), &sample);
    assert!(vanished.is_empty());
    assert_eq!(endpoint().as_deref(), Some("b-current"));
}

#[test]
fn a_session_without_an_endpoint_ends_when_no_listed_runtime_could_be_it() {
    let sampled = |names: &[&str]| {
        let (dir, backend, account) = test_backend();
        for &n in names {
            backend
                .inner
                .st()
                .ledger
                .upsert(entry(&account, n, None))
                .unwrap();
        }
        let sample = backend.inner.reconciliation_sample();
        (dir, backend, account, sample)
    };
    let live = |backend: &RealBackend, account: &AccountId, name: &str| {
        backend.inner.st().ledger.live(account, name).is_some()
    };

    let (_dir, backend, account, sample) = sampled(&["lost"]);
    // Started after the sample, it still accounts for its runtime.
    backend
        .inner
        .st()
        .ledger
        .upsert(entry(&account, "known", Some("a-known")))
        .unwrap();
    let vanished = backend
        .inner
        .reconcile(&account, &listing(&["a-known"]), None, &sample);
    assert_eq!(
        vanished,
        [RuntimeRef {
            account: account.clone(),
            endpoint: String::new(),
            name: Some("lost".into()),
        }]
    );
    assert!(!live(&backend, &account, "lost"));
    assert!(live(&backend, &account, "known"));

    let (_dir, backend, account, sample) = sampled(&["first", "second"]);
    let vanished = backend
        .inner
        .reconcile(&account, &listing(&["b-unclaimed"]), None, &sample);
    assert!(vanished.is_empty());
    assert!(live(&backend, &account, "first") && live(&backend, &account, "second"));

    backend
        .inner
        .st()
        .ledger
        .upsert(entry(&account, "late", None))
        .unwrap();
    let vanished = backend.inner.reconcile(&account, &[], None, &sample);
    let names: Vec<_> = vanished.iter().filter_map(|r| r.name.as_deref()).collect();
    assert_eq!(names, ["first", "second"]);
    assert!(live(&backend, &account, "late"));
}

#[test]
fn reused_session_names_do_not_reconcile_the_replacement() {
    let (_dir, backend, account) = test_backend();
    let original = entry(&account, "reused", Some("old-endpoint"));
    for endpoint in [
        None,
        Some("old-endpoint".into()),
        Some("new-endpoint".into()),
    ] {
        backend.inner.st().ledger.upsert(original.clone()).unwrap();
        let sample = backend.inner.reconciliation_sample();
        let mut replacement = original.clone();
        replacement.endpoint = endpoint;
        replacement.spend = SpendMeter::new(SystemTime::UNIX_EPOCH + Duration::from_secs(1));
        backend
            .inner
            .st()
            .ledger
            .upsert(replacement.clone())
            .unwrap();
        let names = BTreeMap::from([("listed-endpoint".into(), "reused".into())]);
        assert!(
            backend
                .inner
                .reconcile(&account, &[], Some(&names), &sample)
                .is_empty()
        );
        assert_eq!(
            backend.inner.st().ledger.live(&account, "reused"),
            Some(&replacement)
        );
    }
}
