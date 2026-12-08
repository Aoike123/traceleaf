use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use os_studio_sdk::StudioError;

use crate::pty::PtyCancellation;

pub(super) type ShellCalls = Arc<ShellRegistry>;

#[derive(Default)]
pub(super) struct ShellRegistry {
    state: Mutex<RegistryState>,
    changed: Condvar,
}

#[derive(Default)]
struct RegistryState {
    calls: HashMap<(String, String), Arc<PtyCancellation>>,
    releasing: HashSet<String>,
}

pub(super) struct ReleaseGuard<'a> {
    registry: &'a ShellRegistry,
    thread: &'a str,
}

impl Drop for ReleaseGuard<'_> {
    fn drop(&mut self) {
        self.registry
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .releasing
            .remove(self.thread);
    }
}

impl ShellRegistry {
    pub(super) fn begin_release<'a>(
        &'a self,
        thread: &'a str,
        deadline: Instant,
    ) -> crate::error::CodeResult<ReleaseGuard<'a>> {
        use crate::error::CodeError;
        let mut state = self
            .state
            .lock()
            .map_err(|_| CodeError::Process("shell call registry poisoned".into()))?;
        if !state.releasing.insert(thread.to_string()) {
            return Err(CodeError::Conflict(
                "workspace release already in progress".into(),
            ));
        }
        let guard = ReleaseGuard {
            registry: self,
            thread,
        };
        for ((owner, _), token) in &state.calls {
            if owner == thread {
                token.cancel();
            }
        }
        while state.calls.keys().any(|(owner, _)| owner == thread) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                drop(state);
                return Err(CodeError::Conflict(
                    "timed out draining workspace shell calls".into(),
                ));
            }
            state = self
                .changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        Ok(guard)
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.state.lock().unwrap().calls.is_empty()
    }
    #[cfg(test)]
    pub(super) fn poison(&self) {
        let _guard = self.state.lock().unwrap();
        panic!("intentional registry poison");
    }
}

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
            .state
            .lock()
            .map_err(|_| StudioError::Message("shell call registry poisoned".into()))?;
        if live.releasing.contains(&key.0) {
            return Err(StudioError::LeaseConflict(
                "workspace release in progress".into(),
            ));
        }
        let Entry::Vacant(entry) = live.calls.entry(key.clone()) else {
            return Err(StudioError::Validation(
                "shell call ID is already running".into(),
            ));
        };
        let cancel = Arc::new(PtyCancellation::for_workspace(format!("code:{}", key.0)));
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
        let mut live = self
            .calls
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        live.calls.remove(&self.key);
        self.calls.changed.notify_all();
    }
}

pub(super) fn cancel_registered(
    calls: &ShellCalls,
    key: &(String, String),
) -> Result<(), StudioError> {
    let call = calls
        .state
        .lock()
        .map_err(|_| StudioError::Message("shell call registry poisoned".into()))?
        .calls
        .get(key)
        .cloned();
    if let Some(call) = call {
        call.cancel();
    }
    Ok(())
}

pub(super) fn cancel_all_registered(calls: &ShellCalls) -> Result<(), StudioError> {
    let active: Vec<Arc<PtyCancellation>> = calls
        .state
        .lock()
        .map_err(|_| StudioError::Message("shell call registry poisoned".into()))?
        .calls
        .values()
        .cloned()
        .collect();
    for call in active {
        call.cancel();
    }
    Ok(())
}

pub(super) fn active_shell_summary(calls: &ShellCalls) -> Vec<String> {
    let Ok(live) = calls.state.lock() else {
        return vec!["<shell registry poisoned>".to_string()];
    };
    live.calls
        .iter()
        .map(|((thread_id, call_id), cancel)| match cancel.active_pid() {
            Some(pid) => format!("{thread_id}:{call_id}(pid={pid})"),
            None => format!("{thread_id}:{call_id}"),
        })
        .collect()
}
