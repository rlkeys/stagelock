//! Thread `audio-control`: dona de todo acesso ao `cpal`, do início ao fim do app.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvError, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use cpal::{ErrorKind, HostId};
use serde::Serialize;

use super::EngineInfo;
#[cfg(windows)]
use super::asio_probe;
use super::awake::KeepAwake;
use super::device::{self, DeviceList};
use super::engine::health::HealthStatus;
use super::engine::output::{self, OpenOutput, OutputError, OutputInfo, OutputRequest};
use super::engine::{ActiveOutput, Engine, EngineError, Renderer};

/// Intervalo para liberar músicas substituídas e verificar a saída aberta.
const HOUSEKEEPING: Duration = Duration::from_millis(100);
/// Um driver travado não pode impedir o app de fechar.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);
/// Intervalo com que quem espera uma resposta verifica se a thread travou.
const STUCK_CHECK: Duration = Duration::from_millis(100);
/// Tempo sem o relógio avançar para considerar a saída perdida: ao ser desconectada, uma interface
/// pode apenas parar de pedir áudio, sem relatar erro.
const STALL_LIMIT: Duration = Duration::from_secs(1);
/// O mesmo, até o primeiro buffer: alguns drivers demoram a partir.
const START_LIMIT: Duration = Duration::from_secs(5);
/// Espera antes de cada tentativa de reabrir uma saída perdida. A última se repete.
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

#[derive(Debug, thiserror::Error)]
pub enum AudioControlError {
    #[error("não foi possível criar a thread de controle de áudio: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("a thread de controle de áudio foi encerrada")]
    Stopped,
    #[error("o driver de áudio não está respondendo; se continuar assim, reinicie o StageLock")]
    NotResponding,
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error(transparent)]
    Output(#[from] OutputError),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputState {
    #[default]
    Closed,
    Open,
    /// A saída falhou e o app tenta reabri-la.
    Reconnecting,
    /// O driver travou durante uma operação.
    NotResponding,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputStatus {
    pub state: OutputState,
    /// Última saída aberta.
    pub info: Option<OutputInfo>,
    /// Motivo da falha mais recente.
    pub last_error: Option<String>,
    /// Quantas vezes a saída foi recuperada desde o início do app.
    pub reconnections: u32,
    /// `None` sem saída aberta.
    pub health: Option<HealthStatus>,
}

/// Tempo máximo de cada operação que depende do driver.
#[derive(Clone, Copy)]
struct Limits {
    open: Duration,
    close: Duration,
    list: Duration,
}

const LIMITS: Limits = Limits {
    open: Duration::from_secs(15),
    close: Duration::from_secs(5),
    list: Duration::from_secs(15),
};

/// O que a `audio-control` informa aos demais. Continua legível se ela travar.
#[derive(Default)]
struct Monitor {
    /// Quando a operação em andamento passa a ser considerada travada.
    deadline: Mutex<Option<Instant>>,
    status: Mutex<OutputStatus>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Monitor {
    /// Executa algo que pode travar dentro de um driver.
    fn watch<T>(&self, limit: Duration, operation: impl FnOnce() -> T) -> T {
        *lock(&self.deadline) = Some(Instant::now() + limit);
        let result = operation();
        *lock(&self.deadline) = None;
        result
    }

    fn is_stuck(&self) -> bool {
        lock(&self.deadline).is_some_and(|deadline| Instant::now() > deadline)
    }
}

/// Resposta a um pedido. Quem espera pode desistir, e quem responde fica sabendo.
struct Reply<T> {
    sender: Sender<T>,
    /// Marcado por quem chegar primeiro: a resposta ou a desistência.
    settled: Arc<AtomicBool>,
}

struct PendingReply<T> {
    receiver: Receiver<T>,
    settled: Arc<AtomicBool>,
}

fn reply_channel<T>() -> (Reply<T>, PendingReply<T>) {
    let (sender, receiver) = mpsc::channel();
    let settled = Arc::new(AtomicBool::new(false));
    let reply = Reply {
        sender,
        settled: Arc::clone(&settled),
    };
    (reply, PendingReply { receiver, settled })
}

impl<T> Reply<T> {
    fn is_abandoned(&self) -> bool {
        self.settled.load(Ordering::Acquire)
    }

    /// Falso se quem pediu já desistiu.
    fn send(self, value: T) -> bool {
        !self.settled.swap(true, Ordering::AcqRel) && self.sender.send(value).is_ok()
    }
}

impl<T> PendingReply<T> {
    /// Espera enquanto a `audio-control` estiver trabalhando. Só o tempo da operação atual conta:
    /// aguardar a vez atrás de uma listagem lenta não é uma falha.
    fn wait(self, monitor: &Monitor) -> Result<T, AudioControlError> {
        loop {
            match self.receiver.recv_timeout(STUCK_CHECK) {
                Ok(value) => return Ok(value),
                Err(RecvTimeoutError::Disconnected) => return Err(AudioControlError::Stopped),
                Err(RecvTimeoutError::Timeout) if !monitor.is_stuck() => {}
                Err(RecvTimeoutError::Timeout) => {
                    if !self.settled.swap(true, Ordering::AcqRel) {
                        return Err(AudioControlError::NotResponding);
                    }
                    // A resposta foi enviada neste instante.
                    return self
                        .receiver
                        .recv()
                        .map_err(|RecvError| AudioControlError::Stopped);
                }
            }
        }
    }
}

enum Command {
    ListDevices {
        reply: Reply<DeviceList>,
    },
    OpenOutput {
        request: OutputRequest,
        reply: Reply<Result<OutputInfo, AudioControlError>>,
    },
    CloseOutput {
        /// Fecha mesmo durante a reprodução.
        force: bool,
        reply: Reply<Result<(), AudioControlError>>,
    },
}

/// Acesso à thread `audio-control`, que vive enquanto existir alguma cópia deste valor.
#[derive(Clone)]
pub struct AudioControl {
    commands: Sender<Command>,
    info: EngineInfo,
    engine: Engine,
    monitor: Arc<Monitor>,
}

impl AudioControl {
    pub fn spawn(engine: Engine) -> Result<Self, AudioControlError> {
        Self::spawn_with(engine, SystemDevices, LIMITS)
    }

    fn spawn_with(
        engine: Engine,
        devices: impl Devices + Send + 'static,
        limits: Limits,
    ) -> Result<Self, AudioControlError> {
        let (commands, receiver) = mpsc::channel();
        let (info_sender, info_receiver) = mpsc::channel();
        let monitor = Arc::new(Monitor::default());
        let (worker_engine, worker_monitor) = (engine.clone(), Arc::clone(&monitor));
        thread::Builder::new()
            .name("audio-control".into())
            .spawn(move || {
                if info_sender.send(EngineInfo::collect()).is_ok() {
                    Worker::new(worker_engine, devices, worker_monitor, limits).run(&receiver);
                }
            })?;
        let info = info_receiver
            .recv()
            .map_err(|_| AudioControlError::Stopped)?;
        Ok(Self {
            commands,
            info,
            engine,
            monitor,
        })
    }

    pub fn info(&self) -> &EngineInfo {
        &self.info
    }

    /// Estado da saída. Nunca bloqueia, mesmo com o driver travado.
    pub fn output_status(&self) -> OutputStatus {
        let mut status = lock(&self.monitor.status).clone();
        if self.monitor.is_stuck() {
            status.state = OutputState::NotResponding;
        }
        status.health = self.engine.output_health();
        status
    }

    /// Bloqueia até a listagem terminar, o que pode levar segundos com drivers ASIO lentos.
    pub fn list_devices(&self) -> Result<DeviceList, AudioControlError> {
        self.request(|reply| Command::ListDevices { reply })
    }

    /// Bloqueia até o dispositivo abrir ou falhar. Substitui a saída atual, se não estiver tocando.
    pub fn open_output(&self, request: OutputRequest) -> Result<OutputInfo, AudioControlError> {
        self.request(|reply| Command::OpenOutput { request, reply })?
    }

    /// Também desiste de recuperar uma saída perdida.
    pub fn close_output(&self) -> Result<(), AudioControlError> {
        self.request(|reply| Command::CloseOutput {
            force: false,
            reply,
        })?
    }

    /// Libera o dispositivo antes de o app encerrar: alguns drivers ASIO ficam presos se o processo
    /// terminar com o stream aberto.
    pub fn shutdown(&self) {
        let (reply, pending) = reply_channel();
        let command = Command::CloseOutput { force: true, reply };
        if self.commands.send(command).is_ok()
            && pending.receiver.recv_timeout(SHUTDOWN_TIMEOUT).is_err()
        {
            tracing::warn!("a saída de áudio não fechou a tempo");
        }
    }

    fn request<T>(
        &self,
        command: impl FnOnce(Reply<T>) -> Command,
    ) -> Result<T, AudioControlError> {
        let (reply, pending) = reply_channel();
        self.commands
            .send(command(reply))
            .map_err(|_| AudioControlError::Stopped)?;
        pending.wait(&self.monitor)
    }
}

/// Acesso aos dispositivos, substituído nos testes.
trait Devices {
    /// Verifica se o dispositivo responde, sem arriscar o app. Tem prazo próprio.
    fn check(&mut self, request: &OutputRequest) -> Result<(), OutputError>;
    fn open(
        &mut self,
        request: &OutputRequest,
        renderer: Renderer,
    ) -> Result<OpenOutput, OutputError>;
}

struct SystemDevices;

impl Devices for SystemDevices {
    #[cfg(windows)]
    fn check(&mut self, request: &OutputRequest) -> Result<(), OutputError> {
        let id: cpal::DeviceId = request.device_id.parse()?;
        if id.host() == HostId::Asio {
            asio_probe::check_driver(id.id()).map_err(OutputError::Driver)?;
        }
        Ok(())
    }

    #[cfg(not(windows))]
    fn check(&mut self, _request: &OutputRequest) -> Result<(), OutputError> {
        Ok(())
    }

    fn open(
        &mut self,
        request: &OutputRequest,
        renderer: Renderer,
    ) -> Result<OpenOutput, OutputError> {
        output::open(request, renderer)
    }
}

enum Connection {
    Closed,
    Open(OpenConnection),
    Lost(LostConnection),
}

struct OpenConnection {
    output: ActiveOutput,
    request: OutputRequest,
    /// Última vez em que o relógio do dispositivo avançou, e até onde.
    advanced_at: Instant,
    frames: u64,
    started: bool,
}

struct LostConnection {
    request: OutputRequest,
    attempts: usize,
    next_attempt: Instant,
}

impl LostConnection {
    fn new(request: OutputRequest, attempts: usize, now: Instant) -> Self {
        let [.., longest] = RETRY_DELAYS;
        let delay = RETRY_DELAYS.get(attempts).copied().unwrap_or(longest);
        Self {
            request,
            attempts,
            next_attempt: now + delay,
        }
    }
}

/// Estado da thread `audio-control`.
struct Worker<D> {
    engine: Engine,
    devices: D,
    monitor: Arc<Monitor>,
    limits: Limits,
    connection: Connection,
    /// Existe enquanto houver uma saída aberta ou em recuperação.
    awake: Option<KeepAwake>,
    #[cfg(windows)]
    asio: AsioInventory,
}

impl<D: Devices> Worker<D> {
    fn new(engine: Engine, devices: D, monitor: Arc<Monitor>, limits: Limits) -> Self {
        Self {
            engine,
            devices,
            monitor,
            limits,
            connection: Connection::Closed,
            awake: None,
            #[cfg(windows)]
            asio: AsioInventory::default(),
        }
    }

    fn run(mut self, commands: &Receiver<Command>) {
        loop {
            let wait = match &self.connection {
                Connection::Closed => None,
                Connection::Open(_) => Some(HOUSEKEEPING),
                Connection::Lost(lost) => {
                    Some(lost.next_attempt.saturating_duration_since(Instant::now()))
                }
            };
            let command = match wait {
                None => commands.recv().map(Some).map_err(|_| ()),
                Some(wait) => match commands.recv_timeout(wait) {
                    Ok(command) => Ok(Some(command)),
                    Err(RecvTimeoutError::Timeout) => Ok(None),
                    Err(RecvTimeoutError::Disconnected) => Err(()),
                },
            };
            let Ok(command) = command else {
                return;
            };
            self.check_output(Instant::now());
            match command {
                Some(command) => self.handle(command),
                None => self.reconnect(Instant::now()),
            }
            if matches!(self.connection, Connection::Closed) {
                self.awake = None;
            } else {
                self.awake.get_or_insert_with(KeepAwake::start);
            }
        }
    }

    /// Ignora pedidos de quem já desistiu de esperar.
    fn handle(&mut self, command: Command) {
        match command {
            Command::ListDevices { reply } if !reply.is_abandoned() => {
                let list = self.list_devices();
                reply.send(list);
            }
            Command::OpenOutput { request, reply } if !reply.is_abandoned() => {
                let result = self.open_output(request);
                let opened = result.is_ok();
                if !reply.send(result) && opened {
                    // Quem pediu já recebeu um erro: a saída não pode ficar aberta sem ninguém saber.
                    tracing::warn!("a saída abriu tarde demais e será fechada");
                    self.discard_late_output();
                }
            }
            Command::CloseOutput { force, reply } if !reply.is_abandoned() => {
                let result = self.close_output(force);
                reply.send(result);
            }
            Command::ListDevices { .. }
            | Command::OpenOutput { .. }
            | Command::CloseOutput { .. } => {}
        }
    }

    fn discard_late_output(&mut self) {
        if let Err(error) = self.close_output(true) {
            tracing::warn!(%error, "não foi possível fechar a saída");
        }
        lock(&self.monitor.status).last_error = Some(AudioControlError::NotResponding.to_string());
    }

    /// Libera músicas substituídas e verifica se a saída continua funcionando.
    fn check_output(&mut self, now: Instant) {
        let Connection::Open(open) = &mut self.connection else {
            return;
        };
        open.output.drop_retired_songs();
        let mut failure = None;
        while let Ok(error) = open.output.device.errors.pop() {
            tracing::warn!(%error, "erro na saída de áudio");
            if is_fatal(error.kind()) {
                failure = Some(error.to_string());
            }
        }
        let frames = self.engine.status().device_frames;
        if frames != open.frames {
            open.frames = frames;
            open.advanced_at = now;
            open.started = true;
        }
        let limit = if open.started {
            STALL_LIMIT
        } else {
            START_LIMIT
        };
        if failure.is_none() && now.saturating_duration_since(open.advanced_at) > limit {
            failure = Some("a interface parou de pedir áudio".into());
        }
        if let Some(reason) = failure {
            self.lose_output(reason, now);
        }
    }

    fn lose_output(&mut self, reason: String, now: Instant) {
        let Connection::Open(open) = std::mem::replace(&mut self.connection, Connection::Closed)
        else {
            return;
        };
        tracing::error!(reason, "saída de áudio perdida");
        {
            let mut status = lock(&self.monitor.status);
            status.state = OutputState::Reconnecting;
            status.last_error = Some(reason);
        }
        self.engine.release_output();
        self.monitor.watch(self.limits.close, || {
            self.engine.close_lost_output(open.output);
        });
        let mut request = open.request;
        if request.device_id.starts_with("asio:") {
            // O usuário pode ter acabado de escolher outro tamanho no painel do driver.
            request.buffer_frames = None;
        }
        self.connection = Connection::Lost(LostConnection::new(request, 0, now));
    }

    /// Tenta reabrir uma saída perdida, se já for hora.
    fn reconnect(&mut self, now: Instant) {
        let Connection::Lost(lost) = &self.connection else {
            return;
        };
        if now < lost.next_attempt {
            return;
        }
        let (request, attempts) = (lost.request.clone(), lost.attempts + 1);
        match self.connect(request.clone()) {
            Ok(_) => lock(&self.monitor.status).reconnections += 1,
            Err(error) => {
                tracing::warn!(%error, attempts, "a saída de áudio ainda não voltou");
                lock(&self.monitor.status).last_error = Some(error.to_string());
                // A tentativa pode ter demorado: a espera conta a partir do fim dela.
                let after = now.max(Instant::now());
                self.connection = Connection::Lost(LostConnection::new(request, attempts, after));
            }
        }
    }

    fn open_output(&mut self, request: OutputRequest) -> Result<OutputInfo, AudioControlError> {
        if matches!(self.connection, Connection::Open(_)) {
            self.close_output(false)?;
        }
        // Se a saída anterior foi perdida, a música continua pausada onde parou.
        self.connection = Connection::Closed;
        let result = self.connect(request);
        if let Err(error) = &result {
            let mut status = lock(&self.monitor.status);
            status.state = OutputState::Closed;
            status.last_error = Some(error.to_string());
        }
        Ok(result?)
    }

    fn connect(&mut self, request: OutputRequest) -> Result<OutputInfo, OutputError> {
        self.devices.check(&request)?;
        let devices = &mut self.devices;
        let output = self.monitor.watch(self.limits.open, || {
            self.engine.open_output(request.sample_rate, |renderer| {
                devices.open(&request, renderer)
            })
        })?;
        let info = output.device.info.clone();
        tracing::info!(?info, "saída de áudio aberta");
        self.connection = Connection::Open(OpenConnection {
            output,
            request,
            advanced_at: Instant::now(),
            frames: self.engine.status().device_frames,
            started: false,
        });
        let mut status = lock(&self.monitor.status);
        status.state = OutputState::Open;
        status.info = Some(info.clone());
        Ok(info)
    }

    fn close_output(&mut self, force: bool) -> Result<(), AudioControlError> {
        if matches!(self.connection, Connection::Open(_)) {
            self.engine.disconnect(force)?;
        }
        match std::mem::replace(&mut self.connection, Connection::Closed) {
            Connection::Closed => {}
            Connection::Lost(_) => self.engine.rewind(),
            Connection::Open(open) => {
                self.monitor.watch(self.limits.close, || {
                    self.engine.close_output(open.output);
                });
                tracing::info!("saída de áudio fechada");
            }
        }
        lock(&self.monitor.status).state = OutputState::Closed;
        Ok(())
    }

    fn list_devices(&mut self) -> DeviceList {
        let start = Instant::now();
        let mut list = DeviceList::default();
        for host in cpal::available_hosts() {
            list.append(match host {
                #[cfg(windows)]
                HostId::Asio => {
                    // Cada driver é consultado em outro processo, com prazo próprio.
                    let stream_open = matches!(&self.connection, Connection::Open(open)
                        if open.output.device.info.host == HostId::Asio.name());
                    self.asio.list(stream_open, asio_probe::list_drivers)
                }
                _ => self
                    .monitor
                    .watch(self.limits.list, || device::list_host(host)),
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
    use crate::audio::engine::clock::TransportState;
    use crate::audio::engine::mixer::{OutputRoute, TrackSettings};
    use crate::audio::engine::output::simulated::{self, SimulatedDevice};
    use crate::audio::loader::{Song, Stem};

    const RATE: u32 = 48_000;

    #[derive(Default)]
    struct Shared {
        /// O dispositivo está conectado.
        present: bool,
        device: Option<SimulatedDevice>,
        requests: Vec<OutputRequest>,
        /// Enquanto existir um valor, abrir bloqueia até o outro lado liberar.
        hang: Option<Receiver<()>>,
    }

    #[derive(Clone)]
    struct FakeDevices(Arc<Mutex<Shared>>);

    impl FakeDevices {
        fn new() -> Self {
            Self(Arc::new(Mutex::new(Shared {
                present: true,
                ..Shared::default()
            })))
        }

        fn run(&self, frames: usize) {
            let mut shared = lock(&self.0);
            shared.device.as_mut().expect("dispositivo").run(frames);
        }

        fn is_open(&self) -> bool {
            lock(&self.0)
                .device
                .as_ref()
                .is_some_and(SimulatedDevice::is_open)
        }
    }

    impl Devices for FakeDevices {
        fn check(&mut self, request: &OutputRequest) -> Result<(), OutputError> {
            let mut shared = lock(&self.0);
            shared.requests.push(request.clone());
            if shared.present {
                Ok(())
            } else {
                Err(OutputError::Driver("desconectada".into()))
            }
        }

        fn open(
            &mut self,
            request: &OutputRequest,
            renderer: Renderer,
        ) -> Result<OpenOutput, OutputError> {
            let hang = lock(&self.0).hang.take();
            if let Some(release) = hang {
                // O teste pode terminar sem liberar.
                let _ = release.recv();
            }
            let (output, device) = simulated::open(request, renderer);
            lock(&self.0).device = Some(device);
            Ok(output)
        }
    }

    fn request() -> OutputRequest {
        OutputRequest {
            device_id: "asio:Teste".into(),
            sample_rate: RATE,
            buffer_frames: Some(64),
        }
    }

    fn worker(devices: &FakeDevices) -> Worker<FakeDevices> {
        Worker::new(
            Engine::default(),
            devices.clone(),
            Arc::new(Monitor::default()),
            LIMITS,
        )
    }

    fn play_song(engine: &Engine) {
        play(engine, vec![0.5; 100_000]);
    }

    fn play(engine: &Engine, samples: Vec<f32>) {
        let song = Song {
            sample_rate: RATE,
            stems: vec![Stem {
                name: String::new(),
                channels: vec![samples],
                unknown_delay: false,
            }],
            rejected_files: Vec::new(),
        };
        let track = TrackSettings {
            gain: 1.0,
            muted: false,
            solo: false,
            output: OutputRoute::Pair(0),
        };
        engine.cue(Arc::new(song), &[track]).expect("preparar");
        engine.play().expect("tocar");
    }

    fn state<D>(worker: &Worker<D>) -> OutputState {
        lock(&worker.monitor.status).state
    }

    #[test]
    fn a_lost_output_comes_back_paused_where_it_stopped() {
        let devices = FakeDevices::new();
        let mut worker = worker(&devices);
        worker.open_output(request()).expect("abrir");
        play_song(&worker.engine);
        devices.run(1000);
        let mut now = Instant::now();
        worker.check_output(now);

        // Desconectada: nenhum erro, só o silêncio do driver.
        lock(&devices.0).present = false;
        worker.check_output(now + STALL_LIMIT);
        assert_eq!(state(&worker), OutputState::Open);
        now += STALL_LIMIT + Duration::from_millis(1);
        worker.check_output(now);
        assert_eq!(state(&worker), OutputState::Reconnecting);
        assert!(!devices.is_open());
        assert_eq!(worker.engine.play(), Err(EngineError::NoOutput));

        worker.reconnect(now);
        assert_eq!(lock(&devices.0).requests.len(), 1, "cedo demais");
        now += RETRY_DELAYS[0];
        worker.reconnect(now);
        assert_eq!(state(&worker), OutputState::Reconnecting);
        assert_eq!(lock(&devices.0).requests.len(), 2);

        lock(&devices.0).present = true;
        // A espera seguinte conta a partir do fim da tentativa.
        worker.reconnect(now + RETRY_DELAYS[1] + Duration::from_secs(1));
        assert_eq!(state(&worker), OutputState::Open);
        assert_eq!(lock(&worker.monitor.status).reconnections, 1);
        let last = lock(&devices.0).requests.last().cloned();
        assert_eq!(last.expect("pedido").buffer_frames, None);

        devices.run(500);
        let status = worker.engine.status();
        assert_eq!(status.state, TransportState::Paused);
        assert_eq!(status.position_frames, 1000);
        worker.engine.play().expect("retomar");
        devices.run(500);
        assert_eq!(worker.engine.status().position_frames, 1500);
    }

    #[test]
    fn a_reset_request_reopens_the_output_but_a_warning_does_not() {
        let devices = FakeDevices::new();
        let mut worker = worker(&devices);
        worker.open_output(request()).expect("abrir");
        devices.run(64);
        let now = Instant::now();
        for (kind, expected) in [
            (ErrorKind::RealtimeDenied, OutputState::Open),
            (ErrorKind::StreamInvalidated, OutputState::Reconnecting),
        ] {
            let mut shared = lock(&devices.0);
            shared.device.as_mut().expect("dispositivo").fail(kind);
            drop(shared);
            worker.check_output(now);
            assert_eq!(state(&worker), expected);
        }

        worker.reconnect(now + RETRY_DELAYS[0]);
        assert_eq!(state(&worker), OutputState::Open);
    }

    #[test]
    fn closing_gives_up_on_a_lost_output() {
        let devices = FakeDevices::new();
        let mut worker = worker(&devices);
        worker.open_output(request()).expect("abrir");
        play_song(&worker.engine);
        devices.run(1000);
        worker.lose_output("teste".into(), Instant::now());
        assert_eq!(worker.engine.status().position_frames, 1000);

        worker.close_output(false).expect("fechar");
        worker.reconnect(Instant::now() + Duration::from_secs(60));

        assert_eq!(state(&worker), OutputState::Closed);
        assert_eq!(worker.engine.status().position_frames, 0);
        assert!(!devices.is_open());
    }

    #[test]
    fn a_hung_driver_is_reported_and_a_late_output_is_closed() {
        let devices = FakeDevices::new();
        let (release, hang) = mpsc::channel();
        lock(&devices.0).hang = Some(hang);
        let limits = Limits {
            open: Duration::from_millis(50),
            ..LIMITS
        };
        let control = AudioControl::spawn_with(Engine::default(), devices.clone(), limits)
            .expect("criar a thread");

        let refused = |result| matches!(result, Err(AudioControlError::NotResponding));
        assert!(refused(control.open_output(request()).map(|_| ())));
        assert_eq!(control.output_status().state, OutputState::NotResponding);
        assert!(refused(control.close_output()));

        release.send(()).expect("liberar o driver");
        // Atendido só depois que a abertura atrasada termina.
        while control.monitor.is_stuck() {
            thread::sleep(Duration::from_millis(1));
        }
        control.close_output().expect("fechar");
        assert!(!devices.is_open());
        assert_eq!(control.output_status().state, OutputState::Closed);
        control.open_output(request()).expect("abrir de novo");
        assert_eq!(control.output_status().state, OutputState::Open);
    }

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

    /// Roteiro manual: toca um tom baixo e relata cada mudança da saída enquanto alguém muda o buffer
    /// no painel do driver ou desconecta a interface. Retoma a música 3 s depois de cada recuperação.
    ///
    /// `cargo test --release -- --ignored --nocapture recovery`
    ///
    /// Variáveis: `STAGELOCK_DEVICE`, `STAGELOCK_MINUTES` e `STAGELOCK_APP`, o caminho do executável
    /// do app, usado para consultar os drivers ASIO.
    #[test]
    #[ignore = "exige uma interface de áudio e uma pessoa"]
    fn recovery_on_real_hardware() {
        let minutes = std::env::var("STAGELOCK_MINUTES").map_or(3, |n| n.parse().expect("minutos"));
        let request = OutputRequest {
            device_id: std::env::var("STAGELOCK_DEVICE").expect("defina STAGELOCK_DEVICE"),
            sample_rate: RATE,
            buffer_frames: None,
        };
        let engine = Engine::default();
        let control = AudioControl::spawn(engine.clone()).expect("criar a thread");
        println!("{:?}", control.open_output(request).expect("abrir"));
        let frames = RATE as usize * 60 * (minutes as usize + 1);
        let step = std::f32::consts::TAU / 100.0;
        let tone = (0..frames).map(|i| ((i % 100) as f32 * step).sin() * 0.03);
        play(&engine, tone.collect());

        let start = Instant::now();
        let mut last = (OutputState::Closed, TransportState::Stopped, None);
        let mut resume_at = None;
        while start.elapsed() < Duration::from_secs(minutes * 60) {
            thread::sleep(Duration::from_millis(50));
            let output = control.output_status();
            let transport = engine.status();
            let current = (output.state, transport.state, output.last_error.clone());
            if current != last {
                let buffer = output.info.and_then(|info| info.buffer_frames);
                println!(
                    "{:6.1} s  {:?}, {:?} em {:.2} s, buffer {buffer:?}, {:?}",
                    start.elapsed().as_secs_f32(),
                    output.state,
                    transport.state,
                    transport.position_frames as f64 / f64::from(RATE),
                    output.last_error,
                );
                last = current;
            }
            let waiting =
                output.state == OutputState::Open && transport.state == TransportState::Paused;
            resume_at = waiting
                .then(|| resume_at.unwrap_or_else(|| Instant::now() + Duration::from_secs(3)));
            if resume_at.is_some_and(|at| Instant::now() >= at) {
                engine.play().expect("retomar");
                resume_at = None;
            }
        }
        let status = control.output_status();
        println!("{} recuperações, {:?}", status.reconnections, status.health);
        control.shutdown();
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
            engine: Engine::default(),
            monitor: Arc::default(),
        };

        assert!(matches!(
            control.list_devices(),
            Err(AudioControlError::Stopped)
        ));
    }
}
