// `colab new` runtimes appear unnamed (`[?]`) until the command returns. Cleanup after a failed
// start reaps newly-appeared `[?]` runtimes, so it must wait for open requests while requests
// themselves run side by side.
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

use crate::clock::CancelToken;
use crate::error::{Error, Result};
use crate::provision::SessionLimit;

const CANCEL_POLL: Duration = Duration::from_millis(100);

pub fn starting_limit(
    starting: &[String],
    limit: SessionLimit,
    name: &str,
) -> Result<SessionLimit> {
    if starting.iter().any(|other| other == name) {
        return Err(being_started(name));
    }
    Ok(SessionLimit {
        starting: starting.to_vec(),
        ..limit
    })
}

pub fn being_started(name: &str) -> Error {
    Error::invalid("name", "a session with this name is being started already").with("value", name)
}

#[derive(Default)]
pub struct AllocationGate {
    state: Mutex<GateState>,
    changed: Condvar,
}

#[derive(Default)]
struct GateState {
    open: u32,
    cleaning: bool,
    waiting: u32,
}

pub struct OpenRequest<'a>(&'a AllocationGate);

pub struct Cleanup<'a>(&'a AllocationGate);

impl AllocationGate {
    pub fn open(&self, cancel: &CancelToken) -> Result<OpenRequest<'_>> {
        let mut state = self.lock();
        while state.cleaning || state.waiting > 0 {
            cancel.check()?;
            state = self
                .changed
                .wait_timeout(state, CANCEL_POLL)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        state.open += 1;
        Ok(OpenRequest(self))
    }

    pub fn try_clean_up(&self) -> Option<Cleanup<'_>> {
        let mut state = self.lock();
        if state.cleaning || state.open > 0 {
            return None;
        }
        state.cleaning = true;
        Some(Cleanup(self))
    }

    pub fn clean_up(&self) -> Cleanup<'_> {
        let mut state = self.lock();
        state.waiting += 1;
        while state.cleaning || state.open > 0 {
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.waiting -= 1;
        state.cleaning = true;
        Cleanup(self)
    }

    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for OpenRequest<'_> {
    fn drop(&mut self) {
        self.0.lock().open -= 1;
        self.0.changed.notify_all();
    }
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        self.0.lock().cleaning = false;
        self.0.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::AllocationGate;
    use crate::clock::CancelToken;
    use crate::error::ErrorKind;

    const BLOCKED_FOR: Duration = Duration::from_millis(300);
    const TOLD_WITHIN: Duration = Duration::from_secs(10);

    #[test]
    fn requests_run_side_by_side() {
        let gate = AllocationGate::default();
        let first = gate.open(&CancelToken::new()).expect("open");
        let second = gate
            .open(&CancelToken::new())
            .expect("a second one opens beside it");
        drop((first, second));
    }

    fn until(gate: &AllocationGate, ready: impl Fn(&super::GateState) -> bool) {
        let deadline = std::time::Instant::now() + TOLD_WITHIN;
        while !ready(&gate.lock()) {
            assert!(
                std::time::Instant::now() < deadline,
                "the gate never got there"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn a_cleanup_waits_for_the_open_requests_and_holds_new_ones_back() {
        let gate = AllocationGate::default();
        let open = gate.open(&CancelToken::new()).expect("open");
        let (cleaning, cleaned) = mpsc::channel();
        let (done, finish) = mpsc::channel::<()>();
        let (asked, answered) = mpsc::channel();
        std::thread::scope(|scope| {
            let gate = &gate;
            scope.spawn(move || {
                let cleanup = gate.clean_up();
                cleaning.send(()).unwrap();
                finish.recv().unwrap();
                drop(cleanup);
            });
            until(gate, |state| state.waiting == 1);
            scope.spawn(move || {
                let request = gate
                    .open(&CancelToken::new())
                    .expect("open after the cleanup");
                asked.send(()).unwrap();
                drop(request);
            });
            assert!(
                cleaned.recv_timeout(BLOCKED_FOR).is_err(),
                "no cleanup while a request is open"
            );
            assert!(
                answered.recv_timeout(BLOCKED_FOR).is_err(),
                "a waiting cleanup holds new requests back"
            );
            drop(open);
            cleaned.recv_timeout(TOLD_WITHIN).expect("the cleanup runs");
            assert!(
                answered.recv_timeout(BLOCKED_FOR).is_err(),
                "no request opens while it runs"
            );
            done.send(()).unwrap();
            answered
                .recv_timeout(TOLD_WITHIN)
                .expect("the request opens once the cleanup is done");
        });
    }

    #[test]
    fn a_request_waiting_for_a_cleanup_can_be_cancelled() {
        let gate = AllocationGate::default();
        let cleanup = gate.clean_up();
        let cancel = CancelToken::new();
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| gate.open(&cancel).map(drop));
            std::thread::sleep(BLOCKED_FOR);
            cancel.cancel();
            let result = waiting.join().expect("the thread ends");
            assert!(result.is_err_and(|e| e.kind == ErrorKind::Cancelled));
        });
        drop(cleanup);
        assert!(
            gate.open(&CancelToken::new()).is_ok(),
            "nothing is left held"
        );
    }
}
