//! Motor de playback: transporte, relógio mestre e saída de áudio.
//!
//! Os comandos de transporte vão direto à callback por uma fila lock-free. Não passam pela
//! `audio-control`, que pode ficar segundos ocupada listando dispositivos.

pub mod clock;
pub mod health;
pub mod mixer;
pub mod output;
mod render;
pub mod timeline;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rtrb::{Consumer, Producer, RingBuffer};
use serde::Serialize;

use super::loader::Song;
use clock::{EngineClock, TransportState};
use health::{HealthStatus, OutputStats};
use mixer::{Deck, MAX_GAIN, MixControls, TrackSettings};
use output::{OpenOutput, OutputError};
pub use render::Renderer;
use render::{Command, Retired};
use timeline::Timeline;

const COMMAND_QUEUE: usize = 64;
const RETIRED_QUEUE: usize = 8;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum EngineError {
    #[error("nenhuma saída de áudio está aberta")]
    NoOutput,
    #[error("nenhuma música está pronta para tocar")]
    NoSong,
    #[error(
        "a música foi carregada em {song} Hz, mas a saída está em {output} Hz; carregue-a novamente"
    )]
    SampleRate { song: u32, output: u32 },
    #[error("a música tem {expected} pistas, mas foram informados ajustes para {given}")]
    TrackCount { expected: usize, given: usize },
    #[error("a pista {} não existe", .0 + 1)]
    NoTrack(usize),
    #[error("volume inválido na pista {}", .0 + 1)]
    Gain(usize),
    #[error("a saída escolhida para a pista {} não existe nesta interface", .0 + 1)]
    Route(usize),
    #[error("a saída de áudio não está respondendo")]
    NotResponding,
    #[error("pare a reprodução antes de trocar ou fechar a saída de áudio")]
    Playing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransportStatus {
    pub state: TransportState,
    pub position_frames: u64,
    /// Relógio mestre: frames entregues ao dispositivo.
    pub device_frames: u64,
    /// `None` sem saída aberta.
    pub sample_rate: Option<u32>,
    /// `None` sem música preparada.
    pub song_frames: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackStatus {
    pub name: String,
    pub settings: TrackSettings,
    /// Falso se a saída escolhida não existe na interface aberta: a pista fica em silêncio.
    pub output_available: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MixerStatus {
    /// Vazio sem música preparada.
    pub tracks: Vec<TrackStatus>,
    /// Amostras cortadas em cada saída física desde que a interface foi aberta.
    pub clipped_samples: Vec<u64>,
}

/// Controle do motor, compartilhado entre os comandos da UI e a `audio-control`.
#[derive(Clone, Default)]
pub struct Engine(Arc<Shared>);

#[derive(Default)]
struct Shared {
    clock: Arc<EngineClock>,
    /// Nunca usado pela callback. Serializa quem envia comandos, pois a fila aceita um só produtor.
    control: Mutex<Control>,
}

#[derive(Default)]
struct Control {
    output: Option<Link>,
    cued: Option<Cued>,
}

struct Cued {
    song: Arc<Song>,
    /// Compartilhado com a callback.
    controls: Arc<MixControls>,
    /// Compartilhada com a callback.
    timeline: Arc<Timeline>,
}

impl Cued {
    fn deck(&self) -> Box<Deck> {
        Box::new(Deck::new(
            Arc::clone(&self.song),
            Arc::clone(&self.controls),
            Arc::clone(&self.timeline),
        ))
    }
}

struct Link {
    commands: Producer<Command>,
    sample_rate: u32,
    stats: Arc<OutputStats>,
}

impl Link {
    fn send(&mut self, command: Command) -> Result<(), EngineError> {
        self.commands
            .push(command)
            .map_err(|_| EngineError::NotResponding)
    }
}

/// Saída em uso pelo motor. Só a `audio-control` a possui; feche com `Engine::close_output`.
pub struct ActiveOutput {
    pub device: OpenOutput,
    /// Músicas substituídas pela callback.
    retired: Consumer<Retired>,
}

impl ActiveOutput {
    /// Desaloca as músicas que a callback devolveu. Chamar periodicamente.
    pub fn drop_retired_songs(&mut self) {
        while self.retired.pop().is_ok() {}
    }
}

impl Engine {
    fn control(&self) -> MutexGuard<'_, Control> {
        self.0
            .control
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Abre o dispositivo e passa a enviar os comandos a ele. A saída anterior já deve ter sido
    /// fechada.
    pub fn open_output(
        &self,
        sample_rate: u32,
        open: impl FnOnce(Renderer) -> Result<OpenOutput, OutputError>,
    ) -> Result<ActiveOutput, OutputError> {
        let (renderer, commands, retired) = self.prepare(sample_rate);
        let device = open(renderer)?;
        self.connect(commands, sample_rate, Arc::clone(&device.stats));
        Ok(ActiveOutput { device, retired })
    }

    /// Fecha o dispositivo. Antes, use `disconnect`.
    pub fn close_output(&self, output: ActiveOutput) {
        drop(output);
        self.rewind();
    }

    /// Fecha um dispositivo que falhou. A música que tocava fica pausada onde parou.
    pub fn close_lost_output(&self, output: ActiveOutput) {
        drop(output);
        let (state, position) = self.0.clock.transport();
        if state.is_running() {
            self.0.clock.set_transport(TransportState::Paused, position);
        }
    }

    /// Volta ao início sem a callback, que é quem atualiza o transporte com a saída aberta.
    pub fn rewind(&self) {
        self.0.clock.set_transport(TransportState::Stopped, 0);
    }

    /// Cria o processamento de uma nova saída, com a música atual e seus ajustes, se ela servir para a
    /// taxa. A posição deixada por uma saída que falhou é mantida.
    fn prepare(&self, sample_rate: u32) -> (Renderer, Producer<Command>, Consumer<Retired>) {
        let (commands, command_receiver) = RingBuffer::new(COMMAND_QUEUE);
        let (retired_sender, retired) = RingBuffer::new(RETIRED_QUEUE);
        let mut control = self.control();
        control
            .cued
            .take_if(|cued| cued.song.sample_rate != sample_rate);
        if control.cued.is_none() {
            self.rewind();
        }
        let renderer = Renderer::new(
            command_receiver,
            retired_sender,
            Arc::clone(&self.0.clock),
            control.cued.as_ref().map(Cued::deck),
            sample_rate,
        );
        (renderer, commands, retired)
    }

    fn connect(&self, commands: Producer<Command>, sample_rate: u32, stats: Arc<OutputStats>) {
        self.control().output = Some(Link {
            commands,
            sample_rate,
            stats,
        });
    }

    /// Deixa de enviar comandos a uma saída que falhou, antes de `close_lost_output`.
    pub fn release_output(&self) {
        self.control().output = None;
    }

    /// Deixa de enviar comandos, antes de fechar a saída. Recusa durante a reprodução, a menos que
    /// o app esteja encerrando (`force`).
    pub fn disconnect(&self, force: bool) -> Result<(), EngineError> {
        let mut control = self.control();
        if !force && self.0.clock.transport().0.is_running() {
            return Err(EngineError::Playing);
        }
        control.output = None;
        Ok(())
    }

    /// Coloca a música no motor, parada no início. Se outra estiver tocando, ela sai com um fade.
    ///
    /// Exige os ajustes de todas as pistas: a guia e o click nunca passam por uma saída padrão.
    pub fn cue(&self, song: Arc<Song>, tracks: &[TrackSettings]) -> Result<(), EngineError> {
        let mut control = self.control();
        let output = control.output.as_mut().ok_or(EngineError::NoOutput)?;
        if song.sample_rate != output.sample_rate {
            return Err(EngineError::SampleRate {
                song: song.sample_rate,
                output: output.sample_rate,
            });
        }
        if tracks.len() != song.stems.len() {
            return Err(EngineError::TrackCount {
                expected: song.stems.len(),
                given: tracks.len(),
            });
        }
        for (index, track) in tracks.iter().enumerate() {
            check_gain(index, track)?;
            check_route(index, track, output.stats.clips.channels())?;
        }
        let cued = Cued {
            song,
            controls: Arc::new(MixControls::new(tracks)),
            timeline: Arc::default(),
        };
        output.send(Command::Cue(cued.deck()))?;
        control.cued = Some(cued);
        Ok(())
    }

    /// Altera os ajustes de uma pista da música preparada, em qualquer estado do transporte.
    pub fn set_track(&self, index: usize, settings: TrackSettings) -> Result<(), EngineError> {
        let control = self.control();
        let output = control.output.as_ref().ok_or(EngineError::NoOutput)?;
        let cued = control.cued.as_ref().ok_or(EngineError::NoSong)?;
        let current = cued
            .controls
            .get(index)
            .ok_or(EngineError::NoTrack(index))?;
        check_gain(index, &settings)?;
        // Após trocar de interface, a saída atual pode não existir; o volume ainda pode mudar.
        if settings.output != current.output {
            check_route(index, &settings, output.stats.clips.channels())?;
        }
        cued.controls.set(index, settings);
        Ok(())
    }

    pub fn mixer_status(&self) -> MixerStatus {
        let control = self.control();
        let clips = control.output.as_ref().map(|output| &output.stats.clips);
        let channels = clips.map_or(0, |clips| clips.channels());
        let tracks = control.cued.iter().flat_map(|cued| {
            let stems = cued.song.stems.iter().zip(cued.controls.iter());
            stems.map(|(stem, settings)| TrackStatus {
                name: stem.name.clone(),
                settings,
                output_available: settings.output.exists_on(channels),
            })
        });
        MixerStatus {
            tracks: tracks.collect(),
            clipped_samples: clips.map(|clips| clips.totals()).unwrap_or_default(),
        }
    }

    /// `None` sem saída aberta.
    pub fn output_health(&self) -> Option<HealthStatus> {
        let control = self.control();
        let output = control.output.as_ref()?;
        Some(output.stats.health.status())
    }

    pub fn play(&self) -> Result<(), EngineError> {
        self.send_with_song(Command::Play)
    }

    pub fn pause(&self) -> Result<(), EngineError> {
        self.send_with_song(Command::Pause)
    }

    pub fn stop(&self) -> Result<(), EngineError> {
        self.send_with_song(Command::Stop)
    }

    /// Posições além do fim valem como o fim da música.
    pub fn seek(&self, frame: u64) -> Result<(), EngineError> {
        self.send_with_song(Command::Seek(frame))
    }

    fn send_with_song(&self, command: Command) -> Result<(), EngineError> {
        let mut control = self.control();
        let has_song = control.cued.is_some();
        let output = control.output.as_mut().ok_or(EngineError::NoOutput)?;
        if !has_song {
            return Err(EngineError::NoSong);
        }
        output.send(command)
    }

    pub fn status(&self) -> TransportStatus {
        let control = self.control();
        let (state, position_frames) = self.0.clock.transport();
        TransportStatus {
            state,
            position_frames,
            device_frames: self.0.clock.device_frames(),
            sample_rate: control.output.as_ref().map(|output| output.sample_rate),
            song_frames: control.cued.as_ref().map(|cued| cued.song.frames() as u64),
        }
    }
}

fn check_gain(index: usize, track: &TrackSettings) -> Result<(), EngineError> {
    // NaN também fica fora do intervalo.
    if (0.0..=MAX_GAIN).contains(&track.gain) {
        Ok(())
    } else {
        Err(EngineError::Gain(index))
    }
}

fn check_route(index: usize, track: &TrackSettings, channels: usize) -> Result<(), EngineError> {
    if track.output.is_valid() && track.output.exists_on(channels) {
        Ok(())
    } else {
        Err(EngineError::Route(index))
    }
}

#[cfg(test)]
mod tests {
    use super::mixer::OutputRoute::{self, Mono, Pair};
    use super::*;
    use crate::audio::loader::Stem;
    use crate::test_alloc::live_bytes;
    use assert_no_alloc::assert_no_alloc;

    fn song(sample_rate: u32) -> Arc<Song> {
        Arc::new(Song {
            sample_rate,
            stems: vec![Stem {
                name: String::new(),
                channels: vec![vec![1.0; 1000]],
                unknown_delay: false,
            }],
            rejected_files: Vec::new(),
        })
    }

    fn track(output: OutputRoute) -> TrackSettings {
        TrackSettings {
            gain: 1.0,
            muted: false,
            solo: false,
            output,
        }
    }

    fn stats(channels: u16) -> Arc<OutputStats> {
        Arc::new(OutputStats::new(channels, 48_000))
    }

    #[test]
    fn explains_why_a_command_was_refused() {
        let engine = Engine::default();
        assert_eq!(engine.play(), Err(EngineError::NoOutput));
        assert_eq!(
            engine.cue(song(48_000), &[track(Pair(0))]),
            Err(EngineError::NoOutput)
        );

        let (_renderer, commands, _retired) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        assert_eq!(engine.play(), Err(EngineError::NoSong));
        assert_eq!(
            engine.cue(song(44_100), &[track(Pair(0))]),
            Err(EngineError::SampleRate {
                song: 44_100,
                output: 48_000
            })
        );
        engine
            .cue(song(48_000), &[track(Pair(0))])
            .expect("preparar");
        for _ in 1..COMMAND_QUEUE {
            engine.play().expect("fila com espaço");
        }
        assert_eq!(engine.play(), Err(EngineError::NotResponding));
    }

    #[test]
    fn the_output_cannot_be_replaced_while_playing_unless_forced() {
        let engine = Engine::default();
        let (mut renderer, commands, _retired) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        engine
            .cue(song(48_000), &[track(Pair(0))])
            .expect("preparar");
        engine.play().expect("tocar");
        renderer.take_commands();
        renderer.process(&mut [0.0; 20], 2);

        assert_eq!(engine.disconnect(false), Err(EngineError::Playing));
        assert_eq!(engine.status().sample_rate, Some(48_000));
        assert_eq!(engine.disconnect(true), Ok(()));
        assert_eq!(engine.play(), Err(EngineError::NoOutput));
    }

    #[test]
    fn a_new_output_keeps_the_song_and_the_clock_if_the_rate_matches() {
        let engine = Engine::default();
        let (mut renderer, commands, _retired) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        engine
            .cue(song(48_000), &[track(Pair(0))])
            .expect("preparar");
        renderer.process(&mut [0.0; 20], 2);

        let (mut renderer, commands, _retired) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        engine.play().expect("tocar");
        let mut out = [0.0; 20];
        renderer.take_commands();
        renderer.process(&mut out, 2);
        assert_eq!(out, [1.0; 20]);
        assert_eq!(engine.status().device_frames, 20);

        let _other_rate = engine.prepare(44_100);
        assert_eq!(engine.status().song_frames, None);
    }

    #[test]
    fn invalid_mixer_settings_are_refused_and_change_nothing() {
        let engine = Engine::default();
        assert_eq!(
            engine.set_track(0, track(Mono(0))),
            Err(EngineError::NoOutput)
        );
        let (_renderer, commands, _retired) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(4));
        assert_eq!(
            engine.set_track(0, track(Mono(0))),
            Err(EngineError::NoSong)
        );
        assert_eq!(
            engine.cue(song(48_000), &[]),
            Err(EngineError::TrackCount {
                expected: 1,
                given: 0
            })
        );
        assert_eq!(
            engine.cue(song(48_000), &[track(Mono(4))]),
            Err(EngineError::Route(0))
        );
        assert_eq!(engine.mixer_status().tracks, []);

        engine
            .cue(song(48_000), &[track(Pair(2))])
            .expect("preparar");
        let before = engine.mixer_status();
        for gain in [-0.1, MAX_GAIN + 0.1, f32::NAN, f32::INFINITY] {
            let settings = TrackSettings {
                gain,
                ..track(Pair(2))
            };
            assert_eq!(engine.set_track(0, settings), Err(EngineError::Gain(0)));
        }
        for output in [Mono(4), Pair(1), Pair(4)] {
            assert_eq!(
                engine.set_track(0, track(output)),
                Err(EngineError::Route(0))
            );
        }
        assert_eq!(
            engine.set_track(1, track(Mono(0))),
            Err(EngineError::NoTrack(1))
        );
        assert_eq!(engine.mixer_status(), before);
    }

    #[test]
    fn settings_survive_a_smaller_interface_and_missing_outputs_stay_silent() {
        let engine = Engine::default();
        let (_renderer, commands, _retired) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(4));
        engine
            .cue(song(48_000), &[track(Mono(3))])
            .expect("preparar");
        assert!(engine.mixer_status().tracks[0].output_available);

        let (mut renderer, commands, _retired) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        let quieter = TrackSettings {
            gain: 0.5,
            ..track(Mono(3))
        };
        engine.set_track(0, quieter).expect("mudar só o volume");
        let status = engine.mixer_status();
        assert_eq!(status.tracks[0].settings, quieter);
        assert!(!status.tracks[0].output_available);

        engine.play().expect("tocar");
        let mut out = [9.0; 20];
        renderer.take_commands();
        renderer.process(&mut out, 2);
        assert_eq!(out, [0.0; 20]);
    }

    /// A callback devolve tudo o que recebe, e nada sobra ao trocar de música ou reabrir a saída.
    #[test]
    fn memory_returns_to_the_initial_level_after_many_songs_and_outputs() {
        let engine = Engine::default();
        let cycle = || {
            let mut out = [0_i32; 1024];
            let (renderer, commands, mut retired) = engine.prepare(48_000);
            let stats = stats(2);
            engine.connect(commands, 48_000, Arc::clone(&stats));
            let mut callback = output::Callback::new(renderer, stats);
            for _ in 0..3 {
                engine
                    .cue(song(48_000), &[track(Pair(0))])
                    .expect("preparar");
                engine.play().expect("tocar");
                assert_no_alloc(|| callback.fill(&mut out));
                while retired.pop().is_ok() {}
            }
            engine.disconnect(true).expect("desconectar");
        };
        // O primeiro ciclo inclui o que fica alocado uma única vez.
        cycle();
        let baseline = live_bytes();
        for _ in 0..500 {
            cycle();
        }
        assert_eq!(live_bytes(), baseline);
    }
}
