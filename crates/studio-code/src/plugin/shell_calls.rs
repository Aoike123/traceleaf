use std::collections::{HashMap, hash_map::Entry};
use std::sync::{Arc, Mutex, PoisonError};

use os_studio_sdk::StudioError;

use crate::pty::PtyCancellation;

pub(super) type ShellCalls = Arc<Mutex<HashMap<(String, String), Arc<PtyCancellation>>>>;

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
