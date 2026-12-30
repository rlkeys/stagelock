//! Measurements of the open output: time of each callback, xruns, latency, levels and clipping.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;

/// A longer latency is a timestamp gone wrong, not a real one.
const MAX_LATENCY: Duration = Duration::from_secs(1);

/// Counters of an output, shared between the callback and the UI. They restart each time it opens.
#[derive(Debug)]
pub struct OutputStats {
    pub clips: ClipCounters,
    pub levels: LevelMeters,
    pub health: OutputHealth,
}

impl OutputStats {
    pub fn new(channels: u16, sample_rate: u32) -> Self {
        Self {
            clips: ClipCounters::new(channels),
            levels: LevelMeters::new(channels),
            health: OutputHealth::new(sample_rate),
        }
    }
}

/// Samples clipped at each physical output for exceeding 0 dBFS or being invalid. Only the callback
/// writes.
#[derive(Debug)]
pub struct ClipCounters(Box<[AtomicU64]>);

impl ClipCounters {
    fn new(channels: u16) -> Self {
        Self((0..channels.max(1)).map(|_| AtomicU64::new(0)).collect())
    }

    pub fn channels(&self) -> usize {
        self.0.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = &AtomicU64> {
        self.0.iter()
    }

    pub fn totals(&self) -> Vec<u64> {
        self.0.iter().map(|n| n.load(Ordering::Relaxed)).collect()
    }
}

/// Highest level at each physical output since the last read. The bits of positive `f32` values sort
/// like the values themselves, so an integer maximum is enough.
#[derive(Debug)]
pub struct LevelMeters(Box<[AtomicU32]>);

impl LevelMeters {
    fn new(channels: u16) -> Self {
        Self((0..channels.max(1)).map(|_| AtomicU32::new(0)).collect())
    }

    /// Adds the peaks of a callback, one per output, and clears them. They must not be negative.
    pub fn raise(&self, peaks: &mut [f32]) {
        for (level, peak) in self.0.iter().zip(peaks) {
            level.fetch_max(std::mem::take(peak).to_bits(), Ordering::Relaxed);
        }
    }

    /// Each peak is returned only once: there must be a single reader.
    pub fn take(&self) -> Vec<f32> {
        let take = |level: &AtomicU32| f32::from_bits(level.swap(0, Ordering::Relaxed));
        self.0.iter().map(take).collect()
    }
}

/// Only the callback writes, except `driver_xruns` and `lost_errors`.
#[derive(Debug)]
pub struct OutputHealth {
    sample_rate: u32,
    callbacks: AtomicU64,
    busy_nanos: AtomicU64,
    deadline_nanos: AtomicU64,
    /// Largest fraction of the deadline used so far, in parts per million.
    worst_ppm: AtomicU64,
    over_half: AtomicU64,
    over_deadline: AtomicU64,
    late: AtomicU64,
    driver_xruns: AtomicU64,
    lost_errors: AtomicU64,
    /// Zero if not reported.
    latency_nanos: AtomicU64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthStatus {
    pub callbacks: u64,
    /// Fraction of the buffer deadline used by the callback: 1.0 is the whole deadline.
    pub average_load: f64,
    pub worst_load: f64,
    /// Callbacks that took more than half the deadline.
    pub over_half: u64,
    /// Callbacks that missed the deadline.
    pub over_deadline: u64,
    /// Callbacks that came after the audio already delivered should have run out. A sign of an
    /// audible glitch, since not every driver reports xruns.
    pub late: u64,
    /// Xruns reported by the driver.
    pub driver_xruns: u64,
    /// Errors discarded because there were too many.
    pub lost_errors: u64,
    /// Estimate given by the driver, from the callback to the connector. `None` if not reported.
    pub latency_ms: Option<f64>,
}

fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

impl OutputHealth {
    fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
            callbacks: AtomicU64::new(0),
            busy_nanos: AtomicU64::new(0),
            deadline_nanos: AtomicU64::new(0),
            worst_ppm: AtomicU64::new(0),
            over_half: AtomicU64::new(0),
            over_deadline: AtomicU64::new(0),
            late: AtomicU64::new(0),
            driver_xruns: AtomicU64::new(0),
            lost_errors: AtomicU64::new(0),
            latency_nanos: AtomicU64::new(0),
        }
    }

    /// Audio duration of a buffer, which is also the deadline to produce it.
    fn deadline(&self, frames: usize) -> u64 {
        (frames as u64).saturating_mul(1_000_000_000) / u64::from(self.sample_rate)
    }

    fn record(&self, frames: usize, busy: Duration) {
        let deadline = self.deadline(frames);
        if deadline == 0 {
            return;
        }
        let busy = nanos(busy);
        self.callbacks.fetch_add(1, Ordering::Relaxed);
        self.busy_nanos.fetch_add(busy, Ordering::Relaxed);
        self.deadline_nanos.fetch_add(deadline, Ordering::Relaxed);
        self.worst_ppm
            .fetch_max(busy.saturating_mul(1_000_000) / deadline, Ordering::Relaxed);
        if busy > deadline / 2 {
            self.over_half.fetch_add(1, Ordering::Relaxed);
        }
        if busy > deadline {
            self.over_deadline.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn count_driver_xrun(&self) {
        self.driver_xruns.fetch_add(1, Ordering::Relaxed);
    }

    pub fn count_lost_error(&self) {
        self.lost_errors.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_latency(&self, latency: Duration) {
        let latency = if latency > MAX_LATENCY {
            Duration::ZERO
        } else {
            latency
        };
        self.latency_nanos.store(nanos(latency), Ordering::Relaxed);
    }

    pub fn status(&self) -> HealthStatus {
        let get = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        HealthStatus {
            callbacks: get(&self.callbacks),
            average_load: get(&self.busy_nanos) as f64 / get(&self.deadline_nanos).max(1) as f64,
            worst_load: get(&self.worst_ppm) as f64 / 1e6,
            over_half: get(&self.over_half),
            over_deadline: get(&self.over_deadline),
            late: get(&self.late),
            driver_xruns: get(&self.driver_xruns),
            lost_errors: get(&self.lost_errors),
            latency_ms: Some(get(&self.latency_nanos))
                .filter(|&nanos| nanos > 0)
                .map(|nanos| nanos as f64 / 1e6),
        }
    }
}

/// Times the callbacks. Owned by the callback; reading the clock neither blocks nor allocates.
#[derive(Debug, Default)]
pub struct CallbackTimer {
    /// Start of the previous callback and how many frames it delivered.
    previous: Option<(Instant, usize)>,
    /// Size of the system queue, if there is one that every callback fills up.
    queue: Option<usize>,
}

impl CallbackTimer {
    /// For WASAPI: Windows may skip a callback and ask for twice as much in the next one, without
    /// any glitch while its queue lasts. The first callback finds it empty and reveals its size.
    #[cfg(any(windows, test))]
    pub fn with_queue() -> Self {
        Self {
            previous: None,
            queue: Some(0),
        }
    }

    pub fn begin(&mut self, health: &OutputHealth, now: Instant, frames: usize) {
        let queue = self.queue;
        if let Some(size) = &mut self.queue {
            *size = frames.max(*size);
        }
        // Without a queue, the driver holds two buffers: one playing and the one just delivered.
        if let Some((start, delivered)) = self.previous.replace((now, frames))
            && nanos(now.saturating_duration_since(start))
                > health.deadline(queue.unwrap_or(delivered * 2))
        {
            health.late.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn end(&self, health: &OutputHealth, now: Instant) {
        if let Some((start, frames)) = self.previous {
            health.record(frames, now.saturating_duration_since(start));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_each_callback_against_its_own_deadline() {
        let health = OutputHealth::new(48_000);
        let mut timer = CallbackTimer::default();
        let mut now = Instant::now();
        // 480 frames are 10 ms; 48 are 1 ms.
        for (frames, busy_micros, wait_micros) in [
            (480, 1_000, 10_000),
            (480, 6_000, 10_000),
            (480, 1_000, 19_000),
            (48, 1_500, 2_500),
            (480, 1_000, 21_000),
            (480, 1_000, 0),
        ] {
            timer.begin(&health, now, frames);
            timer.end(&health, now + Duration::from_micros(busy_micros));
            now += Duration::from_micros(wait_micros);
        }

        let status = health.status();
        assert_eq!(status.callbacks, 6);
        assert_eq!((status.over_half, status.over_deadline), (2, 1));
        // Only two intervals exceed twice the previous buffer: 2.5 ms and 21 ms.
        assert_eq!(status.late, 2);
        assert_eq!(status.worst_load, 1.5);
        assert!((status.average_load - 11.5 / 51.0).abs() < 1e-9);
    }

    #[test]
    fn a_skipped_callback_is_not_late_while_the_queue_lasts() {
        let start = Instant::now();
        // The queue has 1920 frames (40 ms) and each period takes 480 (10 ms).
        let late = |mut timer: CallbackTimer, callbacks: &[(u64, usize)]| {
            let health = OutputHealth::new(48_000);
            for &(millis, frames) in callbacks {
                timer.begin(&health, start + Duration::from_millis(millis), frames);
            }
            health.status().late
        };
        let skipped = [(0, 1920), (10, 480), (31, 960), (41, 480), (80, 1920)];
        let ran_out = [(0, 1920), (10, 480), (51, 1920), (61, 480)];

        assert_eq!(late(CallbackTimer::with_queue(), &skipped), 0);
        assert_eq!(late(CallbackTimer::with_queue(), &ran_out), 1);
        assert_eq!(late(CallbackTimer::default(), &skipped), 2);
    }

    #[test]
    fn impossible_latencies_are_not_reported() {
        let health = OutputHealth::new(48_000);
        for (latency, reported) in [
            (Duration::from_micros(12_500), Some(12.5)),
            (Duration::from_secs(600), None),
            (Duration::from_millis(1), Some(1.0)),
            (Duration::ZERO, None),
        ] {
            health.set_latency(latency);
            assert_eq!(health.status().latency_ms, reported);
        }
    }

    #[test]
    fn levels_keep_the_highest_peak_until_read() {
        let levels = LevelMeters::new(2);
        for mut peaks in [[0.25, 0.0], [0.5, 1.0], [0.125, 0.75]] {
            levels.raise(&mut peaks);
            assert_eq!(peaks, [0.0; 2]);
        }
        assert_eq!(levels.take(), [0.5, 1.0]);
        assert_eq!(levels.take(), [0.0, 0.0]);
    }

    #[test]
    fn an_unused_output_reports_no_load() {
        assert_eq!(OutputHealth::new(48_000).status(), HealthStatus::default());
    }
}
