//! Thread `audio-control`: dona de todo acesso ao `cpal`, do início ao fim do app.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use cpal::{ErrorKind, HostId};

use super::EngineInfo;
#[cfg(windows)]
use super::asio_probe;
use super::device::{self, DeviceList};
use super::engine::output::{OutputError, OutputInfo, OutputRequest};
use super::engine::{ActiveOutput, Engine, EngineError};

/// Intervalo para liberar músicas substituídas e registrar erros da saída aberta.
const HOUSEKEEPING: Duration = Duration::from_millis(100);
/// Um driver travado não pode impedir o app de fechar.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, thiserror::Error)]
pub enum AudioControlError {
    #[error("não foi possível criar a thread de controle de áudio: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("a thread de controle de áudio foi encerrada")]
    Stopped,
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error(transparent)]
    Output(#[from] OutputError),
}

enum Command {
    ListDevices {
        reply: Sender<DeviceList>,
    },
    OpenOutput {
        request: OutputRequest,
        reply: Sender<Result<OutputInfo, AudioControlError>>,
    },
    CloseOutput {
        /// Fecha mesmo durante a reprodução.
        force: bool,
        reply: Sender<Result<(), AudioControlError>>,
    },
}

/// Acesso à thread `audio-control`, que vive enquanto existir alguma cópia deste valor.
#[derive(Clone)]
pub struct AudioControl {
    commands: Sender<Command>,
    info: EngineInfo,
}

impl AudioControl {
    pub fn spawn(engine: Engine) -> Result<Self, AudioControlError> {
        let (commands, receiver) = mpsc::channel();
        let (info_sender, info_receiver) = mpsc::channel();
        thread::Builder::new()
            .name("audio-control".into())
            .spawn(move || {
                if info_sender.send(EngineInfo::collect()).is_ok() {
                    Worker::new(engine).run(&receiver);
                }
            })?;
        let info = info_receiver
            .recv()
            .map_err(|_| AudioControlError::Stopped)?;
        Ok(Self { commands, info })
    }

    pub fn info(&self) -> &EngineInfo {
        &self.info
    }

    /// Bloqueia até a listagem terminar, o que pode levar segundos com drivers ASIO lentos.
    pub fn list_devices(&self) -> Result<DeviceList, AudioControlError> {
        self.request(|reply| Command::ListDevices { reply })
    }

    /// Bloqueia até o dispositivo abrir. Substitui a saída atual, se não estiver tocando.
    pub fn open_output(&self, request: OutputRequest) -> Result<OutputInfo, AudioControlError> {
        self.request(|reply| Command::OpenOutput { request, reply })?
    }

    pub fn close_output(&self) -> Result<(), AudioControlError> {
        self.request(|reply| Command::CloseOutput {
            force: false,
            reply,
        })?
    }

    /// Libera o dispositivo antes de o app encerrar: alguns drivers ASIO ficam presos se o processo
    /// terminar com o stream aberto.
    pub fn shutdown(&self) {
        let (reply, receiver) = mpsc::channel();
        let command = Command::CloseOutput { force: true, reply };
        if self.commands.send(command).is_ok() && receiver.recv_timeout(SHUTDOWN_TIMEOUT).is_err() {
            tracing::warn!("a saída de áudio não fechou a tempo");
        }
    }

    fn request<T>(
        &self,
        command: impl FnOnce(Sender<T>) -> Command,
    ) -> Result<T, AudioControlError> {
        let (reply, receiver) = mpsc::channel();
        self.commands
            .send(command(reply))
            .map_err(|_| AudioControlError::Stopped)?;
        receiver.recv().map_err(|_| AudioControlError::Stopped)
    }
}

/// Estado da thread `audio-control`.
struct Worker {
    engine: Engine,
    output: Option<ActiveOutput>,
    /// A saída relatou um erro que exige reabri-la.
    output_failed: bool,
    #[cfg(windows)]
    asio: AsioInventory,
}

impl Worker {
    fn new(engine: Engine) -> Self {
        Self {
            engine,
            output: None,
            output_failed: false,
            #[cfg(windows)]
            asio: AsioInventory::default(),
        }
    }

    fn run(mut self, commands: &Receiver<Command>) {
        loop {
            let command = if self.output.is_some() {
                match commands.recv_timeout(HOUSEKEEPING) {
                    Ok(command) => Some(command),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            } else {
                match commands.recv() {
                    Ok(command) => Some(command),
                    Err(_) => return,
                }
            };
            self.check_output();
            // Quem pediu pode ter desistido de esperar; por isso o envio da resposta pode falhar.
            match command {
                Some(Command::ListDevices { reply }) => {
                    let _ = reply.send(self.list_devices());
                }
                Some(Command::OpenOutput { request, reply }) => {
                    let _ = reply.send(self.open_output(&request));
                }
                Some(Command::CloseOutput { force, reply }) => {
                    let _ = reply.send(self.close_output(force));
                }
                None => {}
            }
        }
    }

    fn check_output(&mut self) {
        let Some(output) = &mut self.output else {
            return;
        };
        output.drop_retired_songs();
        while let Ok(error) = output.device.errors.pop() {
            tracing::warn!(%error, "erro na saída de áudio");
            self.output_failed |= is_fatal(error.kind());
        }
    }

    fn open_output(&mut self, request: &OutputRequest) -> Result<OutputInfo, AudioControlError> {
        self.close_output(false)?;
        let output = self.engine.open_output(request)?;
        let info = output.device.info.clone();
        tracing::info!(?info, "saída de áudio aberta");
        self.output = Some(output);
        Ok(info)
    }

    fn close_output(&mut self, force: bool) -> Result<(), AudioControlError> {
        if self.output.is_none() {
            return Ok(());
        }
        self.engine.disconnect(force || self.output_failed)?;
        if let Some(output) = self.output.take() {
            self.engine.close_output(output);
            tracing::info!("saída de áudio fechada");
        }
        self.output_failed = false;
        Ok(())
    }

    fn list_devices(&mut self) -> DeviceList {
        let start = Instant::now();
        let mut list = DeviceList::default();
        for host in cpal::available_hosts() {
            list.append(match host {
                #[cfg(windows)]
                HostId::Asio => {
                    let stream_open = self
                        .output
                        .as_ref()
                        .is_some_and(|output| output.device.info.host == HostId::Asio.name());
                    self.asio.list(stream_open, asio_probe::list_drivers)
                }
                _ => device::list_host(host),
            });
        }
        for issue in &list.issues {
            tracing::warn!(?issue, "dispositivo de áudio indisponível");
        }
        tracing::info!(
            devices = list.devices.len(),
            elapsed = ?start.elapsed(),
            "dispositivos de áudio listados"
        );
        list
    }
}

/// Se a saída deixou de funcionar. Os demais erros são avisos.
fn is_fatal(kind: ErrorKind) -> bool {
    !matches!(
        kind,
        ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged
    )
}

/// Última listagem ASIO, reutilizada enquanto houver um stream ASIO aberto: consultar os drivers
/// nesse momento poderia interromper a reprodução.
#[cfg(windows)]
#[derive(Default)]
struct AsioInventory {
    last: Option<DeviceList>,
}

#[cfg(windows)]
impl AsioInventory {
    fn list(&mut self, stream_open: bool, enumerate: impl FnOnce() -> DeviceList) -> DeviceList {
        if !stream_open {
            self.last = Some(enumerate());
        }
        self.last.clone().unwrap_or_else(|| DeviceList {
            devices: Vec::new(),
            issues: vec![device::DeviceIssue {
                host: HostId::Asio.name(),
                device: None,
                message: "feche a saída ASIO para listar os drivers".into(),
            }],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn asio_drivers_are_not_queried_while_a_stream_is_open() {
        let found = DeviceList {
            devices: Vec::new(),
            issues: vec![device::DeviceIssue {
                host: "ASIO",
                device: Some("x".into()),
                message: "falhou".into(),
            }],
        };
        let mut inventory = AsioInventory::default();

        let unknown = inventory.list(true, || panic!("não deve consultar drivers"));
        assert_eq!(unknown.issues.len(), 1);
        assert_eq!(inventory.list(false, || found.clone()), found);
        assert_eq!(
            inventory.list(true, || panic!("não deve consultar drivers")),
            found
        );
        assert_eq!(
            inventory.list(false, DeviceList::default),
            DeviceList::default()
        );
    }

    #[test]
    fn a_stopped_thread_is_reported_as_an_error() {
        let (commands, receiver) = mpsc::channel();
        drop(receiver);
        let control = AudioControl {
            commands,
            info: EngineInfo {
                version: "0",
                audio_hosts: Vec::new(),
            },
        };

        assert!(matches!(
            control.list_devices(),
            Err(AudioControlError::Stopped)
        ));
    }
}
