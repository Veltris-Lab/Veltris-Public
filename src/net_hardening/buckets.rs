//! A deterministic token bucket (Phase 119).
//!
//! Rate limiting must be **reproducible**: the same sequence of `(cost, now_ms)`
//! pairs must always produce the same accept/reject sequence, on any machine.
//! So the bucket:
//!
//! - takes the clock as an argument rather than reading one;
//! - holds *milli-tokens* (tokens × 1000) in integers, so a refill of "3 tokens
//!   per second" over 7 ms is exact rather than rounded away;
//! - never uses floating point;
//! - treats a clock that moves backwards as zero elapsed time, so a stepped
//!   clock can never mint tokens.
//!
//! One token per second is one milli-token per millisecond, which is why the
//! refill needs no division at all.

/// A bounded, integer-only token bucket.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TokenBucket {
    /// Capacity in milli-tokens.
    capacity_milli: u64,
    /// Refill in milli-tokens per millisecond (== tokens per second).
    refill_per_ms: u64,
    /// Current level in milli-tokens.
    tokens_milli: u64,
    /// When the level was last brought up to date.
    last_ms: u64,
}

impl TokenBucket {
    /// A full bucket holding `capacity` tokens, refilling at `per_sec`.
    ///
    /// Both are clamped to at least one: a bucket that can never admit anything
    /// is a configuration error, and silently disabling a service is worse than
    /// admitting one request per second.
    pub fn new(capacity: u64, per_sec: u64, now_ms: u64) -> TokenBucket {
        let capacity_milli = capacity.max(1).saturating_mul(1000);
        TokenBucket {
            capacity_milli,
            refill_per_ms: per_sec.max(1),
            tokens_milli: capacity_milli,
            last_ms: now_ms,
        }
    }

    /// Bring the level up to `now_ms`.
    fn refill(&mut self, now_ms: u64) {
        let elapsed = now_ms.saturating_sub(self.last_ms);
        if elapsed > 0 {
            let gained = elapsed.saturating_mul(self.refill_per_ms);
            self.tokens_milli = self
                .tokens_milli
                .saturating_add(gained)
                .min(self.capacity_milli);
        }
        // A backwards clock never mints tokens, but the reference still advances
        // to the newest observation so one glitch cannot strand the bucket.
        self.last_ms = self.last_ms.max(now_ms);
    }

    /// Whole tokens available at `now_ms` (does not consume).
    pub fn available(&self, now_ms: u64) -> u64 {
        let mut probe = *self;
        probe.refill(now_ms);
        probe.tokens_milli / 1000
    }

    /// Take `cost` tokens, or report how many milliseconds until enough exist.
    pub fn take(&mut self, cost: u64, now_ms: u64) -> Result<(), u64> {
        self.refill(now_ms);
        let needed = cost.max(1).saturating_mul(1000);
        if needed > self.capacity_milli {
            // A cost larger than the bucket can ever hold: refusing forever is
            // honest, and the caller is told the longest meaningful wait.
            return Err(self.capacity_milli / self.refill_per_ms.max(1));
        }
        if self.tokens_milli >= needed {
            self.tokens_milli -= needed;
            return Ok(());
        }
        let missing = needed - self.tokens_milli;
        // Round up: reporting "0 ms" when the bucket is empty would invite a
        // caller into a hot retry loop.
        let wait = missing.div_ceil(self.refill_per_ms);
        Err(wait.max(1))
    }

    /// The capacity in whole tokens.
    pub fn capacity(&self) -> u64 {
        self.capacity_milli / 1000
    }

    /// The refill rate in tokens per second.
    pub fn rate(&self) -> u64 {
        self.refill_per_ms
    }

    /// When the bucket was last brought up to date.
    pub fn last_updated_ms(&self) -> u64 {
        self.last_ms
    }
}
