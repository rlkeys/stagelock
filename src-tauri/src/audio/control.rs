//! `audio-control` thread: owns all access to `cpal`, from the start to the end of the app.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvError, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use cpal::ErrorKind;
#[cfg(windows)]
use cpal::HostId;
use serde::Serialize;

use super::EngineInfo;
#[cfg(windows)]
use super::asio_probe;
use super::awake::KeepAwake;
use super::device::{self, DeviceList};
use super::engine::health::HealthStatus;
use super::engine::output::{self, OpenOutput, OutputError, OutputInfo, OutputRequest};
use super::engine::{Engine, EngineError, Renderer};
use crate::message::{Explain, Message};

/// How often replaced songs are freed and the open output is checked.
const HOUSEKEEPING: Duration = Duration::from_millis(100);
/// A hung driver must not keep the app from closing.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);
/// How often those waiting for a reply check whether the thread is stuck.
const STUCK_CHECK: Duration = Duration::from_millis(100);
/// Time without the clock advancing after which the output is considered lost: a disconnected
/// interface may simply stop asking for audio, without reporting an error.
const STALL_LIMIT: Duration = Duration::from_secs(1);
/// The same, up to the first buffer: some drivers take a while to start.
const START_LIMIT: Duration = Duration::from_secs(5);
/// Wait before each attempt to reopen a lost output. The last one repeats.
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

#[derive(Debug, thiserror::Error)]
pub enum AudioControlError {
    #[error("could not create the audio control thread: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("the audio control thread has ended")]
    Stopped,
    #[error("the audio driver is not responding; if this persists, restart StageLock")]
    NotResponding,
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error(transparent)]
    Output(#[from] OutputError),
}

impl Explain for AudioControlError {
    fn explain(&self) -> Message {
        match self {
            Self::Spawn(_) | Self::Stopped => Message::new("control.stopped", self),
            Self::NotResponding => Message::new("control.notResponding", self),
            Self::Engine(error) => error.explain(),
            Self::Output(error) => error.explain(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum OutputState {
    #[default]
    Closed,
    Opening,
    Open,
    /// The output failed and the app is trying to reopen it.
    Reconnecting,
    /// The driver hung during an operation.
    NotResponding,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputStatus {
    pub state: OutputState,
    /// Last open output.
    pub info: Option<OutputInfo>,
    /// Reason for the most recent failure.
    pub last_error: Option<Message>,
    /// How many times the output has been recovered since the app started.
    pub reconnections: u32,
    /// `None` without an open output.
    pub health: Option<HealthStatus>,
}

/// Time limit of each operation that depends on the driver.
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

/// What `audio-control` reports to the others. Still readable if it hangs.
#[derive(Default)]
struct Monitor {
    /// When the operation in progress will be considered stuck.
    deadline: Mutex<Option<Instant>>,
    status: Mutex<OutputStatus>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Monitor {
    /// Runs something that may hang inside a driver.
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

/// Reply to a request. The requester may give up, and the replier will know.
struct Reply<T> {
    sender: Sender<T>,
    /// Set by whichever comes first: the reply or the withdrawal.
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

    /// False if the requester has already given up.
    fn send(self, value: T) -> bool {
        !self.settled.swap(true, Ordering::AcqRel) && self.sender.send(value).is_ok()
    }
}

impl<T> PendingReply<T> {
    /// Waits while `audio-control` is working. Only the time of the current operation counts:
    /// waiting in line behind a slow listing is not a failure.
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
                    // The reply was sent at this very moment.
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
    /// No one waits for the result: it is in the output status.
    RestoreOutput {
        request: OutputRequest,
    },
    CloseOutput {
        /// Closes even during playback.
        force: bool,
        reply: Reply<Result<(), AudioControlError>>,
    },
}

/// Access to the `audio-control` thread, which lives as long as any copy of this value.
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

    /// Output state. Never blocks, even with a hung driver.
    pub fn output_status(&self) -> OutputStatus {
        let mut status = lock(&self.monitor.status).clone();
        if self.monitor.is_stuck() {
            status.state = OutputState::NotResponding;
        }
        status.health = self.engine.output_health();
        status
    }

    /// Blocks until the listing finishes, which may take seconds with slow ASIO drivers.
    pub fn list_devices(&self) -> Result<DeviceList, AudioControlError> {
        self.request(|reply| Command::ListDevices { reply })
    }

    /// Blocks until the device opens or fails. Replaces the current output, if it is not playing.
    pub fn open_output(&self, request: OutputRequest) -> Result<OutputInfo, AudioControlError> {
        self.request(|reply| Command::OpenOutput { request, reply })?
    }

    /// Opens the interface of the last session, without waiting for it. Tries only once.
    pub fn restore_output(&self, request: OutputRequest) {
        if self
            .commands
            .send(Command::RestoreOutput { request })
            .is_err()
        {
            tracing::error!("the audio control thread has ended");
        }
    }

    /// Also gives up on recovering a lost output.
    pub fn close_output(&self) -> Result<(), AudioControlError> {
        self.request(|reply| Command::CloseOutput {
            force: false,
            reply,
        })?
    }

    /// Releases the device before the app exits: some ASIO drivers get stuck if the process ends
    /// with the stream open.
    pub fn shutdown(&self) {
        let (reply, pending) = reply_channel();
        let command = Command::CloseOutput { force: true, reply };
        if self.commands.send(command).is_ok()
            && pending.receiver.recv_timeout(SHUTDOWN_TIMEOUT).is_err()
        {
            tracing::warn!("the audio output did not close in time");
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

/// Access to the devices, replaced in tests.
trait Devices {
    /// Checks that the device responds, without risking the app. Has its own time limit.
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
            asio_probe::check_driver(id.id())?;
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
    output: OpenOutput,
    request: OutputRequest,
    /// Last time the device clock advanced, and how far.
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

/// State of the `audio-control` thread.
struct Worker<D> {
    engine: Engine,
    devices: D,
    monitor: Arc<Monitor>,
    limits: Limits,
    connection: Connection,
    /// Exists while an output is open or being recovered.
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

    /// Ignores requests from those who have already given up waiting.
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
                    // The requester already got an error: the output must not stay open without
                    // anyone knowing.
                    tracing::warn!("the output opened too late and will be closed");
                    self.discard_late_output();
                }
            }
            Command::RestoreOutput { request } => {
                if let Err(error) = self.open_output(request) {
                    tracing::warn!(%error, "the interface of the last session did not open");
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
            tracing::warn!(%error, "could not close the output");
        }
        lock(&self.monitor.status).last_error = Some(AudioControlError::NotResponding.into());
    }

    /// Frees replaced songs and checks that the output is still working.
    fn check_output(&mut self, now: Instant) {
        let Connection::Open(open) = &mut self.connection else {
            return;
        };
        self.engine.collect_unused();
        let mut failure = None;
        while let Ok(error) = open.output.errors.pop() {
            tracing::warn!(%error, "audio output error");
            if is_fatal(error.kind()) {
                let message = Message::new("output.failed", &error);
                failure = Some(message.with("detail", error.to_string()));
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
            failure = Some(Message::new(
                "output.stalled",
                "the interface stopped asking for audio",
            ));
        }
        if let Some(reason) = failure {
            self.lose_output(reason, now);
        }
    }

    fn lose_output(&mut self, reason: Message, now: Instant) {
        let Connection::Open(open) = std::mem::replace(&mut self.connection, Connection::Closed)
        else {
            return;
        };
        tracing::error!(%reason, "audio output lost");
        {
            let mut status = lock(&self.monitor.status);
            status.state = OutputState::Reconnecting;
            status.last_error = Some(reason);
        }
        self.engine.release_output();
        self.monitor.watch(self.limits.close, || {
            self.engine.close_lost_output(open.output);
        });
        let request = open.request.for_reopening();
        self.connection = Connection::Lost(LostConnection::new(request, 0, now));
    }

    /// Tries to reopen a lost output, if it is time.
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
                tracing::warn!(%error, attempts, "the audio output is not back yet");
                lock(&self.monitor.status).last_error = Some(error.into());
                // The attempt may have taken a while: the wait counts from its end.
                let after = now.max(Instant::now());
                self.connection = Connection::Lost(LostConnection::new(request, attempts, after));
            }
        }
    }

    fn open_output(&mut self, request: OutputRequest) -> Result<OutputInfo, AudioControlError> {
        if matches!(self.connection, Connection::Open(_)) {
            self.close_output(false)?;
        }
        // If the previous output was lost, the song stays paused where it stopped.
        self.connection = Connection::Closed;
        lock(&self.monitor.status).state = OutputState::Opening;
        let result = self.connect(request);
        if let Err(error) = &result {
            let mut status = lock(&self.monitor.status);
            status.state = OutputState::Closed;
            status.last_error = Some(error.explain());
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
        let info = output.info.clone();
        tracing::info!(?info, "audio output opened");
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
                tracing::info!("audio output closed");
            }
        }
        let mut status = lock(&self.monitor.status);
        status.state = OutputState::Closed;
        // Closed on purpose: an old failure is not the reason.
        status.last_error = None;
        Ok(())
    }

    fn list_devices(&mut self) -> DeviceList {
        let start = Instant::now();
        let mut list = DeviceList::default();
        for host in cpal::available_hosts() {
            list.append(match host {
                #[cfg(windows)]
                HostId::Asio => {
                    // Each driver is queried in another process, with its own time limit.
                    let stream_open = matches!(&self.connection, Connection::Open(open)
                        if open.output.info.host == HostId::Asio.name());
                    self.asio.list(stream_open, asio_probe::list_drivers)
                }
                _ => self
                    .monitor
                    .watch(self.limits.list, || device::list_host(host)),
            });
        }
        for issue in &list.issues {
            tracing::warn!(?issue, "audio device unavailable");
        }
        tracing::info!(
            devices = list.devices.len(),
            elapsed = ?start.elapsed(),
            "audio devices listed"
        );
        list
    }
}

/// Whether the output has stopped working. Other errors are warnings.
fn is_fatal(kind: ErrorKind) -> bool {
    !matches!(
        kind,
        ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged
    )
}

/// Last ASIO listing, reused while an ASIO stream is open: querying the drivers at that point could
/// interrupt playback.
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
                message: Message::new(
                    "devices.asioInUse",
                    "close the ASIO output to list the drivers",
                ),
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
    use crate::audio::loader::pcm::Pcm;
    use crate::audio::loader::{Song, Stem};

    const RATE: u32 = 48_000;

    #[derive(Default)]
    struct Shared {
        /// The device is connected.
        present: bool,
        device: Option<SimulatedDevice>,
        requests: Vec<OutputRequest>,
        /// While there is a value, opening blocks until the other side releases it.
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
            shared.device.as_mut().expect("device").run(frames);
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
                Err(OutputError::NotFound)
            }
        }

        fn open(
            &mut self,
            request: &OutputRequest,
            renderer: Renderer,
        ) -> Result<OpenOutput, OutputError> {
            let hang = lock(&self.0).hang.take();
            if let Some(release) = hang {
                // The test may end without releasing it.
                let _ = release.recv();
            }
            let (output, device) = simulated::open(request, renderer);
            lock(&self.0).device = Some(device);
            Ok(output)
        }
    }

    fn request() -> OutputRequest {
        OutputRequest {
            device_id: "asio:Test".into(),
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
                channels: vec![Pcm::Float(samples)],
                unknown_delay: false,
            }],
            rejected_files: Vec::new(),
            pin: Default::default(),
        };
        let track = TrackSettings {
            gain: 1.0,
            muted: false,
            solo: false,
            output: OutputRoute::Pair(0),
        };
        engine.cue_song(Arc::new(song), &[track]).expect("cue");
        engine.play().expect("play");
    }

    fn state<D>(worker: &Worker<D>) -> OutputState {
        lock(&worker.monitor.status).state
    }

    #[test]
    fn a_lost_output_comes_back_paused_where_it_stopped() {
        let devices = FakeDevices::new();
        let mut worker = worker(&devices);
        worker.open_output(request()).expect("open");
        play_song(&worker.engine);
        devices.run(1000);
        let mut now = Instant::now();
        worker.check_output(now);

        // Disconnected: no error, only silence from the driver.
        lock(&devices.0).present = false;
        worker.check_output(now + STALL_LIMIT);
        assert_eq!(state(&worker), OutputState::Open);
        now += STALL_LIMIT + Duration::from_millis(1);
        worker.check_output(now);
        assert_eq!(state(&worker), OutputState::Reconnecting);
        assert!(!devices.is_open());
        assert_eq!(worker.engine.play(), Err(EngineError::NoOutput));

        worker.reconnect(now);
        assert_eq!(lock(&devices.0).requests.len(), 1, "too early");
        now += RETRY_DELAYS[0];
        worker.reconnect(now);
        assert_eq!(state(&worker), OutputState::Reconnecting);
        assert_eq!(lock(&devices.0).requests.len(), 2);

        lock(&devices.0).present = true;
        // The next wait counts from the end of the attempt.
        worker.reconnect(now + RETRY_DELAYS[1] + Duration::from_secs(1));
        assert_eq!(state(&worker), OutputState::Open);
        assert_eq!(lock(&worker.monitor.status).reconnections, 1);
        let last = lock(&devices.0).requests.last().cloned();
        assert_eq!(last.expect("request").buffer_frames, None);

        devices.run(500);
        let status = worker.engine.status();
        assert_eq!(status.state, TransportState::Paused);
        assert_eq!(status.position_frames, 1000);
        worker.engine.play().expect("resume");
        devices.run(500);
        assert_eq!(worker.engine.status().position_frames, 1500);
    }

    #[test]
    fn a_reset_request_reopens_the_output_but_a_warning_does_not() {
        let devices = FakeDevices::new();
        let mut worker = worker(&devices);
        worker.open_output(request()).expect("open");
        devices.run(64);
        let now = Instant::now();
        for (kind, expected) in [
            (ErrorKind::RealtimeDenied, OutputState::Open),
            (ErrorKind::StreamInvalidated, OutputState::Reconnecting),
        ] {
            let mut shared = lock(&devices.0);
            shared.device.as_mut().expect("device").fail(kind);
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
        worker.open_output(request()).expect("open");
        play_song(&worker.engine);
        devices.run(1000);
        worker.lose_output(Message::new("test.lost", "test"), Instant::now());
        assert_eq!(worker.engine.status().position_frames, 1000);

        worker.close_output(false).expect("close");
        worker.reconnect(Instant::now() + Duration::from_secs(60));

        assert_eq!(state(&worker), OutputState::Closed);
        assert_eq!(worker.engine.status().position_frames, 0);
        assert!(!devices.is_open());
    }

    #[test]
    fn the_interface_of_the_last_session_is_only_opened_if_available() {
        let devices = FakeDevices::new();
        let mut worker = worker(&devices);
        let restore = || Command::RestoreOutput { request: request() };

        lock(&devices.0).present = false;
        worker.handle(restore());
        assert_eq!(state(&worker), OutputState::Closed);
        let error = lock(&worker.monitor.status).last_error.clone();
        assert_eq!(error, Some(OutputError::NotFound.explain()));
        worker.reconnect(Instant::now() + Duration::from_secs(60));
        assert_eq!(lock(&devices.0).requests, [request()], "tried again");

        lock(&devices.0).present = true;
        worker.handle(restore());
        assert_eq!(state(&worker), OutputState::Open);
        assert!(devices.is_open());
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
            .expect("create the thread");

        let refused = |result| matches!(result, Err(AudioControlError::NotResponding));
        assert!(refused(control.open_output(request()).map(|_| ())));
        assert_eq!(control.output_status().state, OutputState::NotResponding);
        assert!(refused(control.close_output()));

        release.send(()).expect("release the driver");
        // Only served after the late opening finishes.
        while control.monitor.is_stuck() {
            thread::sleep(Duration::from_millis(1));
        }
        control.close_output().expect("close");
        assert!(!devices.is_open());
        assert_eq!(control.output_status().state, OutputState::Closed);
        control.open_output(request()).expect("open again");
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
                message: Message::new("test.failed", "failed"),
            }],
        };
        let mut inventory = AsioInventory::default();

        let unknown = inventory.list(true, || panic!("must not query drivers"));
        assert_eq!(unknown.issues.len(), 1);
        assert_eq!(inventory.list(false, || found.clone()), found);
        assert_eq!(
            inventory.list(true, || panic!("must not query drivers")),
            found
        );
        assert_eq!(
            inventory.list(false, DeviceList::default),
            DeviceList::default()
        );
    }

    /// Manual test: plays a quiet tone and reports every output change while someone changes the
    /// buffer in the driver panel or disconnects the interface. Resumes the song 3 s after each
    /// recovery.
    ///
    /// `cargo test --release -- --ignored --nocapture recovery`
    ///
    /// Variables: `STAGELOCK_DEVICE`, `STAGELOCK_MINUTES` and `STAGELOCK_APP`, the path to the app
    /// executable, used to query the ASIO drivers.
    #[test]
    #[ignore = "requires an audio interface and a person"]
    fn recovery_on_real_hardware() {
        let minutes = std::env::var("STAGELOCK_MINUTES").map_or(3, |n| n.parse().expect("minutes"));
        let request = OutputRequest {
            device_id: std::env::var("STAGELOCK_DEVICE").expect("set STAGELOCK_DEVICE"),
            sample_rate: RATE,
            buffer_frames: None,
        };
        let engine = Engine::default();
        let control = AudioControl::spawn(engine.clone()).expect("create the thread");
        println!("{:?}", control.open_output(request).expect("open"));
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
                engine.play().expect("resume");
                resume_at = None;
            }
        }
        let status = control.output_status();
        println!("{} recoveries, {:?}", status.reconnections, status.health);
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
