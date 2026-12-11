use drift_core::{CancellationToken, Error, Result};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;

pub(crate) struct ConnectionLimit {
    state: Mutex<State>,
    changed: Notify,
}

struct State {
    limit: usize,
    active: usize,
}

impl ConnectionLimit {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            state: Mutex::new(State { limit, active: 0 }),
            changed: Notify::new(),
        }
    }

    pub(crate) fn set(&self, limit: usize) {
        self.state.lock().unwrap().limit = limit;
        self.changed.notify_waiters();
    }

    pub(crate) async fn acquire(self: &Arc<Self>, stop: &CancellationToken) -> Result<Permit> {
        loop {
            let changed = self.changed.notified();
            {
                let mut state = self.state.lock().unwrap();
                if stop.is_cancelled() {
                    return Err(Error::Paused);
                }
                if state.active < state.limit {
                    state.active += 1;
                    return Ok(Permit(self.clone()));
                }
            }
            tokio::select! {
                biased;
                _ = stop.cancelled() => return Err(Error::Paused),
                _ = changed => (),
            }
        }
    }
}

pub(crate) struct Permit(Arc<ConnectionLimit>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().active -= 1;
        self.0.changed.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn updates_limits_with_outstanding_permits() {
        let limit = Arc::new(ConnectionLimit::new(2));
        let stop = CancellationToken::new();
        let first = limit.acquire(&stop).await.unwrap();
        let second = limit.acquire(&stop).await.unwrap();
        let wait = Duration::from_millis(15);

        limit.set(1);
        assert!(
            tokio::time::timeout(wait, limit.acquire(&stop))
                .await
                .is_err()
        );
        drop(second);
        assert!(
            tokio::time::timeout(wait, limit.acquire(&stop))
                .await
                .is_err()
        );

        limit.set(2);
        let new = tokio::time::timeout(wait, limit.acquire(&stop))
            .await
            .unwrap()
            .unwrap();
        stop.cancel();
        assert!(matches!(limit.acquire(&stop).await, Err(Error::Paused)));

        drop((first, new));
        assert!(limit.acquire(&CancellationToken::new()).await.is_ok());
    }
}
