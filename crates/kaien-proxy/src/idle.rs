//! One gate per explicitly opted-in hostname. Docker work runs on the
//! controller runtime, never on a Pingora I/O worker.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock, Semaphore};

pub struct Gate {
    state: Arc<RwLock<Phase>>,
    limit: Semaphore,
    wake: mpsc::Sender<Transition>,
    last: std::sync::Mutex<Instant>,
}
enum Phase {
    Ready,
    Sleeping,
    Failed(Instant),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleObservation {
    Ready,
    Sleeping,
    Transitioning,
    Failed,
}
pub struct Active {
    gate: Arc<Gate>,
    _guard: OwnedRwLockReadGuard<Phase>,
}
impl Drop for Active {
    fn drop(&mut self) {
        *self.gate.last.lock().unwrap() = Instant::now();
    }
}
pub struct Transition(OwnedRwLockWriteGuard<Phase>);
impl Transition {
    pub fn asleep(&mut self) {
        *self.0 = Phase::Sleeping;
    }
    pub fn complete(mut self, ready: bool) {
        *self.0 = if ready {
            Phase::Ready
        } else {
            Phase::Failed(Instant::now())
        };
    }
}
impl Gate {
    pub fn new(sleeping: bool) -> (Arc<Self>, mpsc::Receiver<Transition>) {
        let (wake, rx) = mpsc::channel(1);
        (
            Arc::new(Self {
                state: Arc::new(RwLock::new(if sleeping {
                    Phase::Sleeping
                } else {
                    Phase::Ready
                })),
                wake,
                limit: Semaphore::new(256),
                last: std::sync::Mutex::new(Instant::now()),
            }),
            rx,
        )
    }
    /// Observation only: reading a gate never wakes or suspends an app.
    pub fn observation(&self) -> IdleObservation {
        match self.state.try_read() {
            Ok(phase) => match &*phase {
                Phase::Ready => IdleObservation::Ready,
                Phase::Sleeping => IdleObservation::Sleeping,
                Phase::Failed(_) => IdleObservation::Failed,
            },
            Err(_) => IdleObservation::Transitioning,
        }
    }

    // Route repair may resolve an awake app after a transient Docker
    // outage. A sleeping, waking or failed gate owns its own recovery.
    pub fn is_ready(&self) -> bool {
        self.state
            .try_read()
            .is_ok_and(|phase| matches!(*phase, Phase::Ready))
    }
    pub fn idle(&self, after: Duration) -> Option<Transition> {
        let guard = self.state.clone().try_write_owned().ok()?;
        (matches!(*guard, Phase::Ready) && self.last.lock().unwrap().elapsed() >= after)
            .then_some(Transition(guard))
    }
    pub async fn enter(self: &Arc<Self>) -> Option<Active> {
        let _slot = self.limit.try_acquire().ok()?;
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let read = self.state.clone().read_owned().await;
                match *read {
                    Phase::Ready => {
                        return Some(Active {
                            gate: self.clone(),
                            _guard: read,
                        })
                    }
                    Phase::Failed(t) if t.elapsed() < Duration::from_secs(3) => return None,
                    _ => (),
                }
                drop(read);
                // A competing wake may already have resumed the app. Do not
                // queue an exclusive writer behind a long-running active
                // request (or deployment) and block subsequent readers.
                let Ok(mut write) = self.state.clone().try_write_owned() else {
                    tokio::task::yield_now().await;
                    continue;
                };
                if matches!(*write, Phase::Ready) {
                    continue;
                }
                if matches!(*write,Phase::Failed(t) if t.elapsed()<Duration::from_secs(3)) {
                    return None;
                }
                // Transfer exclusive ownership. A client disconnect cannot
                // cancel the start or allow a second simultaneous wake.
                *write = Phase::Failed(Instant::now());
                self.wake.try_send(Transition(write)).ok()?;
            }
        })
        .await
        .ok()
        .flatten()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn observing_sleeping_or_transitioning_apps_does_not_wake_them() {
        let (gate, mut wake) = Gate::new(false);
        assert_eq!(gate.observation(), IdleObservation::Ready);
        let mut transition = gate.idle(Duration::ZERO).unwrap();
        assert_eq!(gate.observation(), IdleObservation::Transitioning);
        transition.asleep();
        drop(transition);
        assert_eq!(gate.observation(), IdleObservation::Sleeping);
        assert!(wake.try_recv().is_err());
    }

    #[tokio::test]
    async fn concurrent_wake_drains_and_retries() {
        let (gate, mut rx) = Gate::new(true);
        let mut jobs = vec![];
        for _ in 0..100 {
            let g = gate.clone();
            jobs.push(tokio::spawn(async move { g.enter().await }));
        }
        let wake = rx.recv().await.unwrap();
        jobs.pop().unwrap().abort();
        wake.complete(true);
        for j in jobs {
            assert!(j.await.unwrap().is_some());
        }
        assert!(rx.try_recv().is_err());
        let active = gate.enter().await.unwrap();
        assert!(gate.idle(Duration::ZERO).is_none());
        drop(active);
        assert!(gate.idle(Duration::from_secs(1)).is_none());
        gate.idle(Duration::ZERO).unwrap().asleep();
        let g = gate.clone();
        let j = tokio::spawn(async move { g.enter().await });
        rx.recv().await.unwrap().complete(false);
        assert!(j.await.unwrap().is_none());
        assert!(gate.enter().await.is_none());
        assert!(rx.try_recv().is_err());
    }
}
