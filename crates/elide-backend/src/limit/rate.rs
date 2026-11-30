//! [`RateLimited`]: a [`Backend`] decorator that caps requests *over time*.

use std::time::Duration;

use elide_core::Result;
use elide_core::backend::Backend;
#[cfg(target_arch = "wasm32")]
use gloo_timers::future::TimeoutFuture;
#[cfg(target_arch = "wasm32")]
use send_wrapper::SendWrapper;
use tokio::sync::Mutex;
#[cfg(not(target_arch = "wasm32"))]
use tokio::time::{Instant, sleep};
#[cfg(target_arch = "wasm32")]
use web_time::Instant;

/// Wait for `duration`, or for `setTimeout`'s longest delay if that is
/// shorter, on the browser's `setTimeout`.
///
/// `setTimeout` takes a signed 32-bit delay and fires at once on a larger one,
/// so a longer wait is cut to that bound; the caller rechecks its tokens on
/// waking and waits again for what remains. The timer future holds a JS closure, so it is not `Send`; [`SendWrapper`]
/// lets it be awaited inside the `Send` futures a [`Backend`] returns. That is
/// sound on wasm32, which runs this on one thread.
#[cfg(target_arch = "wasm32")]
async fn sleep(duration: Duration) {
    // `setTimeout` takes whole milliseconds; round up so a wait never ends
    // before the bucket has refilled.
    let longest = i32::MAX.unsigned_abs();
    let millis = u32::try_from(duration.as_micros().div_ceil(1000))
        .map_or(longest, |millis| millis.min(longest));
    SendWrapper::new(TimeoutFuture::new(millis)).await;
}

/// A token bucket: `capacity` tokens that refill at a steady rate.
///
/// Tokens are tracked as a float and refilled lazily: on each take, the time
/// since the last refill is converted to tokens at the fill rate and added (up
/// to `capacity`). A full bucket absorbs a burst; once drained, takes pace out
/// at the fill rate.
struct Bucket {
    /// Tokens available now; fractional between whole-token boundaries.
    tokens: f64,
    /// Maximum tokens the bucket holds — the largest burst it absorbs.
    capacity: f64,
    /// Tokens added per second.
    fill_per_sec: f64,
    /// When `tokens` was last refilled.
    updated: Instant,
}

impl Bucket {
    /// Refill from elapsed time, then take one token, returning how long to wait
    /// first if none is available yet.
    fn take(&mut self, now: Instant) -> Option<Duration> {
        let elapsed = now.duration_since(self.updated).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.fill_per_sec).min(self.capacity);
        self.updated = now;

        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            None
        } else {
            Some(Duration::from_secs_f64(
                (1.0 - self.tokens) / self.fill_per_sec,
            ))
        }
    }
}

/// A request rate: a number of calls per interval, with a burst.
///
/// The burst is how many calls an idle limiter lets through at once, before
/// pacing the rest out at the rate. It defaults to the rate's count, so an idle
/// `Rate::per_minute(600)` admits 600 calls immediately, then one every 100 ms.
/// [`with_burst`](Self::with_burst) changes it: `with_burst(1)` paces every
/// call evenly, for a provider that rejects bursts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    count: u32,
    interval: Duration,
    burst: u32,
}

impl Rate {
    /// `count` calls per `interval`.
    ///
    /// # Panics
    ///
    /// Panics if `count` or `interval` is zero: neither describes a rate that
    /// ever admits a call.
    #[must_use]
    pub fn new(count: u32, interval: Duration) -> Self {
        assert!(count > 0, "rate count must be non-zero");
        assert!(!interval.is_zero(), "rate interval must be non-zero");
        Self {
            count,
            interval,
            burst: count,
        }
    }

    /// `count` calls per second.
    ///
    /// # Panics
    ///
    /// Panics if `count` is zero.
    #[must_use]
    pub fn per_second(count: u32) -> Self {
        Self::new(count, Duration::from_secs(1))
    }

    /// `count` calls per minute.
    ///
    /// # Panics
    ///
    /// Panics if `count` is zero.
    #[must_use]
    pub fn per_minute(count: u32) -> Self {
        Self::new(count, Duration::from_secs(60))
    }

    /// Let up to `burst` calls through at once after an idle period.
    ///
    /// The default burst is the rate's count; `1` paces every call evenly.
    ///
    /// # Panics
    ///
    /// Panics if `burst` is zero: a limiter that holds no call never admits one.
    #[must_use]
    pub fn with_burst(mut self, burst: u32) -> Self {
        assert!(burst > 0, "rate burst must be non-zero");
        self.burst = burst;
        self
    }

    /// Calls admitted per [`interval`](Self::interval).
    pub fn count(&self) -> u32 {
        self.count
    }

    /// The interval the [`count`](Self::count) is measured over.
    pub fn interval(&self) -> Duration {
        self.interval
    }

    /// Calls admitted at once after an idle period.
    pub fn burst(&self) -> u32 {
        self.burst
    }
}

/// Wraps a [`Backend`] and admits at most a fixed number of calls per interval.
///
/// The request and response pass through untouched.
///
/// A token bucket meters the [`Rate`]: the bucket holds up to the burst in
/// tokens and refills the count of them every interval, so a full bucket lets a
/// burst through at once and a drained one paces callers out at the steady fill
/// rate.
/// Each call takes one token, waiting when the bucket is empty, and waiting
/// calls are admitted in arrival order;
/// [`call_batch`](Backend::call_batch) takes one *per request* — a provider
/// meters a batch against its quota per item, and the default `call_batch` is one
/// `call` per item anyway.
///
/// This caps requests *over time* — a provider's requests-per-interval quota —
/// which is different from bounding *simultaneous* calls. For that, wrap with
/// [`ConcurrencyLimited`]; the two compose, one capping the rate and the other
/// the open connections. Because it is itself a `Backend` (same request and
/// response), it drops in anywhere the inner backend goes.
///
/// [`ConcurrencyLimited`]: crate::limit::ConcurrencyLimited
pub struct RateLimited<B> {
    inner: B,
    bucket: Mutex<Bucket>,
}

impl<B> RateLimited<B> {
    /// Admit `inner`'s calls at `rate`.
    #[must_use]
    pub fn new(inner: B, rate: Rate) -> Self {
        let capacity = f64::from(rate.burst);
        let fill_per_sec = f64::from(rate.count) / rate.interval.as_secs_f64();
        Self {
            inner,
            bucket: Mutex::new(Bucket {
                // Start full: an idle limiter admits an initial burst immediately.
                tokens: capacity,
                capacity,
                fill_per_sec,
                updated: Instant::now(),
            }),
        }
    }

    /// The wrapped backend.
    pub fn inner(&self) -> &B {
        &self.inner
    }

    /// Take `count` tokens, sleeping until the bucket can afford each.
    ///
    /// The bucket lock is held across the waits. Tokio's mutex is fair, so
    /// callers queue on it and are admitted in arrival order, one at a time,
    /// each taking its tokens only once they exist: however late a caller
    /// wakes, it never admits more than the bucket holds. The lock is released
    /// before the provider call runs, so admitted calls run concurrently.
    async fn acquire(&self, count: usize) {
        let mut bucket = self.bucket.lock().await;
        for _ in 0..count {
            while let Some(wait) = bucket.take(Instant::now()) {
                sleep(wait).await;
            }
        }
    }
}

#[async_trait::async_trait]
impl<B: Backend> Backend for RateLimited<B> {
    type Request<'a> = B::Request<'a>;
    type Response = B::Response;

    async fn call(&self, request: Self::Request<'_>) -> Result<Self::Response> {
        self.acquire(1).await;
        self.inner.call(request).await
    }

    async fn call_batch(&self, requests: Vec<Self::Request<'_>>) -> Result<Vec<Self::Response>> {
        // One token per request: a batch consumes a provider's per-interval quota
        // per item, whether the inner backend sends it as one batched request or
        // the default `call_batch` loops `call` per item. (This differs from
        // `ConcurrencyLimited`, where a batch is a single connection — there the
        // limit is open connections, here it is quota load.)
        self.acquire(requests.len()).await;
        self.inner.call_batch(requests).await
    }
}

#[cfg(test)]
mod tests {
    use std::marker::PhantomData;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, LazyLock};

    use elide_core::backend::{Request, Response};
    use elide_core::entity::audit::recognition::ModelId;

    use super::*;

    struct Req<'a>(PhantomData<&'a ()>);
    impl Request for Req<'_> {}

    static MODEL: LazyLock<ModelId> = LazyLock::new(|| ModelId::new("inner"));

    #[derive(PartialEq, Eq, Debug)]
    struct Resp(usize);
    impl Response for Resp {
        fn model(&self) -> &ModelId {
            &MODEL
        }
    }

    /// A backend that counts how many calls reached it, so a test can assert how
    /// many the limiter admitted in a window of time.
    struct Counting {
        calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl Backend for Counting {
        type Request<'a> = Req<'a>;
        type Response = Resp;

        async fn call(&self, _request: Req<'_>) -> Result<Resp> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(Resp(n))
        }
    }

    /// The limiter is transparent: a call returns the inner backend's response.
    #[tokio::test]
    async fn passes_the_call_through() {
        let backend = RateLimited::new(
            Counting {
                calls: AtomicUsize::new(0),
            },
            Rate::per_second(10).with_burst(10),
        );
        let response = backend.call(Req(PhantomData)).await.unwrap();
        assert_eq!(response, Resp(1), "one call reached the inner backend");
    }

    /// A full bucket admits a burst up to its capacity with no wait.
    #[tokio::test(start_paused = true)]
    async fn admits_a_burst_up_to_capacity() {
        let backend = RateLimited::new(
            Counting {
                calls: AtomicUsize::new(0),
            },
            // One token per second, but a bucket of 5 — so 5 go through at once.
            Rate::per_second(1).with_burst(5),
        );

        for _ in 0..5 {
            backend.call(Req(PhantomData)).await.unwrap();
        }
        assert_eq!(
            backend.inner().calls.load(Ordering::SeqCst),
            5,
            "the full bucket let the whole burst through"
        );
    }

    /// Once the bucket drains, further calls pace out at the fill rate. With the
    /// clock paused, the sixth call blocks until time is advanced past the refill
    /// interval.
    #[tokio::test(start_paused = true)]
    async fn paces_calls_after_the_burst() {
        let backend = Arc::new(RateLimited::new(
            Counting {
                calls: AtomicUsize::new(0),
            },
            Rate::per_second(1).with_burst(5),
        ));

        // Drain the 5-token bucket.
        for _ in 0..5 {
            backend.call(Req(PhantomData)).await.unwrap();
        }

        // The sixth call must wait for a token to refill.
        let task = {
            let backend = backend.clone();
            tokio::spawn(async move { backend.call(Req(PhantomData)).await.unwrap() })
        };
        tokio::task::yield_now().await;
        assert_eq!(
            backend.inner().calls.load(Ordering::SeqCst),
            5,
            "the sixth call is still waiting on an empty bucket"
        );

        // One second refills one token; the sixth call proceeds.
        tokio::time::advance(Duration::from_secs(1)).await;
        task.await.unwrap();
        assert_eq!(
            backend.inner().calls.load(Ordering::SeqCst),
            6,
            "the refilled token admitted the waiting call"
        );
    }

    /// A batch charges one token per request, not one per batch: a 3-request
    /// batch against a 2-token bucket blocks until a third token refills.
    #[tokio::test(start_paused = true)]
    async fn a_batch_charges_one_token_per_request() {
        let backend = Arc::new(RateLimited::new(
            Counting {
                calls: AtomicUsize::new(0),
            },
            Rate::per_second(1).with_burst(2),
        ));

        // The bucket holds 2 tokens; a batch of 3 needs a third.
        let task = {
            let backend = backend.clone();
            tokio::spawn(async move {
                let requests = vec![Req(PhantomData), Req(PhantomData), Req(PhantomData)];
                backend.call_batch(requests).await.unwrap()
            })
        };
        tokio::task::yield_now().await;
        assert_eq!(
            backend.inner().calls.load(Ordering::SeqCst),
            0,
            "the batch is still waiting on its third token — no request reached the backend"
        );

        // One second refills the third token; the batch runs.
        tokio::time::advance(Duration::from_secs(1)).await;
        let responses = task.await.unwrap();
        assert_eq!(responses.len(), 3);
        assert_eq!(
            backend.inner().calls.load(Ordering::SeqCst),
            3,
            "all three requests reached the backend once the tokens were charged"
        );
    }

    /// Calls waiting on an empty bucket are admitted one per refill, in the
    /// order they arrived, not all at once.
    #[tokio::test(start_paused = true)]
    async fn admits_waiting_calls_in_turn() {
        let backend = Arc::new(RateLimited::new(
            Counting {
                calls: AtomicUsize::new(0),
            },
            Rate::per_second(1).with_burst(1),
        ));
        backend.call(Req(PhantomData)).await.unwrap();

        let tasks: Vec<_> = (0..2)
            .map(|_| {
                let backend = backend.clone();
                tokio::spawn(async move { backend.call(Req(PhantomData)).await.unwrap() })
            })
            .collect();
        tokio::task::yield_now().await;

        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        assert_eq!(backend.inner().calls.load(Ordering::SeqCst), 2);

        tokio::time::advance(Duration::from_secs(1)).await;
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(backend.inner().calls.load(Ordering::SeqCst), 3);
    }

    /// Calls whose waits have all passed by the time they run are still
    /// admitted one per token, not all at once.
    #[tokio::test(start_paused = true)]
    async fn late_waiters_do_not_exceed_the_burst() {
        let backend = Arc::new(RateLimited::new(
            Counting {
                calls: AtomicUsize::new(0),
            },
            Rate::per_second(1).with_burst(1),
        ));
        backend.call(Req(PhantomData)).await.unwrap();

        let tasks: Vec<_> = (0..2)
            .map(|_| {
                let backend = backend.clone();
                tokio::spawn(async move { backend.call(Req(PhantomData)).await.unwrap() })
            })
            .collect();
        tokio::task::yield_now().await;

        // Past both waiters' deadlines at once: the bucket holds one token.
        tokio::time::advance(Duration::from_secs(3)).await;
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        assert_eq!(backend.inner().calls.load(Ordering::SeqCst), 2);

        tokio::time::advance(Duration::from_secs(1)).await;
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(backend.inner().calls.load(Ordering::SeqCst), 3);
    }
}
