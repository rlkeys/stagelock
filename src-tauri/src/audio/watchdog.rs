//! Vigia o motor e renova a licença do Tom de Vida enquanto tudo estiver bem.
//!
//! Não observa a UI nem a `audio-control`: uma tela travada ou uma listagem lenta não param o áudio
//! e não podem tirar o show deste computador.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::engine::Engine;
use super::engine::health::HealthStatus;
use super::engine::life_tone::LifeToneFault;
use super::loader::priority;

const INTERVAL: Duration = Duration::from_millis(100);
/// Tempo sem aceitar comandos para considerar o motor travado.
const STUCK_LIMIT: Duration = Duration::from_secs(1);
/// Falhas da callback em `OVERLOAD_WINDOW` que indicam mais que um engasgo isolado.
const OVERLOAD_FAILURES: u64 = 10;
const OVERLOAD_WINDOW: Duration = Duration::from_secs(1);

/// Inicia a vigilância, até o fim do app.
pub fn spawn(engine: Engine) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("audio-watchdog".into())
        .spawn(move || {
            priority::raise_current_thread();
            let mut watchdog = Watchdog::new(engine);
            loop {
                watchdog.check(Instant::now());
                std::thread::sleep(INTERVAL);
            }
        })?;
    Ok(())
}

pub struct Watchdog {
    engine: Engine,
    /// Desde quando o motor não aceita comandos.
    stuck_since: Option<Instant>,
    /// Total de falhas da callback em cada verificação recente.
    failures: VecDeque<(Instant, u64)>,
}

/// O mesmo atraso pode aparecer em mais de um contador.
fn failure_count(health: &HealthStatus) -> u64 {
    let counters = [health.over_deadline, health.late, health.driver_xruns];
    counters.into_iter().max().unwrap_or(0)
}

impl Watchdog {
    pub fn new(engine: Engine) -> Self {
        Self {
            engine,
            stuck_since: None,
            failures: VecDeque::new(),
        }
    }

    pub fn check(&mut self, now: Instant) {
        let fault = self.find_fault(now);
        let tone = self.engine.life_tone();
        match fault {
            Some(fault) => {
                if tone.fault().is_none() {
                    tracing::error!(?fault, "falha no motor de áudio");
                }
                tone.trip(fault);
            }
            None => tone.renew(),
        }
    }

    fn find_fault(&mut self, now: Instant) -> Option<LifeToneFault> {
        let probe = self.engine.probe();
        if probe.as_ref().is_some_and(|probe| probe.accepts_commands) {
            self.stuck_since = None;
        } else {
            let since = *self.stuck_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= STUCK_LIMIT {
                return Some(LifeToneFault::Commands);
            }
        }
        let health = probe?.health?;
        self.is_overloaded(now, failure_count(&health))
            .then_some(LifeToneFault::Overload)
    }

    fn is_overloaded(&mut self, now: Instant, total: u64) -> bool {
        if self.failures.back().is_some_and(|(_, last)| *last > total) {
            // Os contadores recomeçam a cada saída aberta.
            self.failures.clear();
        }
        self.failures.push_back((now, total));
        // Mantém uma medida mais antiga que a janela, para comparar.
        let old = |(at, _): &(Instant, u64)| now.saturating_duration_since(*at) >= OVERLOAD_WINDOW;
        while self.failures.get(1).is_some_and(old) {
            self.failures.pop_front();
        }
        let first = self.failures.front().map_or(total, |(_, count)| *count);
        total - first >= OVERLOAD_FAILURES
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::engine::life_tone::LifeToneSettings;
    use crate::audio::engine::output::simulated::{self, SimulatedDevice};
    use crate::audio::engine::output::{OpenOutput, OutputRequest};

    const RATE: u32 = 48_000;

    struct Rig {
        engine: Engine,
        watchdog: Watchdog,
        device: SimulatedDevice,
        output: Option<OpenOutput>,
        now: Instant,
    }

    fn open(engine: &Engine) -> (OpenOutput, SimulatedDevice) {
        let request = OutputRequest {
            device_id: "asio:Teste".into(),
            sample_rate: RATE,
            buffer_frames: None,
        };
        let mut device = None;
        let output = engine.open_output(RATE, |renderer| {
            let (output, simulated) = simulated::open(&request, renderer);
            device = Some(simulated);
            Ok(output)
        });
        (output.expect("abrir"), device.expect("dispositivo"))
    }

    impl Rig {
        fn new() -> Self {
            let engine = Engine::default();
            let (output, device) = open(&engine);
            let tone = LifeToneSettings {
                output: 1,
                level_db: -12.0,
            };
            engine.set_life_tone(Some(tone)).expect("ligar o tom");
            Self {
                watchdog: Watchdog::new(engine.clone()),
                engine,
                device,
                output: Some(output),
                now: Instant::now(),
            }
        }

        fn open(&mut self) {
            let (output, device) = open(&self.engine);
            self.output = Some(output);
            self.device = device;
        }

        /// 100 ms de show, com o watchdog ativo.
        fn tick(&mut self) {
            self.now += INTERVAL;
            self.watchdog.check(self.now);
            self.device.run(4800);
        }

        fn fault(&self) -> Option<LifeToneFault> {
            self.engine.life_tone().fault()
        }

        fn add_xruns(&self, count: u64) {
            let output = self.output.as_ref().expect("saída");
            (0..count).for_each(|_| output.stats.health.count_driver_xrun());
        }
    }

    #[test]
    fn a_healthy_show_keeps_the_tone_through_isolated_failures() {
        let mut rig = Rig::new();
        for second in 0..60 {
            rig.add_xruns(second % 3);
            (0..10).for_each(|_| rig.tick());
        }
        assert_eq!(rig.fault(), None);
    }

    #[test]
    fn repeated_overloads_silence_the_tone() {
        let mut rig = Rig::new();
        (0..20).for_each(|_| rig.tick());
        for _ in 0..5 {
            rig.add_xruns(2);
            rig.tick();
        }
        assert_eq!(rig.fault(), Some(LifeToneFault::Overload));
    }

    #[test]
    fn an_engine_that_refuses_commands_silences_the_tone() {
        let mut rig = Rig::new();
        rig.tick();
        let engine = rig.engine.clone();
        engine.while_locked(|| {
            (0..10).for_each(|_| rig.tick());
            assert_eq!(rig.fault(), None);
            rig.tick();
            assert_eq!(rig.fault(), Some(LifeToneFault::Commands));
        });
    }

    #[test]
    fn a_dead_watchdog_silences_the_tone() {
        let mut rig = Rig::new();
        rig.tick();
        rig.device.run(RATE as usize + 1);
        assert_eq!(rig.fault(), Some(LifeToneFault::Watchdog));
    }

    #[test]
    fn a_lost_output_only_gets_the_tone_back_after_rearming() {
        let mut rig = Rig::new();
        rig.engine.release_output();
        assert_eq!(rig.fault(), Some(LifeToneFault::OutputLost));
        rig.engine
            .close_lost_output(rig.output.take().expect("saída"));
        // Rearmado agora, voltaria sozinho ao reconectar.
        assert!(rig.engine.rearm_life_tone().is_err());
        rig.open();
        (0..10).for_each(|_| rig.tick());
        assert_eq!(rig.fault(), Some(LifeToneFault::OutputLost));
        rig.engine.rearm_life_tone().expect("rearmar");
        assert_eq!(rig.fault(), None);
    }
}
