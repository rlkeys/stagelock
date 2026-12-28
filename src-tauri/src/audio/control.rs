//! Thread `audio-control`: dona de todo acesso ao `cpal`, do início ao fim do app.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Instant;

use cpal::HostId;

use super::EngineInfo;
#[cfg(windows)]
use super::asio_probe;
use super::device::{self, DeviceList};

#[derive(Debug, thiserror::Error)]
pub enum AudioControlError {
    #[error("não foi possível criar a thread de controle de áudio: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("a thread de controle de áudio foi encerrada")]
    Stopped,
}

enum Command {
    ListDevices { reply: Sender<DeviceList> },
}

/// Acesso à thread `audio-control`, que vive enquanto existir alguma cópia deste valor.
#[derive(Clone)]
pub struct AudioControl {
    commands: Sender<Command>,
    info: EngineInfo,
}

impl AudioControl {
    pub fn spawn() -> Result<Self, AudioControlError> {
        let (commands, receiver) = mpsc::channel();
        let (info_sender, info_receiver) = mpsc::channel();
        thread::Builder::new()
            .name("audio-control".into())
            .spawn(move || {
                if info_sender.send(EngineInfo::collect()).is_ok() {
                    run(&receiver);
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
        let (reply, receiver) = mpsc::channel();
        self.commands
            .send(Command::ListDevices { reply })
            .map_err(|_| AudioControlError::Stopped)?;
        receiver.recv().map_err(|_| AudioControlError::Stopped)
    }
}

fn run(commands: &Receiver<Command>) {
    #[cfg(windows)]
    let mut asio = AsioInventory::default();

    for command in commands {
        match command {
            Command::ListDevices { reply } => {
                let start = Instant::now();
                let mut list = DeviceList::default();
                for host in cpal::available_hosts() {
                    list.append(match host {
                        // Nenhum stream é aberto pelo motor ainda.
                        #[cfg(windows)]
                        HostId::Asio => asio.list(false, asio_probe::list_drivers),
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
                // Quem pediu pode ter desistido de esperar.
                let _ = reply.send(list);
            }
        }
    }
}

/// Última listagem ASIO, reutilizada enquanto houver um stream ASIO aberto: consultar os drivers
/// nesse momento poderia interromper a reprodução.
#[cfg(windows)]
#[derive(Default)]
struct AsioInventory {
    last: DeviceList,
}

#[cfg(windows)]
impl AsioInventory {
    fn list(&mut self, stream_open: bool, enumerate: impl FnOnce() -> DeviceList) -> DeviceList {
        if !stream_open {
            self.last = enumerate();
        }
        self.last.clone()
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
