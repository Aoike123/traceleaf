use super::*;
use os_governance::LeaseHandle;

struct BatchAcquireGuard {
    leases: Arc<dyn LeaseManager>,
    acquired: Vec<(String, LeaseHandle)>,
}

impl BatchAcquireGuard {
    fn disarm(mut self) -> Vec<(String, LeaseHandle)> {
        std::mem::take(&mut self.acquired)
    }

    async fn rollback_async(mut self) {
        let keys = std::mem::take(&mut self.acquired);
        for (_, lease) in keys.into_iter().rev() {
            let _ = self.leases.release_handle(&lease).await;
        }
    }
}

impl Drop for BatchAcquireGuard {
    fn drop(&mut self) {
        let keys = std::mem::take(&mut self.acquired);
        if !keys.is_empty()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let leases = self.leases.clone();
            handle.spawn(async move {
                for (_, lease) in keys.into_iter().rev() {
                    let _ = leases.release_handle(&lease).await;
                }
            });
        }
    }
}

pub(crate) struct WriteLeases {
    leases: Arc<dyn LeaseManager>,
    holder: String,
    studio: String,
    held: BTreeMap<String, LeaseHandle>,
    heartbeats: Vec<tokio::task::JoinHandle<()>>,
    pub(crate) lost_lease: CancellationToken,
}
impl WriteLeases {
    pub(crate) fn new(leases: Arc<dyn LeaseManager>, ctx: &StudioSessionCtx) -> Self {
        Self {
            leases,
            holder: ctx.thread_id.clone(),
            studio: ctx.studio_id.clone(),
            held: BTreeMap::new(),
            heartbeats: vec![],
            lost_lease: CancellationToken::new(),
        }
    }
    pub(crate) async fn acquire(&mut self, keys: Vec<String>) -> Result<(), RuntimeError> {
        if self.lost_lease.is_cancelled() {
            return Err(RuntimeError::Conflict("studio lease expired".into()));
        }
        let keys: BTreeSet<_> = keys.into_iter().collect();
        if keys.is_empty() {
            return Err(RuntimeError::InvalidArgument(
                "write tool supplied no resource lease keys".into(),
            ));
        }

        let mut already_held = Vec::new();
        let mut to_acquire = Vec::new();
        for key in keys {
            if let Some(handle) = self.held.get(&key) {
                already_held.push(handle.clone());
            } else {
                to_acquire.push(key);
            }
        }

        for key in already_held {
            if let Err(err) = self.leases.renew(&key, 30_000).await {
                self.lost_lease.cancel();
                return Err(RuntimeError::from(err));
            }
        }

        let mut guard = BatchAcquireGuard {
            leases: self.leases.clone(),
            acquired: Vec::with_capacity(to_acquire.len()),
        };
        for key in to_acquire {
            match self
                .leases
                .acquire(&key, &self.holder, &self.studio, 30_000)
                .await
            {
                Ok(handle) => guard.acquired.push((key, handle)),
                Err(err) => {
                    guard.rollback_async().await;
                    return Err(RuntimeError::from(err));
                }
            }
        }

        let committed = guard.disarm();
        for (key, lease) in committed {
            self.held.insert(key, lease.clone());
            let leases = self.leases.clone();
            let lost = self.lost_lease.clone();
            self.heartbeats.push(tokio::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                    if leases.renew(&lease, 30_000).await.is_err() {
                        lost.cancel();
                        break;
                    }
                }
            }));
        }

        Ok(())
    }
    pub(crate) async fn release(&mut self) -> Result<(), RuntimeError> {
        for task in self.heartbeats.drain(..) {
            task.abort();
            let _ = task.await;
        }
        let mut failure = None;
        while let Some((key, lease)) = self.held.last_key_value() {
            let key = key.clone();
            let res = self.leases.release_handle(lease).await;
            // Pop only after awaiting release so mid-batch cancellation keeps remaining keys for `Drop`.
            self.held.remove(&key);
            if let Err(e) = res {
                failure = Some(RuntimeError::from(e));
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

#[derive(Clone)]
pub(crate) struct WriteLeaseRetainer {
    inner: Arc<tokio::sync::Mutex<WriteLeases>>,
    session_alive: Arc<AtomicBool>,
}

impl WriteLeaseRetainer {
    pub(crate) async fn acquire(&self, keys: Vec<String>) -> Result<(), RuntimeError> {
        self.inner.lock().await.acquire(keys).await
    }

    pub(crate) async fn release_if_orphaned(&self) {
        if !self.session_alive.load(Ordering::Acquire) {
            let _ = self.inner.lock().await.release().await;
        }
    }
}

pub(crate) struct WriteLeaseSession {
    inner: Arc<tokio::sync::Mutex<WriteLeases>>,
    session_alive: Arc<AtomicBool>,
    pub(crate) lost_lease: CancellationToken,
}

impl WriteLeaseSession {
    pub(crate) fn new(leases: Arc<dyn LeaseManager>, ctx: &StudioSessionCtx) -> Self {
        let wl = WriteLeases::new(leases, ctx);
        let lost_lease = wl.lost_lease.clone();
        Self {
            inner: Arc::new(tokio::sync::Mutex::new(wl)),
            session_alive: Arc::new(AtomicBool::new(true)),
            lost_lease,
        }
    }

    pub(crate) fn retainer(&self) -> WriteLeaseRetainer {
        WriteLeaseRetainer {
            inner: self.inner.clone(),
            session_alive: self.session_alive.clone(),
        }
    }

    pub(crate) async fn acquire(&self, keys: Vec<String>) -> Result<(), RuntimeError> {
        self.inner.lock().await.acquire(keys).await
    }

    pub(crate) async fn release(&self) -> Result<(), RuntimeError> {
        self.inner.lock().await.release().await
    }
}

impl Drop for WriteLeaseSession {
    fn drop(&mut self) {
        self.session_alive.store(false, Ordering::Release);
    }
}

impl Drop for WriteLeases {
    fn drop(&mut self) {
        for task in &self.heartbeats {
            task.abort();
        }
        let remaining = std::mem::take(&mut self.held);
        if !remaining.is_empty()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let leases = self.leases.clone();
            handle.spawn(async move {
                for lease in remaining.into_values() {
                    let _ = leases.release_handle(&lease).await;
                }
            });
        }
    }
}
