//! Small target-selected async runtime helpers (`spawn`, `sleep`, `timeout`,
//! `Interval`, `MonotonicInstant`, `local_now_ms`).
//!
//! On native targets these delegate directly to Tokio and `std::time`. On
//! `wasm32-unknown-unknown` they bridge browser timers and
//! `wasm_bindgen_futures::spawn_local` over `tokio::sync` channels so callers
//! keep `Send` futures with zero `unsafe` code.

/// Error returned when [`timeout`] expires before the inner future finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elapsed;

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::future::Future;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use killjoy_model::TimeMs;

    use super::Elapsed;

    pub struct TaskHandle {
        handle: tokio::task::JoinHandle<()>,
    }

    impl TaskHandle {
        pub fn abort(&self) {
            self.handle.abort();
        }
    }

    pub fn spawn<F>(future: F) -> TaskHandle
    where
        F: Future<Output = ()> + Send + 'static,
    {
        TaskHandle {
            handle: tokio::spawn(future),
        }
    }

    pub async fn sleep(duration: Duration) {
        tokio::time::sleep(duration).await;
    }

    pub async fn timeout<F>(duration: Duration, future: F) -> Result<F::Output, Elapsed>
    where
        F: Future,
    {
        tokio::time::timeout(duration, future)
            .await
            .map_err(|_| Elapsed)
    }

    pub struct Interval {
        inner: tokio::time::Interval,
    }

    impl Interval {
        pub fn new(period: Duration) -> Self {
            let mut inner = tokio::time::interval(period);
            inner.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            Self { inner }
        }

        pub async fn tick(&mut self) {
            self.inner.tick().await;
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub struct MonotonicInstant(Instant);

    impl MonotonicInstant {
        pub fn now() -> Self {
            Self(Instant::now())
        }

        pub fn elapsed(&self) -> Duration {
            self.0.elapsed()
        }

        pub fn saturating_duration_since(&self, earlier: Self) -> Duration {
            self.0.saturating_duration_since(earlier.0)
        }

        pub fn checked_add(&self, duration: Duration) -> Option<Self> {
            self.0.checked_add(duration).map(Self)
        }
    }

    pub fn local_now_ms() -> TimeMs {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => TimeMs(i64::try_from(d.as_millis()).unwrap_or(i64::MAX)),
            Err(err) => {
                let ms = i64::try_from(err.duration().as_millis()).unwrap_or(i64::MAX);
                TimeMs(ms.saturating_neg())
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use std::future::Future;
    use std::time::Duration;

    use futures_util::future::{abortable, AbortHandle};
    use js_sys::{Date, Function, Reflect};
    use killjoy_model::TimeMs;
    use tokio::sync::oneshot;
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::spawn_local;

    use super::Elapsed;

    /// Chunk below `i32::MAX` milliseconds so JS `setTimeout` never overflows.
    const MAX_TIMEOUT_MS: u64 = 2_000_000_000;

    pub struct TaskHandle {
        abort: AbortHandle,
    }

    impl TaskHandle {
        pub fn abort(&self) {
            self.abort.abort();
        }
    }

    pub fn spawn<F>(future: F) -> TaskHandle
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let (fut, abort) = abortable(future);
        spawn_local(async move {
            let _ = fut.await;
        });
        TaskHandle { abort }
    }

    pub async fn sleep(duration: Duration) {
        let mut remaining = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        if remaining == 0 && !duration.is_zero() {
            remaining = 1;
        }
        while remaining > 0 {
            let chunk = remaining.min(MAX_TIMEOUT_MS) as i32;
            sleep_chunk_ms(chunk).await;
            remaining = remaining.saturating_sub(chunk as u64);
        }
    }

    async fn sleep_chunk_ms(ms: i32) {
        let (done_tx, done_rx) = oneshot::channel::<()>();
        let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
        spawn_local(async move {
            let global = js_sys::global();
            let Ok(set_timeout_val) = Reflect::get(&global, &JsValue::from_str("setTimeout"))
            else {
                let _ = done_tx.send(());
                return;
            };
            let Ok(set_timeout) = set_timeout_val.dyn_into::<Function>() else {
                let _ = done_tx.send(());
                return;
            };
            let (fire_tx, fire_rx) = oneshot::channel::<()>();
            let mut fire_tx = Some(fire_tx);
            let cb = Closure::once(move || {
                if let Some(tx) = fire_tx.take() {
                    let _ = tx.send(());
                }
            });
            let timer_id = set_timeout
                .call2(&global, cb.as_ref().unchecked_ref(), &JsValue::from(ms))
                .ok();
            tokio::select! {
                _ = fire_rx => {
                    let _ = done_tx.send(());
                }
                _ = cancel_rx => {
                    if let Some(id) = timer_id {
                        if let Ok(clear_val) =
                            Reflect::get(&global, &JsValue::from_str("clearTimeout"))
                        {
                            if let Ok(clear_fn) = clear_val.dyn_into::<Function>() {
                                let _ = clear_fn.call1(&global, &id);
                            }
                        }
                    }
                }
            }
            drop(cb);
        });
        // Dropping this future drops `cancel_tx`, waking `cancel_rx` and clearing
        // the browser timer immediately.
        let _cancel = cancel_tx;
        let _ = done_rx.await;
    }

    pub async fn timeout<F>(duration: Duration, future: F) -> Result<F::Output, Elapsed>
    where
        F: Future,
    {
        tokio::select! {
            biased;
            res = future => Ok(res),
            _ = sleep(duration) => Err(Elapsed),
        }
    }

    pub struct Interval {
        period: Duration,
        first: bool,
    }

    impl Interval {
        pub fn new(period: Duration) -> Self {
            Self {
                period,
                first: true,
            }
        }

        pub async fn tick(&mut self) {
            if self.first {
                self.first = false;
                return;
            }
            sleep(self.period).await;
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub struct MonotonicInstant(u64);

    impl MonotonicInstant {
        pub fn now() -> Self {
            Self(performance_now_ms())
        }

        pub fn elapsed(&self) -> Duration {
            Self::now().saturating_duration_since(*self)
        }

        pub fn saturating_duration_since(&self, earlier: Self) -> Duration {
            Duration::from_millis(self.0.saturating_sub(earlier.0))
        }

        pub fn checked_add(&self, duration: Duration) -> Option<Self> {
            let add = u64::try_from(duration.as_millis()).ok()?;
            self.0.checked_add(add).map(Self)
        }
    }

    fn performance_now_ms() -> u64 {
        let global = js_sys::global();
        if let Ok(perf) = Reflect::get(&global, &JsValue::from_str("performance")) {
            if !perf.is_undefined() && !perf.is_null() {
                if let Ok(now_fn) = Reflect::get(&perf, &JsValue::from_str("now")) {
                    if let Ok(func) = now_fn.dyn_into::<Function>() {
                        if let Ok(val) = func.call0(&perf) {
                            if let Some(ms) = val.as_f64() {
                                if ms.is_finite() && ms >= 0.0 {
                                    return ms as u64;
                                }
                            }
                        }
                    }
                }
            }
        }
        let ms = Date::now();
        if ms.is_finite() && ms >= 0.0 {
            ms as u64
        } else {
            0
        }
    }

    pub fn local_now_ms() -> TimeMs {
        let ms = Date::now();
        if ms.is_finite() && ms >= 0.0 {
            TimeMs(ms as i64)
        } else {
            TimeMs(0)
        }
    }
}

pub use imp::{local_now_ms, sleep, spawn, timeout, Interval, MonotonicInstant, TaskHandle};

/// Sleeps until `deadline` (returns immediately if already reached).
pub async fn sleep_until(deadline: MonotonicInstant) {
    let now = MonotonicInstant::now();
    let remaining = deadline.saturating_duration_since(now);
    if !remaining.is_zero() {
        sleep(remaining).await;
    }
}

/// Returns a random `u64` using OS/browser randomness (`getrandom`).
pub(crate) fn random_u64() -> u64 {
    let mut buf = [0u8; 8];
    if getrandom::fill(&mut buf).is_ok() {
        u64::from_le_bytes(buf)
    } else {
        0
    }
}
