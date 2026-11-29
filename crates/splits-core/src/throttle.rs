use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// Lightweight async token-bucket rate limiter.
/// `limit_bps == 0` means unlimited (zero overhead fast path).
pub struct RateLimiter {
    limit_bps: AtomicU64,
    state: Mutex<BucketState>,
}

struct BucketState {
    tokens: f64,
    last_refill: Instant,
}

impl RateLimiter {
    pub fn new(limit_bps: u64) -> Self {
        Self {
            limit_bps: AtomicU64::new(limit_bps),
            state: Mutex::new(BucketState {
                tokens: limit_bps as f64,
                last_refill: Instant::now(),
            }),
        }
    }

    pub fn set_limit(&self, limit_bps: u64) {
        self.limit_bps.store(limit_bps, Ordering::Relaxed);
    }

    pub fn get_limit(&self) -> u64 {
        self.limit_bps.load(Ordering::Relaxed)
    }

    pub async fn acquire(&self, bytes: u64) {
        let limit = self.limit_bps.load(Ordering::Relaxed);
        if limit == 0 || bytes == 0 {
            return;
        }

        let sleep_dur = {
            let mut st = self.state.lock().await;
            let now = Instant::now();
            let elapsed = now.duration_since(st.last_refill).as_secs_f64();
            st.last_refill = now;
            let capacity = (limit as f64).max(65_536.0);
            st.tokens = (st.tokens + elapsed * limit as f64).min(capacity);
            st.tokens -= bytes as f64;
            if st.tokens < 0.0 {
                let deficit = -st.tokens;
                Some(Duration::from_secs_f64(deficit / limit as f64))
            } else {
                None
            }
        };

        if let Some(dur) = sleep_dur {
            tokio::time::sleep(dur).await;
        }
    }
}
