use std::collections::{HashMap, hash_map::Entry};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use os_studio_sdk::StudioError;

use crate::pty::PtyCancellation;

pub(super) type ShellCalls = Arc<Mutex<HashMap<(String, String), Arc<PtyCancellation>>>>;

#[derive(Default)]
struct GateState {
    shutting_down: bool,
    in_flight: usize,
}

#[derive(Default)]
pub(super) struct ShutdownGate {
    state: Mutex<GateState>,
    drained: Condvar,
}

pub(super) struct AdmissionGuard {
    gate: Arc<ShutdownGate>,
}

impl Drop for AdmissionGuard {
    fn drop(&mut self) {
        let mut state = self
            .gate
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.in_flight = state.in_flight.saturating_sub(1);
        if state.in_flight == 0 {
            self.gate.drained.notify_all();
        }
    }
}

impl ShutdownGate {
    pub(super) fn try_enter(self: &Arc<Self>) -> Result<AdmissionGuard, StudioError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| StudioError::Message("shutdown gate poisoned".into()))?;
        if state.shutting_down {
            return Err(StudioError::Message(
                "code studio is shutting down; new calls are rejected".into(),
            ));
        }
        state.in_flight += 1;
        Ok(AdmissionGuard {
            gate: Arc::clone(self),
        })
    }

    pub(super) fn begin_shutdown(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.shutting_down = true;
    }

    pub(super) fn is_shutting_down(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shutting_down
    }

    pub(super) fn wait_all_drained_timeout(&self, timeout: Duration) -> Result<(), usize> {
        let deadline = Instant::now() + timeout;
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        while state.in_flight > 0 {
            let now = Instant::now();
            if now >= deadline {
                return Err(state.in_flight);
            }
            let (next_state, wait_res) = self
                .drained
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(PoisonError::into_inner);
            state = next_state;
            if wait_res.timed_out() && state.in_flight > 0 {
                return Err(state.in_flight);
            }
        }
        Ok(())
    }
}

pub(super) struct ShellCall {
    calls: ShellCalls,
    key: (String, String),
    cancel: Arc<PtyCancellation>,
}

impl ShellCall {
    pub(super) fn register(calls: &ShellCalls, key: (String, String)) -> Result<Self, StudioError> {
        let mut live = calls
            .lock()
            .map_err(|_| StudioError::Message("shell call registry poisoned".into()))?;
        let Entry::Vacant(entry) = live.entry(key.clone()) else {
            return Err(StudioError::Validation(
                "shell call ID is already running".into(),
            ));
        };
        let cancel = Arc::new(PtyCancellation::default());
        entry.insert(cancel.clone());
        Ok(Self {
            calls: calls.clone(),
            key,
            cancel,
        })
    }

    pub(super) fn token(&self) -> &PtyCancellation {
        &self.cancel
    }
}

impl Drop for ShellCall {
    fn drop(&mut self) {
        let mut live = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
        live.remove(&self.key);
    }
}

pub(super) fn cancel_registered(
    calls: &ShellCalls,
    key: &(String, String),
) -> Result<(), StudioError> {
    let call = calls
        .lock()
        .map_err(|_| StudioError::Message("shell call registry poisoned".into()))?
        .get(key)
        .cloned();
    if let Some(call) = call {
        call.cancel();
    }
    Ok(())
}

pub(super) fn cancel_all_registered(calls: &ShellCalls) -> Result<(), StudioError> {
    let active: Vec<Arc<PtyCancellation>> = calls
        .lock()
        .map_err(|_| StudioError::Message("shell call registry poisoned".into()))?
        .values()
        .cloned()
        .collect();
    for call in active {
        call.cancel();
    }
    Ok(())
}

pub(super) fn active_shell_summary(calls: &ShellCalls) -> Vec<String> {
    let Ok(live) = calls.lock() else {
        return vec!["<shell registry poisoned>".to_string()];
    };
    live.iter()
        .map(|((thread_id, call_id), cancel)| match cancel.active_pid() {
            Some(pid) => format!("{thread_id}:{call_id}(pid={pid})"),
            None => format!("{thread_id}:{call_id}"),
        })
        .collect()
}
