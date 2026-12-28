//! Motor de playback: transporte, relógio mestre e saída de áudio.
//!
//! Os comandos de transporte vão direto à callback por uma fila lock-free. Não passam pela
//! `audio-control`, que pode ficar segundos ocupada listando dispositivos.

pub mod clock;
pub mod output;
mod render;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rtrb::{Consumer, Producer, RingBuffer};
use serde::Serialize;

use super::loader::Song;
use clock::{EngineClock, TransportState};
use output::{OpenOutput, OutputError, OutputRequest};
use render::{Command, Renderer};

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
    song: Option<Arc<Song>>,
}

struct Link {
    commands: Producer<Command>,
    sample_rate: u32,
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
    retired: Consumer<Arc<Song>>,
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
    pub fn open_output(&self, request: &OutputRequest) -> Result<ActiveOutput, OutputError> {
        let (renderer, commands, retired) = self.prepare(request.sample_rate);
        let device = output::open(request, renderer)?;
        self.connect(commands, request.sample_rate);
        Ok(ActiveOutput { device, retired })
    }

    /// Fecha o dispositivo. Antes, use `disconnect`.
    pub fn close_output(&self, output: ActiveOutput) {
        drop(output);
        // Sem a callback, ninguém mais atualiza o transporte.
        self.0.clock.set_transport(TransportState::Stopped, 0);
    }

    /// Cria o processamento de uma nova saída, com a música atual se ela servir para a taxa.
    fn prepare(&self, sample_rate: u32) -> (Renderer, Producer<Command>, Consumer<Arc<Song>>) {
        let (commands, command_receiver) = RingBuffer::new(COMMAND_QUEUE);
        let (retired_sender, retired) = RingBuffer::new(RETIRED_QUEUE);
        let mut control = self.control();
        control.song.take_if(|song| song.sample_rate != sample_rate);
        let renderer = Renderer::new(
            command_receiver,
            retired_sender,
            Arc::clone(&self.0.clock),
            control.song.clone(),
            sample_rate,
        );
        (renderer, commands, retired)
    }

    fn connect(&self, commands: Producer<Command>, sample_rate: u32) {
        self.control().output = Some(Link {
            commands,
            sample_rate,
        });
    }

    /// Deixa de enviar comandos, antes de fechar a saída. Recusa durante a reprodução, a menos que
    /// a saída tenha falhado ou o app esteja encerrando (`force`).
    pub fn disconnect(&self, force: bool) -> Result<(), EngineError> {
        let mut control = self.control();
        if !force && self.0.clock.transport().0 == TransportState::Playing {
            return Err(EngineError::Playing);
        }
        control.output = None;
        Ok(())
    }

    /// Coloca a música no motor, parada no início. Se outra estiver tocando, ela sai com um fade.
    pub fn cue(&self, song: Arc<Song>) -> Result<(), EngineError> {
        let mut control = self.control();
        let output = control.output.as_mut().ok_or(EngineError::NoOutput)?;
        if song.sample_rate != output.sample_rate {
            return Err(EngineError::SampleRate {
                song: song.sample_rate,
                output: output.sample_rate,
            });
        }
        output.send(Command::Cue(Arc::clone(&song)))?;
        control.song = Some(song);
        Ok(())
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
        let has_song = control.song.is_some();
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
            song_frames: control.song.as_ref().map(|song| song.frames() as u64),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::loader::Stem;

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

    #[test]
    fn explains_why_a_command_was_refused() {
        let engine = Engine::default();
        assert_eq!(engine.play(), Err(EngineError::NoOutput));
        assert_eq!(engine.cue(song(48_000)), Err(EngineError::NoOutput));

        let (_renderer, commands, _retired) = engine.prepare(48_000);
        engine.connect(commands, 48_000);
        assert_eq!(engine.play(), Err(EngineError::NoSong));
        assert_eq!(
            engine.cue(song(44_100)),
            Err(EngineError::SampleRate {
                song: 44_100,
                output: 48_000
            })
        );
        engine.cue(song(48_000)).expect("preparar");
        for _ in 1..COMMAND_QUEUE {
            engine.play().expect("fila com espaço");
        }
        assert_eq!(engine.play(), Err(EngineError::NotResponding));
    }

    #[test]
    fn the_output_cannot_be_replaced_while_playing_unless_forced() {
        let engine = Engine::default();
        let (mut renderer, commands, _retired) = engine.prepare(48_000);
        engine.connect(commands, 48_000);
        engine.cue(song(48_000)).expect("preparar");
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
        engine.connect(commands, 48_000);
        engine.cue(song(48_000)).expect("preparar");
        renderer.process(&mut [0.0; 20], 2);

        let (mut renderer, commands, _retired) = engine.prepare(48_000);
        engine.connect(commands, 48_000);
        engine.play().expect("tocar");
        let mut out = [0.0; 20];
        renderer.take_commands();
        renderer.process(&mut out, 2);
        assert_eq!(out, [1.0; 20]);
        assert_eq!(engine.status().device_frames, 20);

        let _other_rate = engine.prepare(44_100);
        assert_eq!(engine.status().song_frames, None);
    }
}
