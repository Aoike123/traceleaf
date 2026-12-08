//! Bounded async shutdown timeout helpers without runtime coupling.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll, Waker};
#[cfg(test)]
use std::time::Duration;
use std::time::Instant;

struct TimeoutState {
    done: bool,
    fired: bool,
    waker: Option<Waker>,
}

struct TimeoutGuard(Arc<(Mutex<TimeoutState>, Condvar)>);

impl Drop for TimeoutGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.0;
        if let Ok(mut state) = lock.lock() {
            state.done = true;
            cvar.notify_one();
        }
    }
}

/// Awaits `fut` up to `deadline`, checking deadline expiration before polling `fut`.
///
/// Returns `Err(())` without polling `fut` once `deadline` has elapsed.
pub(crate) async fn run_until_deadline<F, T>(deadline: Instant, fut: F) -> Result<T, ()>
where
    F: Future<Output = T>,
{
    let shared = Arc::new((
        Mutex::new(TimeoutState {
            done: false,
            fired: false,
            waker: None,
        }),
        Condvar::new(),
    ));
    let _guard = TimeoutGuard(Arc::clone(&shared));
    let mut pinned = std::pin::pin!(fut);
    let mut spawned = false;

    std::future::poll_fn(|cx| {
        // Check deadline/timeout state BEFORE polling the inner future so an already-expired
        // or zero budget never enters a potentially slow or blocking plugin poll().
        if Instant::now() >= deadline {
            return Poll::Ready(Err(()));
        }
        {
            let (lock, _) = &*shared;
            let state = lock.lock().expect("shutdown timeout mutex poisoned");
            if state.fired {
                return Poll::Ready(Err(()));
            }
        }

        if let Poll::Ready(val) = pinned.as_mut().poll(cx) {
            return Poll::Ready(Ok(val));
        }

        if Instant::now() >= deadline {
            return Poll::Ready(Err(()));
        }
        let (lock, _) = &*shared;
        let mut state = lock.lock().expect("shutdown timeout mutex poisoned");
        if state.fired {
            return Poll::Ready(Err(()));
        }
        state.waker = Some(cx.waker().clone());
        if !spawned {
            spawned = true;
            let thread_shared = Arc::clone(&shared);
            drop(state);
            if std::thread::Builder::new()
                .name("studio-shutdown-timeout".into())
                .spawn(move || {
                    let (lock, cvar) = &*thread_shared;
                    let mut state = lock.lock().expect("shutdown timeout mutex poisoned");
                    while !state.done {
                        let now = Instant::now();
                        if now >= deadline {
                            state.fired = true;
                            if let Some(waker) = state.waker.take() {
                                drop(state);
                                waker.wake();
                            }
                            return;
                        }
                        let (guard, _) = cvar
                            .wait_timeout(state, deadline.saturating_duration_since(now))
                            .expect("shutdown timeout mutex poisoned");
                        state = guard;
                    }
                })
                .is_err()
            {
                return Poll::Ready(Err(()));
            }
        }
        Poll::Pending
    })
    .await
}

#[cfg(test)]
pub(crate) async fn run_with_timeout<F, T>(duration: Duration, fut: F) -> Result<T, ()>
where
    F: Future<Output = T>,
{
    if duration.is_zero() {
        return Err(());
    }
    let deadline = Instant::now()
        .checked_add(duration)
        .unwrap_or_else(Instant::now);
    run_until_deadline(deadline, fut).await
}

pub(crate) type NamedFuture<'a, T> = (String, Pin<Box<dyn Future<Output = T> + Send + 'a>>);

/// Polls all tagged futures concurrently until all finish or `deadline` elapses.
///
/// Completed entries return `(id, Some(output))`; any entry still pending when `deadline`
/// expires returns `(id, None)` and its future is dropped immediately.
pub(crate) async fn join_all_until_deadline<'a, T>(
    deadline: Instant,
    tasks: Vec<NamedFuture<'a, T>>,
) -> Vec<(String, Option<T>)> {
    if tasks.is_empty() {
        return Vec::new();
    }
    let mut pending: Vec<Option<NamedFuture<'a, T>>> = tasks.into_iter().map(Some).collect();
    let mut results: Vec<(String, Option<T>)> = Vec::with_capacity(pending.len());

    let drive = std::future::poll_fn(|cx: &mut Context<'_>| {
        if Instant::now() >= deadline {
            return Poll::Ready(());
        }
        let mut remaining = 0usize;
        for slot in &mut pending {
            let Some((id, fut)) = slot.as_mut() else {
                continue;
            };
            match fut.as_mut().poll(cx) {
                Poll::Ready(out) => {
                    let id = std::mem::take(id);
                    *slot = None;
                    results.push((id, Some(out)));
                }
                Poll::Pending => remaining += 1,
            }
        }
        if remaining == 0 {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    });

    let _ = run_until_deadline(deadline, drive).await;
    for slot in &mut pending {
        if let Some((id, fut)) = slot.take() {
            drop(fut);
            results.push((id, None));
        }
    }
    results
}
