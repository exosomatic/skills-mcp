//! Retries and a circuit breaker around another store.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use skills_core::BoxError;
use tokio::io::AsyncRead;

use super::{BlobInfo, BlobStore, Unavailable};
use crate::metrics;

/// Retries and a circuit breaker around another store.
///
/// A call that reports [`Unavailable`] is retried with exponential backoff. An operation that still
/// fails this way counts against the breaker. After `failure_threshold` such operations in a row,
/// the breaker opens for `cooldown`, and calls fail at once without reaching the store. The first
/// call after the cooldown is a trial. Any answer from the store closes the breaker, even an error
/// such as a refused request, because the store did answer. A trial that fails, or is abandoned
/// before it finishes, opens the breaker again.
pub struct ResilientBlobs {
    inner: Arc<dyn BlobStore>,
    policy: ResiliencePolicy,
    breaker: Breaker,
}

/// Retry and breaker settings for [`ResilientBlobs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResiliencePolicy {
    pub retries: u32,
    pub base_backoff: Duration,
    pub failure_threshold: u32,
    pub cooldown: Duration,
}

impl Default for ResiliencePolicy {
    fn default() -> Self {
        Self {
            retries: 2,
            base_backoff: Duration::from_millis(100),
            failure_threshold: 5,
            cooldown: Duration::from_secs(10),
        }
    }
}

impl ResilientBlobs {
    pub fn new(inner: Arc<dyn BlobStore>, policy: ResiliencePolicy) -> Self {
        Self {
            inner,
            policy,
            breaker: Breaker {
                threshold: policy.failure_threshold,
                cooldown: policy.cooldown,
                state: Mutex::new(State::Closed { failures: 0 }),
            },
        }
    }

    /// Runs `op` with retries, under the breaker.
    async fn run<T, F, Fut>(&self, operation: &'static str, op: F) -> Result<T, BoxError>
    where
        F: Fn(Arc<dyn BlobStore>) -> Fut,
        Fut: Future<Output = Result<T, BoxError>>,
    {
        self.guarded(operation, async {
            let mut attempt = 0;
            loop {
                match op(self.inner.clone()).await {
                    Err(e) if e.is::<Unavailable>() && attempt < self.policy.retries => {
                        metrics::blob_retry(operation);
                        tokio::time::sleep(self.backoff(attempt)).await;
                        attempt += 1;
                    }
                    other => return other,
                }
            }
        })
        .await
    }

    /// Runs one store call under the breaker, and records its duration and outcome.
    async fn guarded<T>(
        &self,
        operation: &'static str,
        call: impl Future<Output = Result<T, BoxError>>,
    ) -> Result<T, BoxError> {
        let started = Instant::now();
        let permit = match self.breaker.admit() {
            Ok(permit) => permit,
            Err(e) => {
                metrics::blob_rejected(operation);
                return Err(e);
            }
        };
        let result = call.await;
        permit.finish(result.as_ref().err().is_some_and(|e| e.is::<Unavailable>()));
        metrics::blob_operation(operation, started, result.is_ok());
        result
    }

    /// Exponential backoff with jitter from the clock, so retries from many replicas spread out.
    fn backoff(&self, attempt: u32) -> Duration {
        let base = self.policy.base_backoff * 2u32.pow(attempt);
        let jitter_ms = u64::from(
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_millis(),
        ) % (base.as_millis() as u64 + 1);
        base + Duration::from_millis(jitter_ms)
    }
}

#[async_trait]
impl BlobStore for ResilientBlobs {
    #[tracing::instrument(name = "blob.put", skip_all, fields(blob.key = key))]
    async fn put(&self, key: &str, content: &[u8]) -> Result<(), BoxError> {
        self.run("put", |blobs| async move { blobs.put(key, content).await })
            .await
    }

    /// Not retried: the body is consumed by one attempt. It still honours and feeds the breaker.
    #[tracing::instrument(name = "blob.put_stream", skip_all, fields(blob.key = key))]
    async fn put_stream(
        &self,
        key: &str,
        body: &mut (dyn AsyncRead + Send + Unpin),
    ) -> Result<(), BoxError> {
        self.guarded("put_stream", self.inner.put_stream(key, body))
            .await
    }

    #[tracing::instrument(name = "blob.get", skip_all, fields(blob.key = key))]
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, BoxError> {
        self.run("get", |blobs| async move { blobs.get(key).await })
            .await
    }

    async fn list_page(
        &self,
        after: Option<&str>,
    ) -> Result<(Vec<BlobInfo>, Option<String>), BoxError> {
        self.run(
            "list_page",
            |blobs| async move { blobs.list_page(after).await },
        )
        .await
    }

    async fn delete(&self, key: &str) -> Result<(), BoxError> {
        self.run("delete", |blobs| async move { blobs.delete(key).await })
            .await
    }

    async fn ping(&self) -> Result<(), BoxError> {
        self.run("ping", |blobs| async move { blobs.ping().await })
            .await
    }
}

#[derive(Debug, Clone, Copy)]
enum State {
    Closed {
        failures: u32,
    },
    Open {
        until: Instant,
    },
    /// The cooldown has passed and one trial call is in flight.
    Trial,
}

struct Breaker {
    threshold: u32,
    cooldown: Duration,
    state: Mutex<State>,
}

impl Breaker {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Admits one call. Fails fast while the breaker is open or a trial is in flight.
    fn admit(&self) -> Result<Permit<'_>, BoxError> {
        let mut state = self.lock();
        let trial = match *state {
            State::Closed { .. } => false,
            State::Open { until } if Instant::now() >= until => {
                *state = State::Trial;
                true
            }
            State::Open { .. } | State::Trial => {
                return Err(Box::new(Unavailable(
                    "circuit open after repeated failures".into(),
                )));
            }
        };
        Ok(Permit {
            breaker: self,
            trial,
            finished: false,
        })
    }

    /// Records how a call ended. Only a transient failure counts against the store.
    fn record(&self, failed: bool) {
        let mut state = self.lock();
        *state = match (*state, failed) {
            (_, false) => State::Closed { failures: 0 },
            (State::Closed { failures }, true) if failures + 1 < self.threshold => State::Closed {
                failures: failures + 1,
            },
            _ => State::Open {
                until: Instant::now() + self.cooldown,
            },
        };
    }
}

/// An admitted call. If it is dropped before it finishes, such as when the request that made it is
/// cancelled, a trial counts as failed. Otherwise the breaker would stay in the trial state and
/// refuse every later call.
struct Permit<'a> {
    breaker: &'a Breaker,
    trial: bool,
    finished: bool,
}

impl Permit<'_> {
    fn finish(mut self, failed: bool) {
        self.finished = true;
        self.breaker.record(failed);
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        if self.trial && !self.finished {
            self.breaker.record(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// What one `put` call does, in order.
    #[derive(Clone, Copy)]
    enum Step {
        Ok,
        /// A transient failure, which is retried and counts against the breaker.
        Transient,
        /// The store answered with an error that retrying will not fix.
        Refused,
        /// Never answers.
        Hang,
    }

    /// A store whose `put` follows a script, then succeeds.
    struct Scripted {
        script: Mutex<VecDeque<Step>>,
        calls: AtomicU32,
    }

    impl Scripted {
        fn new(steps: &[Step]) -> Arc<Self> {
            Arc::new(Self {
                script: Mutex::new(steps.iter().copied().collect()),
                calls: AtomicU32::new(0),
            })
        }

        fn calls(&self) -> u32 {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl BlobStore for Scripted {
        async fn put(&self, _: &str, _: &[u8]) -> Result<(), BoxError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let step = self.script.lock().unwrap().pop_front().unwrap_or(Step::Ok);
            match step {
                Step::Ok => Ok(()),
                Step::Transient => Err(Box::new(Unavailable("flaky".into()))),
                Step::Refused => Err("S3 PUT k failed with HTTP 403".into()),
                Step::Hang => std::future::pending().await,
            }
        }
        async fn put_stream(
            &self,
            _: &str,
            _: &mut (dyn AsyncRead + Send + Unpin),
        ) -> Result<(), BoxError> {
            Ok(())
        }
        async fn get(&self, _: &str) -> Result<Option<Vec<u8>>, BoxError> {
            Ok(None)
        }
        async fn list_page(
            &self,
            _: Option<&str>,
        ) -> Result<(Vec<BlobInfo>, Option<String>), BoxError> {
            Ok((Vec::new(), None))
        }
        async fn delete(&self, _: &str) -> Result<(), BoxError> {
            Ok(())
        }
        async fn ping(&self) -> Result<(), BoxError> {
            Ok(())
        }
    }

    fn policy(retries: u32, threshold: u32) -> ResiliencePolicy {
        ResiliencePolicy {
            retries,
            base_backoff: Duration::from_millis(1),
            failure_threshold: threshold,
            cooldown: Duration::from_millis(50),
        }
    }

    #[tokio::test]
    async fn retries_transient_failures() {
        let store = Scripted::new(&[Step::Transient, Step::Transient]);
        let blobs = ResilientBlobs::new(store.clone(), policy(2, 5));
        blobs.put("k", b"x").await.unwrap();
        assert_eq!(store.calls(), 3);
    }

    #[tokio::test]
    async fn breaker_opens_then_trials_after_cooldown() {
        let store = Scripted::new(&[Step::Transient; 100]);
        let blobs = ResilientBlobs::new(store.clone(), policy(0, 2));
        assert!(blobs.put("k", b"x").await.is_err());
        assert!(blobs.put("k", b"x").await.is_err());
        let calls = store.calls();
        // Open: fails without calling the store.
        assert!(blobs.put("k", b"x").await.is_err());
        assert_eq!(store.calls(), calls);
        // After the cooldown one trial reaches the store again.
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(blobs.put("k", b"x").await.is_err());
        assert_eq!(store.calls(), calls + 1);
    }

    #[tokio::test]
    async fn a_refused_trial_closes_the_breaker() {
        let store = Scripted::new(&[Step::Transient, Step::Refused, Step::Ok]);
        let blobs = ResilientBlobs::new(store.clone(), policy(0, 1));
        assert!(blobs.put("k", b"x").await.is_err());
        tokio::time::sleep(Duration::from_millis(60)).await;
        // The trial is refused by the store, which shows the store answered.
        assert!(blobs.put("k", b"x").await.is_err());
        // The breaker is closed, so this call reaches the store and succeeds.
        blobs.put("k", b"x").await.unwrap();
        assert_eq!(store.calls(), 3);
    }

    #[tokio::test]
    async fn an_abandoned_trial_does_not_wedge_the_breaker() {
        let store = Scripted::new(&[Step::Transient, Step::Hang, Step::Ok]);
        let blobs = ResilientBlobs::new(store.clone(), policy(0, 1));
        assert!(blobs.put("k", b"x").await.is_err());
        tokio::time::sleep(Duration::from_millis(60)).await;
        // The trial is cancelled before the store answers.
        let abandoned = tokio::time::timeout(Duration::from_millis(10), blobs.put("k", b"x")).await;
        assert!(abandoned.is_err());
        // Open again: refused without a call, rather than refused forever.
        assert!(blobs.put("k", b"x").await.is_err());
        assert_eq!(store.calls(), 2);
        tokio::time::sleep(Duration::from_millis(60)).await;
        blobs.put("k", b"x").await.unwrap();
    }
}
