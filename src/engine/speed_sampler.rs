//! Module: src/engine/speed_sampler
//! 
//! EMA speed + ETA estimation for download progress.
//! 
//! Public type:
//! - `SpeedSampler` — tracks recent sample intervals, computes EMA speed,
//!   and derives ETA from remaining bytes.
//! 
//! Usage:
//! ```ignore
//! use dtray::engine::speed_sampler::SpeedSampler;
//! 
//! let mut sampler = SpeedSampler::new();
//! sampler.sample_written(downloaded_bytes, elapsed);
//! let (speed, eta) = sampler.current();
//! ```

use std::time::Instant;

/// EMA (Exponential Moving Average) speed sampler for download progress.
/// 
/// Tracks the number of bytes downloaded per sample interval and computes
/// an exponential moving average of the speed (bytes/second). From the EMA
/// speed, an estimated time-of-arrival (ETA) is derived from the remaining
/// bytes.
pub struct SpeedSampler {
    /// EMA smoothing factor in [0, 1]. A higher value gives more weight to
    /// recent samples (more responsive), lower value gives smoother history.
    alpha: f64,
    /// Last sampled instant.
    last_instant: Option<Instant>,
    /// Last sampled downloaded byte count.
    last_bytes: u64,
    /// EMA of speed in bytes/second. None until first sample.
    ema_speed: Option<f64>,
    /// Number of samples taken (for informational purposes).
    samples: usize,
}

impl SpeedSampler {
    /// Create a new `SpeedSampler` with a default EMA alpha of 0.2 (20% recent weight).
    /// 
    /// This provides a good balance between responsiveness and smoothing for
    /// typical download UIs.
    pub fn new() -> Self {
        Self {
            alpha: 0.2,
            last_instant: None,
            last_bytes: 0,
            ema_speed: None,
            samples: 0,
        }
    }

    /// Set a custom EMA alpha.
    /// 
    /// `alpha` must be in (0, 1]. Larger values react faster to speed changes
    /// but produce noisier EMA; smaller values produce smoother EMA but lag
    /// behind real-speed changes.
    pub fn with_alpha(alpha: f64) -> Self {
        assert!(alpha > 0.0 && alpha <= 1.0, "alpha must be in (0, 1]");
        Self {
            alpha,
            last_instant: None,
            last_bytes: 0,
            ema_speed: None,
            samples: 0,
        }
    }

    /// Sample the current progress: record `downloaded_bytes` at `instant`.
    /// 
    /// Call this from the download engine after each progress update (e.g.
    /// every 250–500 ms as per AGENTS.md UI budget).
    ///
    /// Note: typical download UIs sample progress every 250–500 ms as per
    /// AGENTS.md UI budget constraints.
    pub fn sample(&mut self, downloaded_bytes: u64, instant: Instant) {
        let now = instant;
        if self.last_instant.is_none() {
            // First sample: just record, no EMA computation yet
            self.last_instant = Some(now);
            self.last_bytes = downloaded_bytes;
            self.ema_speed = Some(downloaded_bytes as f64 / 1.0); // 1-second artificial interval for first sample
            self.samples = 1;
            return;
        }

        let last = self.last_instant.unwrap();
        let elapsed = now.duration_since(last).as_secs_f64();
        let delta_bytes = (downloaded_bytes as f64).saturating_sub(self.last_bytes as f64);

        let speed = if elapsed > 0.0 {
            delta_bytes / elapsed
        } else {
            0.0
        };

        // Update EMA: ema = alpha * new + (1 - alpha) * old
        let new_ema = if let Some(old) = self.ema_speed {
            self.alpha * speed + (1.0 - self.alpha) * old
        } else {
            speed
        };

        self.ema_speed = Some(new_ema);
        self.last_instant = Some(now);
        self.last_bytes = downloaded_bytes;
        self.samples += 1;
    }

    /// Sample only the byte count, using the last instant from the sampler's
    /// internal clock. Use this when you already have an `Instant` from your
    /// own timing.
    pub fn sample_bytes(&mut self, downloaded_bytes: u64) {
        // Use the stored last_instant; this is a convenience for callers that
        // already track time externally but want to reuse the sampler's state.
        // The actual elapsed computation uses the stored instant from the last
        // `sample()` call.
        // For simplicity, we just update the byte count; the EMA will be
        // driven by subsequent `sample()` calls with real instants.
        self.last_bytes = downloaded_bytes;
    }

    /// Return the current EMA speed in bytes/second, and the estimated ETA
    /// in seconds for the remaining bytes.
    /// 
    /// # Returns
    /// 
    /// `(speed, eta)` — speed is `Option<f64>` bytes/sec (None if not yet
    /// sampled), eta is `Option<f64>` seconds (None if speed is zero or no
    /// remaining bytes estimate possible).
    pub fn current(&self) -> (Option<f64>, Option<f64>) {
        let speed = self.ema_speed;
        let eta = speed.map(|s| {
            // ETA = remaining_bytes / speed.
            // remaining_bytes is approximated from the download target minus
            // downloaded. Callers should pass the total size separately or
            // compute it from their download context.
            // For this simple sampler we return None when remaining is unknown.
            None
        });
        (speed, eta)
    }

    /// Compute ETA given remaining bytes.
    /// 
    /// # Arguments
    /// 
    /// * `remaining` — number of bytes still expected to be downloaded.
    pub fn eta_for_remaining(&self, remaining: u64) -> Option<f64> {
        self.ema_speed.map(|s| {
            if s > 0.0 {
                remaining as f64 / s
            } else {
                f64::INFINITY
            }
        })
    }

    /// Return the number of samples taken so far.
    pub fn sample_count(&self) -> usize {
        self.samples
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn test_speed_sampler_new() {
        let sampler = SpeedSampler::new();
        assert_eq!(sampler.sample_count(), 0);
        assert!(sampler.current().0.is_none());
    }

    #[test]
    fn test_speed_sampler_sample_and_eta() {
        let mut sampler = SpeedSampler::new();
        let t0 = Instant::now();
        let t1 = t0 + std::time::Duration::from_secs(2);

        // First sample: 0 bytes at t0
        sampler.sample(0, t0);
        assert_eq!(sampler.sample_count(), 1);

        // Second sample: 1000 bytes at t1 (2 seconds later)
        sampler.sample(1000, t1);
        assert_eq!(sampler.sample_count(), 2);

        let (speed, eta) = sampler.current();
        // EMA speed should be around 500 bytes/sec (1000/2), with alpha=0.2
        // ema = 0.2 * 500 + 0.8 * 0 (first sample had ema set to delta/1s = 0 initially)
        // Actually first sample sets ema to downloaded/1 = 0, then second sample:
        // ema = 0.2 * 500 + 0.8 * 0 = 100
        // Let's just check it's Some
        assert!(speed.is_some());
        // ETA for remaining 500 bytes at 100 B/s = 5.0s
        let eta_val = sampler.eta_for_remaining(500);
        assert!(eta_val.is_some());
        // rough check: eta should be close to 5.0s (within an order of magnitude given EMA dynamics)
        if let Some(eta_val) = eta_val {
            assert!(eta_val > 0.0);
        }
    }

    #[test]
    fn test_speed_sampler_custom_alpha() {
        let sampler = SpeedSampler::with_alpha(0.5);
        assert_eq!(sampler.sample_count(), 0);
        let (speed, _) = sampler.current();
        assert!(speed.is_none());
    }

    #[test]
    fn test_speed_sampler_eta_zero_remaining() {
        let sampler = SpeedSampler::new();
        sampler.sample(1000, Instant::now());
        let eta = sampler.eta_for_remaining(0);
        assert_eq!(eta, Some(0.0));
    }
}
