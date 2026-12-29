//! Medidas da saída aberta: tempo de cada callback, xruns e clipping.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;

/// Contadores de uma saída, compartilhados entre a callback e a UI. Recomeçam a cada abertura.
#[derive(Debug)]
pub struct OutputStats {
    pub clips: ClipCounters,
    pub health: OutputHealth,
}

impl OutputStats {
    pub fn new(channels: u16, sample_rate: u32) -> Self {
        Self {
            clips: ClipCounters::new(channels),
            health: OutputHealth::new(sample_rate),
        }
    }
}

/// Amostras cortadas em cada saída física, por passarem de 0 dBFS ou serem inválidas. Só a callback
/// escreve.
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

/// Só a callback escreve, exceto `driver_xruns` e `lost_errors`.
#[derive(Debug)]
pub struct OutputHealth {
    sample_rate: u32,
    callbacks: AtomicU64,
    busy_nanos: AtomicU64,
    deadline_nanos: AtomicU64,
    /// Maior fração do prazo já usada, em partes por milhão.
    worst_ppm: AtomicU64,
    over_half: AtomicU64,
    over_deadline: AtomicU64,
    late: AtomicU64,
    driver_xruns: AtomicU64,
    lost_errors: AtomicU64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthStatus {
    pub callbacks: u64,
    /// Fração do prazo do buffer usada pela callback: 1,0 é o prazo inteiro.
    pub average_load: f64,
    pub worst_load: f64,
    /// Callbacks que passaram de metade do prazo.
    pub over_half: u64,
    /// Callbacks que estouraram o prazo.
    pub over_deadline: u64,
    /// Callbacks que o driver chamou com mais de um buffer de atraso. Indício de falha audível,
    /// pois nem todo driver relata xruns.
    pub late: u64,
    /// Xruns relatados pelo driver.
    pub driver_xruns: u64,
    /// Erros descartados por excesso.
    pub lost_errors: u64,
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
        }
    }

    /// Duração do áudio de um buffer, que é também o prazo para produzi-lo.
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
        }
    }
}

/// Cronometra as callbacks. Pertence à callback; ler o relógio não bloqueia nem aloca.
#[derive(Debug, Default)]
pub struct CallbackTimer {
    /// Início da callback anterior e quantos frames ela entregou.
    previous: Option<(Instant, usize)>,
}

impl CallbackTimer {
    pub fn begin(&mut self, health: &OutputHealth, now: Instant, frames: usize) {
        if let Some((start, delivered)) = self.previous.replace((now, frames))
            && nanos(now.saturating_duration_since(start)) > health.deadline(delivered) * 2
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
        // 480 frames valem 10 ms; 48 valem 1 ms.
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
        // Só dois intervalos passam do dobro do buffer anterior: 2,5 ms e 21 ms.
        assert_eq!(status.late, 2);
        assert_eq!(status.worst_load, 1.5);
        assert!((status.average_load - 11.5 / 51.0).abs() < 1e-9);
    }

    #[test]
    fn an_unused_output_reports_no_load() {
        assert_eq!(OutputHealth::new(48_000).status(), HealthStatus::default());
    }
}
