use super::*;
use crate::clients::router::client::ClientTunnelClaimError;
use tokio::sync::{watch, Semaphore};
use tokio::time::Instant;

#[cfg(test)]
mod tests;

pub(super) const fn share_slots() -> Semaphore {
    Semaphore::const_new(2)
}

type Ready = Pin<Box<dyn Future<Output = bool> + Send>>;
#[derive(thiserror::Error)]
#[error("waiting for the Client control tunnel before restoring Shares")]
pub struct LeaseIssueDeferred(pub Box<dyn Fn() -> Ready + Send + Sync>);

impl std::fmt::Debug for LeaseIssueDeferred {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Retry {
    fast: bool,
    after: Option<Duration>,
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
struct Failure {
    message: String,
    retry: Retry,
}

impl Retry {
    pub(crate) fn http(status: u16, after: Option<u64>) -> Self {
        Self {
            fast: matches!(status, 502..=504),
            after: after.map(Duration::from_secs),
        }
    }

    pub(crate) fn network() -> Self {
        Self {
            fast: true,
            after: None,
        }
    }

    pub(crate) fn error(self, message: String) -> anyhow::Error {
        Failure {
            message,
            retry: self,
        }
        .into()
    }

    pub(crate) fn classify(error: &anyhow::Error) -> Self {
        if let Some(failure) = error.downcast_ref::<Failure>() {
            return failure.retry;
        }
        if let Some(claim) = error.downcast_ref::<ClientTunnelClaimError>() {
            return match claim {
                ClientTunnelClaimError::Rejected {
                    status,
                    retry_after,
                    ..
                } => Self::http(status.as_u16(), *retry_after),
                ClientTunnelClaimError::Request(_) | ClientTunnelClaimError::Timeout { .. } => {
                    Self::network()
                }
            };
        }
        if error.chain().any(|e| {
            e.is::<io::Error>()
                || e.downcast_ref::<reqwest::Error>()
                    .is_some_and(|e| e.is_connect() || e.is_timeout() || e.is_request())
        }) || error.to_string().contains("timed out after")
        {
            return Self::network();
        }
        Self::default()
    }
}

// An activation can succeed despite a lost response. Otherwise, a
// transient transport error must never hide an explicit refusal.
pub(super) fn activation_result(
    activation: anyhow::Error,
    state: anyhow::Result<bool>,
) -> anyhow::Result<bool> {
    match state {
        Ok(true) => Ok(true),
        Err(error)
            if {
                let first = Retry::classify(&activation);
                let second = Retry::classify(&error);
                first.after.is_none() && (second.after.is_some() || (first.fast && !second.fast))
            } =>
        {
            Err(error)
        }
        _ => Err(activation),
    }
}

pub(super) struct Reconnect {
    web: bool,
    activated: watch::Sender<()>,
    changes: watch::Receiver<()>,
    active: Option<Instant>,
    stable: bool,
    // A connection that dropped at once does not restart the fast window.
    offline_since: Instant,
    cap: Duration,
}

impl Reconnect {
    pub(super) fn new(kind: &str, activated: watch::Sender<()>) -> Self {
        Self {
            web: kind == "client-web",
            changes: activated.subscribe(),
            activated,
            active: None,
            stable: false,
            offline_since: Instant::now(),
            cap: INITIAL_RECONNECT_BACKOFF,
        }
    }

    pub(super) fn connected(&mut self) {
        self.active = Some(Instant::now());
        if self.web {
            self.activated.send_replace(());
        }
    }

    // Consume activations before an attempt. A rejection of that attempt
    // cannot be retried by the same activation, even after a long slot wait.
    pub(super) fn before_attempt(&mut self) {
        if !self.web && self.changes.has_changed().unwrap_or(false) {
            self.changes.borrow_and_update();
            self.cap = INITIAL_RECONNECT_BACKOFF;
        }
    }

    pub(super) async fn wait_for_web<F: Future<Output = bool>>(
        &mut self,
        mut ready: impl FnMut() -> F,
    ) {
        while !ready().await {
            let _ = tokio::time::timeout(Duration::from_secs(5), self.changes.changed()).await;
        }
        self.cap = INITIAL_RECONNECT_BACKOFF;
    }

    fn limit(&self, retry: Retry) -> Duration {
        if self.web && retry.fast && self.offline_since.elapsed() < Duration::from_secs(300) {
            self.cap.min(Duration::from_secs(5))
        } else {
            self.cap
        }
    }

    pub(super) async fn wait(&mut self, delay: Duration) {
        tokio::select! {
            _ = self.changes.changed(), if !self.web => self.cap = INITIAL_RECONNECT_BACKOFF,
            _ = tokio::time::sleep(delay) => {}
        }
    }

    pub(super) async fn lease_failed(&mut self, retry: Retry, jitter: fn(Duration) -> Duration) {
        let delay = retry.after.unwrap_or_else(|| jitter(self.limit(retry)));
        self.cap = next_backoff(self.cap);
        self.wait(delay).await;
    }

    pub(super) fn forward_ended(&mut self) {
        let window = if self.web {
            Duration::from_secs(10)
        } else {
            STABLE_CONNECTION_WINDOW
        };
        self.stable = self.active.take().is_some_and(|at| at.elapsed() >= window);
        if self.stable {
            self.offline_since = Instant::now();
        }
    }

    pub(super) fn connection_delay(
        &mut self,
        outcome: &anyhow::Result<TunnelConnectionEnd>,
    ) -> Duration {
        self.cap = if std::mem::take(&mut self.stable) {
            INITIAL_RECONNECT_BACKOFF
        } else {
            next_backoff(self.cap)
        };
        let retry = match outcome {
            Ok(TunnelConnectionEnd::Ended) => Retry::network(),
            Ok(_) => Retry::default(),
            Err(error) => Retry::classify(error),
        };
        retry
            .after
            .unwrap_or_else(|| full_jitter_delay(self.limit(retry)))
    }
}
