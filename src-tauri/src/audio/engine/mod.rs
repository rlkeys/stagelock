//! Motor de playback: transporte, relógio mestre e saída de áudio.
//!
//! Os comandos de transporte vão direto à callback por uma fila lock-free. Não passam pela
//! `audio-control`, que pode ficar segundos ocupada listando dispositivos.

pub mod clock;
pub mod health;
pub mod life_tone;
pub mod mixer;
pub mod output;
mod render;
pub mod timeline;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use rtrb::{Consumer, Producer, RingBuffer};
use serde::Serialize;

use super::click::ClickTrack;
use super::click::sound::ClickSounds;
use super::click::tempo::BeatGrid;
use super::loader::Song;
use clock::{EngineClock, SongId, Transport, TransportState};
use health::{HealthStatus, OutputStats};
use life_tone::{LEVEL_DB, LifeTone, LifeToneFault, LifeToneSettings, ToneGenerator};
use mixer::{Deck, MAX_GAIN, MixControls, OutputRoute, TrackSettings};
use output::{OpenOutput, OutputError};
pub use render::Renderer;
use render::{Command, Retired, Upcoming};
use timeline::{Action, AtEnd, Repeat, Timeline, TimelineError};

const COMMAND_QUEUE: usize = 64;
const RETIRED_QUEUE: usize = 8;
/// Antecedência de um salto, para a ordem chegar à callback a tempo.
const JUMP_NOTICE_MS: u64 = 100;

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
    #[error("a música não tem click")]
    NoClick,
    #[error("a música não tem mapa de andamento")]
    NoTempoMap,
    #[error("volume inválido no click")]
    ClickGain,
    #[error("a saída escolhida para o click não existe nesta interface")]
    ClickRoute,
    #[error("a saída {} é exclusiva do Tom de Vida", .0 + 1)]
    ReservedOutput(u16),
    #[error("a saída {} já está em uso; o Tom de Vida precisa de uma só para ele", .0 + 1)]
    OutputInUse(u16),
    #[error("a saída escolhida para o Tom de Vida não existe nesta interface")]
    ToneRoute,
    #[error("o nível do Tom de Vida precisa estar entre {} e {} dBFS", LEVEL_DB.start(), LEVEL_DB.end())]
    ToneLevel,
    #[error("a saída de áudio não está respondendo")]
    NotResponding,
    #[error("a música já mudou")]
    SongChanged,
    #[error("o destino está fora da música")]
    OutOfSong,
    #[error("o ponto do salto já passou ou está perto demais")]
    TooLate,
    #[error(transparent)]
    Timeline(#[from] TimelineError),
    #[error("pare a reprodução antes de trocar ou fechar a saída de áudio")]
    Playing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransportStatus {
    pub state: TransportState,
    /// Identifica a música nos comandos. `None` sem música preparada.
    pub song: Option<SongId>,
    pub position_frames: u64,
    /// Relógio mestre: frames entregues ao dispositivo.
    pub device_frames: u64,
    /// `None` sem saída aberta.
    pub sample_rate: Option<u32>,
    /// `None` sem música preparada.
    pub song_frames: Option<u64>,
    /// Silêncio que falta para a próxima música, no estado `waiting`.
    pub wait_frames: u64,
    /// Está em um trecho que vai se repetir.
    pub repeating: bool,
    pub jump_scheduled: bool,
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
    /// `None` se a música não tem click.
    pub click: Option<ClickStatus>,
    /// Amostras cortadas em cada saída física desde que a interface foi aberta.
    pub clipped_samples: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClickStatus {
    pub settings: TrackSettings,
    /// Como em `TrackStatus`.
    pub output_available: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LifeToneStatus {
    /// `None` se está desligado.
    pub settings: Option<LifeToneSettings>,
    /// O que o silenciou, até ser rearmado.
    pub fault: Option<LifeToneFault>,
    /// Se está sendo enviado à interface.
    pub sounding: bool,
}

/// Situação do motor para o watchdog.
pub struct Probe {
    pub accepts_commands: bool,
    /// `None` sem saída aberta.
    pub health: Option<HealthStatus>,
}

/// Controle do motor, compartilhado entre os comandos da UI e a `audio-control`.
#[derive(Clone, Default)]
pub struct Engine(Arc<Shared>);

#[derive(Default)]
struct Shared {
    clock: Arc<EngineClock>,
    /// Nunca usado pela callback. Serializa quem envia comandos, pois a fila aceita um só produtor.
    control: Mutex<Control>,
    life_tone: Arc<LifeTone>,
}

/// Click de uma música, para `Engine::setup`.
pub struct ClickSetup {
    pub grid: BeatGrid,
    pub sounds: Arc<ClickSounds>,
    pub settings: TrackSettings,
}

/// Música com os ajustes das pistas e a linha do tempo, pronta para o motor.
pub struct SongSetup {
    song: Arc<Song>,
    /// Compartilhados com a callback.
    controls: Arc<MixControls>,
    timeline: Arc<Timeline>,
    click: Option<Arc<ClickTrack>>,
    /// Número dado por quem montou a música, para reconhecê-la depois.
    tag: u32,
}

impl SongSetup {
    /// Vale mesmo com a música tocando.
    pub fn set_at_end(&self, at_end: AtEnd) {
        self.timeline.set_at_end(at_end);
    }

    /// Se o click da música, havendo um, usa estes sons.
    pub fn uses_sounds(&self, sounds: &Arc<ClickSounds>) -> bool {
        let mut click = self.click.iter();
        click.all(|click| Arc::ptr_eq(&click.sounds, sounds))
    }

    fn uses_output(&self, output: u16) -> bool {
        let click = self.click.iter().flat_map(|click| click.controls.iter());
        let mut tracks = self.controls.iter().chain(click);
        tracks.any(|track| track.output.covers(output))
    }

    pub fn stem_name(&self, index: usize) -> Option<&str> {
        self.song.stems.get(index).map(|stem| stem.name.as_str())
    }
}

#[derive(Clone)]
struct Item {
    id: SongId,
    setup: Arc<SongSetup>,
}

impl Item {
    fn deck(&self) -> Deck {
        Deck::new(
            self.id,
            Arc::clone(&self.setup.song),
            Arc::clone(&self.setup.controls),
            Arc::clone(&self.setup.timeline),
            self.setup.click.clone(),
        )
    }
}

/// Lista de próximas músicas que a callback ainda pode usar.
struct SentList {
    serial: u64,
    items: Vec<Item>,
}

struct Control {
    output: Option<Link>,
    retired: Option<Consumer<Retired>>,
    /// Devolvido pela callback, para ser desalocado sem segurar o lock.
    unused: Vec<Retired>,
    current: Option<Item>,
    queue: Vec<Item>,
    /// Há músicas depois da fila que ainda não estão prontas.
    more_pending: bool,
    /// A callback ainda não recebeu a fila atual.
    queue_changed: bool,
    /// Da mais antiga para a mais nova.
    sent: Vec<SentList>,
    last_serial: u64,
    next_id: SongId,
    life_tone: Option<LifeToneSettings>,
    outputs_opened: u64,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            output: None,
            retired: None,
            unused: Vec::new(),
            current: None,
            queue: Vec::new(),
            more_pending: false,
            queue_changed: false,
            sent: Vec::new(),
            last_serial: 0,
            next_id: SongId::FIRST,
            life_tone: None,
            outputs_opened: 0,
        }
    }
}

impl Control {
    fn plays_at(&self, sample_rate: u32) -> bool {
        let song = self.current.as_ref().map(|item| &item.setup.song);
        song.is_some_and(|song| song.sample_rate == sample_rate)
    }

    fn item(&mut self, setup: &Arc<SongSetup>) -> Item {
        let id = self.next_id;
        self.next_id = id.next();
        Item {
            id,
            setup: Arc::clone(setup),
        }
    }

    /// Acompanha as músicas que a callback trocou sozinha.
    /// Devolve a situação do transporte em que se baseou.
    fn sync(&mut self, clock: &EngineClock) -> Transport {
        // Lido antes da fila: uma lista substituída antes desta leitura já foi devolvida.
        let now = clock.now();
        let playing = now.song;
        if let Some(retired) = &mut self.retired {
            while let Ok(unused) = retired.pop() {
                if let Retired::Upcoming(list) = &unused {
                    self.sent.retain(|sent| sent.serial != list.serial);
                }
                self.unused.push(unused);
            }
        }
        if playing != self.current.as_ref().map(|item| item.id) {
            // A lista mais antiga é a que está em uso; as demais ainda não foram lidas.
            let found = self.sent.iter().find_map(|list| {
                let index = list
                    .items
                    .iter()
                    .position(|item| Some(item.id) == playing)?;
                list.items.get(..=index)
            });
            // Sem ela, a callback ainda não recebeu a última troca.
            if let Some(played) = found {
                self.current = played.last().cloned();
                self.queue
                    .retain(|item| played.iter().all(|played| played.id != item.id));
                // Substituir a lista também libera a memória das músicas que ela já tocou.
                self.queue_changed = true;
            }
        }
        if self.queue_changed {
            self.send_queue();
        }
        now
    }

    fn upcoming(&mut self) -> Option<Box<Upcoming>> {
        let after = self.current.as_ref()?.id;
        self.last_serial += 1;
        let decks = self.queue.iter().map(Item::deck).collect();
        let list = Upcoming::new(self.last_serial, after, decks, self.more_pending);
        Some(Box::new(list))
    }

    /// Se a fila de comandos estiver cheia, tenta de novo na próxima chamada.
    fn send_queue(&mut self) {
        if self.output.is_none() {
            return;
        }
        let Some(upcoming) = self.upcoming() else {
            return;
        };
        let sent = self
            .output
            .as_mut()
            .map(|o| o.send(Command::Queue(upcoming)));
        if sent == Some(Ok(())) {
            self.remember_sent();
        }
    }

    fn remember_sent(&mut self) {
        self.queue_changed = false;
        self.sent.push(SentList {
            serial: self.last_serial,
            items: self.queue.clone(),
        });
    }

    /// `missing` é o erro se a saída não existir na interface aberta.
    fn check_route(&self, route: OutputRoute, missing: EngineError) -> Result<(), EngineError> {
        let output = self.output.as_ref().ok_or(EngineError::NoOutput)?;
        if !route.is_valid() || !route.exists_on(output.stats.clips.channels()) {
            return Err(missing);
        }
        match self.life_tone {
            Some(tone) if route.covers(tone.output) => {
                Err(EngineError::ReservedOutput(tone.output))
            }
            _ => Ok(()),
        }
    }

    /// A saída e a música atual, se for esta.
    fn output_for(&mut self, song: SongId) -> Result<(&mut Link, &Item), EngineError> {
        let output = self.output.as_mut().ok_or(EngineError::NoOutput)?;
        let item = self.current.as_ref().ok_or(EngineError::NoSong)?;
        if item.id != song {
            return Err(EngineError::SongChanged);
        }
        Ok((output, item))
    }
}

struct Link {
    commands: Producer<Command>,
    sample_rate: u32,
    stats: Arc<OutputStats>,
}

impl Link {
    fn check_rate(&self, song: &Song) -> Result<(), EngineError> {
        if song.sample_rate == self.sample_rate {
            return Ok(());
        }
        Err(EngineError::SampleRate {
            song: song.sample_rate,
            output: self.sample_rate,
        })
    }

    fn send(&mut self, command: Command) -> Result<(), EngineError> {
        self.commands
            .push(command)
            .map_err(|_| EngineError::NotResponding)
    }
}

impl Engine {
    fn control(&self) -> MutexGuard<'_, Control> {
        self.synced().0
    }

    fn synced(&self) -> (MutexGuard<'_, Control>, Transport) {
        let control = self.0.control.lock();
        let mut control = control.unwrap_or_else(PoisonError::into_inner);
        let now = control.sync(&self.0.clock);
        (control, now)
    }

    /// Desaloca o que a callback devolveu e envia as mudanças pendentes da fila. Chamar
    /// periodicamente, fora da callback.
    pub fn collect_unused(&self) {
        let unused = std::mem::take(&mut self.control().unused);
        // Liberar gigabytes pode demorar: o lock já foi solto.
        drop(unused);
    }

    /// Abre o dispositivo e passa a enviar os comandos a ele. A saída anterior já deve ter sido
    /// fechada. Só a `audio-control` guarda o resultado; feche com `close_output`.
    pub fn open_output(
        &self,
        sample_rate: u32,
        open: impl FnOnce(Renderer) -> Result<OpenOutput, OutputError>,
    ) -> Result<OpenOutput, OutputError> {
        let (renderer, commands) = self.prepare(sample_rate);
        let device = open(renderer)?;
        self.connect(commands, sample_rate, Arc::clone(&device.stats));
        Ok(device)
    }

    /// Fecha o dispositivo. Antes, use `disconnect`.
    pub fn close_output(&self, output: OpenOutput) {
        drop(output);
        self.rewind();
        self.collect_unused();
    }

    /// Fecha um dispositivo que falhou. A música que tocava fica pausada onde parou.
    pub fn close_lost_output(&self, output: OpenOutput) {
        drop(output);
        let now = self.0.clock.now();
        if now.state.is_running() {
            self.0.clock.set_transport(Transport {
                state: TransportState::Paused,
                ..now
            });
        }
        self.collect_unused();
    }

    /// Volta ao início sem a callback, que é quem atualiza o transporte com a saída aberta.
    pub fn rewind(&self) {
        let control = self.control();
        self.rewind_to(control.current.as_ref());
    }

    fn rewind_to(&self, current: Option<&Item>) {
        self.0.clock.set_transport(Transport {
            state: TransportState::Stopped,
            song: current.map(|item| item.id),
            position: 0,
        });
    }

    /// Cria o processamento de uma nova saída, com a música atual e a fila, se servirem para a
    /// taxa. A posição deixada por uma saída que falhou é mantida.
    fn prepare(&self, sample_rate: u32) -> (Renderer, Producer<Command>) {
        let (commands, command_receiver) = RingBuffer::new(COMMAND_QUEUE);
        let (retired_sender, retired) = RingBuffer::new(RETIRED_QUEUE);
        let mut control = self.control();
        // `control` já recolheu tudo da saída anterior.
        control.retired = Some(retired);
        control.sent.clear();
        // Em outra taxa a música não serve, mas só é descartada se a saída abrir de fato.
        let usable = control.plays_at(sample_rate);
        let upcoming = if usable { control.upcoming() } else { None };
        if upcoming.is_some() {
            control.remember_sent();
        }
        let renderer = Renderer::new(
            command_receiver,
            retired_sender,
            Arc::clone(&self.0.clock),
            control
                .current
                .as_ref()
                .filter(|_| usable)
                .map(|item| Box::new(item.deck())),
            upcoming,
            ToneGenerator::new(Arc::clone(&self.0.life_tone), sample_rate),
            sample_rate,
        );
        (renderer, commands)
    }

    fn connect(&self, commands: Producer<Command>, sample_rate: u32, stats: Arc<OutputStats>) {
        let mut control = self.control();
        if !control.plays_at(sample_rate) {
            control.current = None;
            control.queue.clear();
            control.more_pending = false;
            control.queue_changed = false;
        }
        control.outputs_opened += 1;
        control.output = Some(Link {
            commands,
            sample_rate,
            stats,
        });
    }

    /// Deixa de enviar comandos a uma saída que falhou, antes de `close_lost_output`.
    pub fn release_output(&self) {
        self.0.life_tone.trip(LifeToneFault::OutputLost);
        self.control().output = None;
    }

    /// Deixa de enviar comandos, antes de fechar a saída. Recusa durante a reprodução, a menos que
    /// o app esteja encerrando (`force`).
    pub fn disconnect(&self, force: bool) -> Result<(), EngineError> {
        let mut control = self.control();
        if !force && self.0.clock.now().state.is_running() {
            return Err(EngineError::Playing);
        }
        control.output = None;
        Ok(())
    }

    /// Reúne uma música e seus ajustes para `cue` e `set_queue`.
    ///
    /// Exige os ajustes de todas as pistas: a guia e o click nunca passam por uma saída padrão.
    pub fn setup(
        &self,
        song: Arc<Song>,
        tracks: &[TrackSettings],
        actions: &[Action],
        at_end: AtEnd,
        click: Option<ClickSetup>,
        tag: u32,
    ) -> Result<Arc<SongSetup>, EngineError> {
        let control = self.control();
        let output = control.output.as_ref().ok_or(EngineError::NoOutput)?;
        output.check_rate(&song)?;
        if tracks.len() != song.stems.len() {
            return Err(EngineError::TrackCount {
                expected: song.stems.len(),
                given: tracks.len(),
            });
        }
        for (index, track) in tracks.iter().enumerate() {
            check_gain(index, track)?;
            control.check_route(track.output, EngineError::Route(index))?;
        }
        if let Some(click) = &click {
            check_click_gain(&click.settings)?;
            control.check_route(click.settings.output, EngineError::ClickRoute)?;
        }
        let click = click.map(|click| {
            let ClickSetup {
                grid,
                sounds,
                settings,
            } = click;
            Arc::new(ClickTrack::new(grid, sounds, settings, song.sample_rate))
        });
        let timeline = Timeline::new(actions, at_end, song.frames() as u64, song.sample_rate)?;
        Ok(Arc::new(SongSetup {
            song,
            controls: Arc::new(MixControls::new(tracks)),
            timeline: Arc::new(timeline),
            click,
            tag,
        }))
    }

    /// Coloca a música no motor, parada no início, e esvazia a fila. Se outra estiver tocando, ela
    /// sai com um fade.
    pub fn cue(&self, setup: &Arc<SongSetup>) -> Result<SongId, EngineError> {
        let mut control = self.control();
        let item = control.item(setup);
        let output = control.output.as_mut().ok_or(EngineError::NoOutput)?;
        output.check_rate(&setup.song)?;
        output.send(Command::Cue(Box::new(item.deck())))?;
        let id = item.id;
        control.current = Some(item);
        control.queue.clear();
        control.more_pending = false;
        control.queue_changed = false;
        control.sent.clear();
        Ok(id)
    }

    /// Define as músicas que vêm depois da atual, sem afetá-la. `more_pending` avisa que há outras
    /// depois delas, ainda não carregadas.
    ///
    /// Falha se a atual não for mais `after`: quem montou a lista precisa refazê-la.
    pub fn set_queue(
        &self,
        after: SongId,
        setups: &[Arc<SongSetup>],
        more_pending: bool,
    ) -> Result<(), EngineError> {
        let mut control = self.control();
        let (output, _) = control.output_for(after)?;
        for setup in setups {
            output.check_rate(&setup.song)?;
        }
        let queued = control.queue.iter().map(|item| &item.setup);
        if control.more_pending == more_pending
            && queued.len() == setups.len()
            && queued.zip(setups).all(|(a, b)| Arc::ptr_eq(a, b))
        {
            return Ok(());
        }
        // As que já estavam na fila mantêm o número, para a UI e para `sync`.
        let mut known = std::mem::take(&mut control.queue);
        for setup in setups {
            let index = known
                .iter()
                .position(|item| Arc::ptr_eq(&item.setup, setup));
            let item = match index {
                Some(index) => known.swap_remove(index),
                None => control.item(setup),
            };
            control.queue.push(item);
        }
        control.more_pending = more_pending;
        control.queue_changed = true;
        control.send_queue();
        Ok(())
    }

    /// Altera os ajustes de uma pista da música atual, em qualquer estado do transporte.
    pub fn set_track(
        &self,
        song: SongId,
        index: usize,
        settings: TrackSettings,
    ) -> Result<(), EngineError> {
        let mut control = self.control();
        let (_, item) = control.output_for(song)?;
        let setup = Arc::clone(&item.setup);
        let controls = &setup.controls;
        let current = controls.get(index).ok_or(EngineError::NoTrack(index))?;
        check_gain(index, &settings)?;
        // Após trocar de interface, a saída atual pode não existir; o volume ainda pode mudar.
        if settings.output != current.output {
            control.check_route(settings.output, EngineError::Route(index))?;
        }
        controls.set(index, settings);
        Ok(())
    }

    /// Altera os ajustes do click da música atual, em qualquer estado do transporte.
    pub fn set_click(&self, song: SongId, settings: TrackSettings) -> Result<(), EngineError> {
        let mut control = self.control();
        let (_, item) = control.output_for(song)?;
        let click = item.setup.click.clone().ok_or(EngineError::NoClick)?;
        let current = click.controls.get(0).ok_or(EngineError::NoClick)?;
        check_click_gain(&settings)?;
        if settings.output != current.output {
            control.check_route(settings.output, EngineError::ClickRoute)?;
        }
        click.controls.set(0, settings);
        Ok(())
    }

    /// Liga, ajusta ou desliga (`None`) o Tom de Vida. A saída dele não pode ter outro uso.
    pub fn set_life_tone(&self, settings: Option<LifeToneSettings>) -> Result<(), EngineError> {
        let mut control = self.control();
        if let Some(LifeToneSettings { output, level_db }) = settings {
            let link = control.output.as_ref().ok_or(EngineError::NoOutput)?;
            if usize::from(output) >= link.stats.clips.channels() {
                return Err(EngineError::ToneRoute);
            }
            if !LEVEL_DB.contains(&level_db) {
                return Err(EngineError::ToneLevel);
            }
            let mut items = control.current.iter().chain(&control.queue);
            if items.any(|item| item.setup.uses_output(output)) {
                return Err(EngineError::OutputInUse(output));
            }
        }
        control.life_tone = settings;
        self.0.life_tone.set(settings);
        Ok(())
    }

    /// Volta a emitir o tom depois de uma falha. Se ela persistir, ele é silenciado de novo.
    ///
    /// Recusa sem saída aberta: o tom voltaria sozinho quando a interface reconectasse.
    pub fn rearm_life_tone(&self) -> Result<(), EngineError> {
        let control = self.control();
        if control.output.is_none() {
            return Err(EngineError::NoOutput);
        }
        self.0.life_tone.rearm();
        Ok(())
    }

    pub fn life_tone_status(&self) -> LifeToneStatus {
        let control = self.control();
        let fault = self.0.life_tone.fault();
        let channels = control.output.as_ref().map(|o| o.stats.clips.channels());
        let available = control
            .life_tone
            .zip(channels)
            .is_some_and(|(tone, channels)| usize::from(tone.output) < channels);
        LifeToneStatus {
            settings: control.life_tone,
            fault,
            sounding: available && fault.is_none(),
        }
    }

    pub fn life_tone(&self) -> &LifeTone {
        &self.0.life_tone
    }

    /// Consulta sem esperar. `None` se o motor estiver ocupado.
    pub fn probe(&self) -> Option<Probe> {
        let control = match self.0.control.try_lock() {
            Ok(control) => control,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        let output = control.output.as_ref();
        Some(Probe {
            accepts_commands: output.is_none_or(|output| output.commands.slots() > 0),
            health: output.map(|output| output.stats.health.status()),
        })
    }

    pub fn mixer_status(&self) -> MixerStatus {
        let control = self.control();
        let clips = control.output.as_ref().map(|output| &output.stats.clips);
        let channels = clips.map_or(0, |clips| clips.channels());
        let tracks = control.current.iter().flat_map(|item| {
            let setup = &item.setup;
            let stems = setup.song.stems.iter().zip(setup.controls.iter());
            stems.map(|(stem, settings)| TrackStatus {
                name: stem.name.clone(),
                settings,
                output_available: settings.output.exists_on(channels),
            })
        });
        MixerStatus {
            tracks: tracks.collect(),
            click: control.current.as_ref().and_then(|item| {
                let settings = item.setup.click.as_ref()?.controls.get(0)?;
                Some(ClickStatus {
                    settings,
                    output_available: settings.output.exists_on(channels),
                })
            }),
            clipped_samples: clips.map(|clips| clips.totals()).unwrap_or_default(),
        }
    }

    /// `None` sem saída aberta.
    pub fn sample_rate(&self) -> Option<u32> {
        let control = self.control();
        control.output.as_ref().map(|output| output.sample_rate)
    }

    /// Muda a cada saída aberta.
    pub fn outputs_opened(&self) -> u64 {
        self.control().outputs_opened
    }

    /// Música atual e o número que ela recebeu em `setup`.
    pub fn current(&self) -> Option<(SongId, u32)> {
        let control = self.control();
        let item = control.current.as_ref()?;
        Some((item.id, item.setup.tag))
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
    pub fn seek(&self, song: SongId, frame: u64) -> Result<(), EngineError> {
        let mut control = self.control();
        let (output, _) = control.output_for(song)?;
        output.send(Command::Seek { song, frame })
    }

    /// Ao chegar a `at`, segue de `to`, sem perder o tempo. Substitui o salto agendado antes.
    pub fn schedule_jump(&self, song: SongId, at: u64, to: u64) -> Result<(), EngineError> {
        let (mut control, now) = self.synced();
        let (output, item) = control.output_for(song)?;
        let frames = item.setup.song.frames() as u64;
        if at > frames || to >= frames {
            return Err(EngineError::OutOfSong);
        }
        check_notice(now, song, at, output.sample_rate)?;
        output.send(Command::ScheduleJump { song, at, to })
    }

    /// Ao fim do compasso atual, avança `bars` compassos (ou volta, se negativo).
    ///
    /// Voltar 1 repete o compasso que está tocando; avançar 1 pula o seguinte.
    pub fn jump_bars(&self, song: SongId, bars: i32) -> Result<(), EngineError> {
        self.jump_at_bar(song, |grid, next| {
            let target = next.saturating_add_signed(bars as isize);
            grid.bar_start(target).ok_or(EngineError::OutOfSong)
        })
    }

    /// Ao fim do compasso atual, vai ao início do compasso que contém `frame`.
    pub fn jump_to_bar_of(&self, song: SongId, frame: u64) -> Result<(), EngineError> {
        self.jump_at_bar(song, |grid, _| {
            grid.bar_of(frame).ok_or(EngineError::OutOfSong)
        })
    }

    /// Agenda um salto para o fim do compasso atual. `target` recebe o compasso que começaria ali.
    fn jump_at_bar(
        &self,
        song: SongId,
        target: impl FnOnce(&BeatGrid, usize) -> Result<u64, EngineError>,
    ) -> Result<(), EngineError> {
        let (mut control, now) = self.synced();
        let (output, item) = control.output_for(song)?;
        let click = item.setup.click.as_ref().ok_or(EngineError::NoTempoMap)?;
        let (next, at) = self.next_bar(&click.grid, now, song, output.sample_rate)?;
        let to = target(&click.grid, next)?;
        if to >= item.setup.song.frames() as u64 {
            return Err(EngineError::OutOfSong);
        }
        output.send(Command::ScheduleJump { song, at, to })
    }

    /// Repete os últimos `bars` compassos, com o atual, até `release_repeat`.
    pub fn hold_bars(&self, song: SongId, bars: u32) -> Result<(), EngineError> {
        let (mut control, now) = self.synced();
        let (output, item) = control.output_for(song)?;
        let click = item.setup.click.as_ref().ok_or(EngineError::NoTempoMap)?;
        let (next, _) = self.next_bar(&click.grid, now, song, output.sample_rate)?;
        // Antes do primeiro tempo ainda não há compasso atual: segura o primeiro.
        let next = next.max(1);
        let first = next.saturating_sub(bars.max(1) as usize);
        let bar = |bar| click.grid.bar_start(bar).ok_or(EngineError::OutOfSong);
        let (start, end) = (bar(first)?, bar(next)?);
        let repeat = Repeat {
            start,
            end,
            passes: None,
        };
        let frames = item.setup.song.frames() as u64;
        timeline::check_repeat(&repeat, frames, output.sample_rate)?;
        output.send(Command::Hold { song, start, end })
    }

    /// Fim do compasso atual e o número do compasso que começa ali. Se ele estiver perto demais, vale
    /// o seguinte. Em um trecho que se repete, vale um dos compassos dele: nesta passada, se der
    /// tempo, ou na próxima.
    fn next_bar(
        &self,
        grid: &BeatGrid,
        now: Transport,
        song: SongId,
        sample_rate: u32,
    ) -> Result<(usize, u64), EngineError> {
        let after = |frame| {
            let bar = grid.next_bar(frame)?;
            Some((bar, grid.bar_start(bar)?))
        };
        let next = after(notice_limit(now, song, sample_rate));
        let repeating = self.0.clock.repeating().filter(|_| now.song == Some(song));
        if let Some((start, end)) = repeating
            && next.is_none_or(|(_, at)| at > end)
            && let Some(inside) = after(start).filter(|(_, at)| *at <= end)
        {
            return Ok(inside);
        }
        next.ok_or(EngineError::TooLate)
    }

    pub fn cancel_jump(&self) -> Result<(), EngineError> {
        self.send_with_song(Command::CancelJump)
    }

    /// Repete o trecho até `release_repeat`, sem alterar a linha do tempo da música.
    pub fn hold(&self, song: SongId, start: u64, end: u64) -> Result<(), EngineError> {
        let (mut control, now) = self.synced();
        let (output, item) = control.output_for(song)?;
        let repeat = Repeat {
            start,
            end,
            passes: None,
        };
        let frames = item.setup.song.frames() as u64;
        timeline::check_repeat(&repeat, frames, output.sample_rate)?;
        check_notice(now, song, end, output.sample_rate)?;
        output.send(Command::Hold { song, start, end })
    }

    /// Sai do trecho repetido ao fim da passada atual.
    pub fn release_repeat(&self) -> Result<(), EngineError> {
        self.send_with_song(Command::ReleaseRepeat)
    }

    fn send_with_song(&self, command: Command) -> Result<(), EngineError> {
        let mut control = self.control();
        let has_song = control.current.is_some();
        let output = control.output.as_mut().ok_or(EngineError::NoOutput)?;
        if !has_song {
            return Err(EngineError::NoSong);
        }
        output.send(command)
    }

    pub fn status(&self) -> TransportStatus {
        let (control, now) = self.synced();
        let song = control.current.as_ref().map(|item| item.id);
        // Uma troca recém-pedida ainda não chegou à callback.
        let now = Some(now).filter(|now| now.song == song);
        let activity = now.map(|_| self.0.clock.activity()).unwrap_or_default();
        TransportStatus {
            state: now.map_or(TransportState::Stopped, |now| now.state),
            song,
            position_frames: now.map_or(0, |now| now.position),
            device_frames: self.0.clock.device_frames(),
            sample_rate: control.output.as_ref().map(|output| output.sample_rate),
            song_frames: control
                .current
                .as_ref()
                .map(|item| item.setup.song.frames() as u64),
            wait_frames: activity.wait,
            repeating: activity.repeating,
            jump_scheduled: activity.jump_scheduled,
        }
    }
}

/// Primeiro frame depois do qual ainda dá tempo de agendar algo.
fn notice_limit(now: Transport, song: SongId, sample_rate: u32) -> u64 {
    let position = if now.song == Some(song) {
        now.position
    } else {
        0
    };
    let notice = if now.state == TransportState::Playing {
        u64::from(sample_rate) * JUMP_NOTICE_MS / 1000
    } else {
        0
    };
    position + notice
}

fn check_notice(
    now: Transport,
    song: SongId,
    at: u64,
    sample_rate: u32,
) -> Result<(), EngineError> {
    if at > notice_limit(now, song, sample_rate) {
        Ok(())
    } else {
        Err(EngineError::TooLate)
    }
}

fn check_click_gain(click: &TrackSettings) -> Result<(), EngineError> {
    check_gain(0, click).map_err(|_| EngineError::ClickGain)
}

fn check_gain(index: usize, track: &TrackSettings) -> Result<(), EngineError> {
    // NaN também fica fora do intervalo.
    if (0.0..=MAX_GAIN).contains(&track.gain) {
        Ok(())
    } else {
        Err(EngineError::Gain(index))
    }
}

#[cfg(test)]
mod tests {
    use super::mixer::OutputRoute::{self, Mono, Pair};
    use super::*;
    use crate::audio::click::tests::test_click;
    use crate::audio::loader::Stem;
    use crate::test_alloc::live_bytes;
    use assert_no_alloc::assert_no_alloc;

    impl Engine {
        /// Sem ações na linha do tempo.
        pub fn cue_song(
            &self,
            song: Arc<Song>,
            tracks: &[TrackSettings],
        ) -> Result<SongId, EngineError> {
            self.cue(&self.setup(song, tracks, &[], AtEnd::Stop, None, 0)?)
        }

        /// Impede qualquer comando enquanto `during` executa.
        pub fn while_locked(&self, during: impl FnOnce()) {
            let _control = self.0.control.lock();
            during();
        }

        pub fn set_current_track(
            &self,
            index: usize,
            settings: TrackSettings,
        ) -> Result<(), EngineError> {
            let song = self.status().song.unwrap_or(SongId::FIRST);
            self.set_track(song, index, settings)
        }
    }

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
            engine.cue_song(song(48_000), &[track(Pair(0))]),
            Err(EngineError::NoOutput)
        );

        let (_renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        assert_eq!(engine.play(), Err(EngineError::NoSong));
        assert_eq!(
            engine.cue_song(song(44_100), &[track(Pair(0))]),
            Err(EngineError::SampleRate {
                song: 44_100,
                output: 48_000
            })
        );
        engine
            .cue_song(song(48_000), &[track(Pair(0))])
            .expect("preparar");
        for _ in 1..COMMAND_QUEUE {
            engine.play().expect("fila com espaço");
        }
        assert_eq!(engine.play(), Err(EngineError::NotResponding));
    }

    #[test]
    fn the_output_cannot_be_replaced_while_playing_unless_forced() {
        let engine = Engine::default();
        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        engine
            .cue_song(song(48_000), &[track(Pair(0))])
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
        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        engine
            .cue_song(song(48_000), &[track(Pair(0))])
            .expect("preparar");
        renderer.process(&mut [0.0; 20], 2);

        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        engine.play().expect("tocar");
        let mut out = [0.0; 20];
        renderer.take_commands();
        renderer.process(&mut out, 2);
        assert_eq!(out, [1.0; 20]);
        assert_eq!(engine.status().device_frames, 20);

        // Outra taxa só descarta a música se a saída abrir.
        let (_renderer, commands) = engine.prepare(44_100);
        assert_eq!(engine.status().song_frames, Some(1000));
        engine.connect(commands, 44_100, stats(2));
        assert_eq!(engine.status().song_frames, None);
    }

    #[test]
    fn invalid_mixer_settings_are_refused_and_change_nothing() {
        let engine = Engine::default();
        assert_eq!(
            engine.set_current_track(0, track(Mono(0))),
            Err(EngineError::NoOutput)
        );
        let (_renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(4));
        assert_eq!(
            engine.set_current_track(0, track(Mono(0))),
            Err(EngineError::NoSong)
        );
        assert_eq!(
            engine.cue_song(song(48_000), &[]),
            Err(EngineError::TrackCount {
                expected: 1,
                given: 0
            })
        );
        assert_eq!(
            engine.cue_song(song(48_000), &[track(Mono(4))]),
            Err(EngineError::Route(0))
        );
        assert_eq!(engine.mixer_status().tracks, []);

        engine
            .cue_song(song(48_000), &[track(Pair(2))])
            .expect("preparar");
        let before = engine.mixer_status();
        for gain in [-0.1, MAX_GAIN + 0.1, f32::NAN, f32::INFINITY] {
            let settings = TrackSettings {
                gain,
                ..track(Pair(2))
            };
            assert_eq!(
                engine.set_current_track(0, settings),
                Err(EngineError::Gain(0))
            );
        }
        for output in [Mono(4), Pair(1), Pair(4)] {
            assert_eq!(
                engine.set_current_track(0, track(output)),
                Err(EngineError::Route(0))
            );
        }
        assert_eq!(
            engine.set_current_track(1, track(Mono(0))),
            Err(EngineError::NoTrack(1))
        );
        assert_eq!(engine.mixer_status(), before);
    }

    #[test]
    fn settings_survive_a_smaller_interface_and_missing_outputs_stay_silent() {
        let engine = Engine::default();
        let (_renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(4));
        engine
            .cue_song(song(48_000), &[track(Mono(3))])
            .expect("preparar");
        assert!(engine.mixer_status().tracks[0].output_available);

        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        let quieter = TrackSettings {
            gain: 0.5,
            ..track(Mono(3))
        };
        engine
            .set_current_track(0, quieter)
            .expect("mudar só o volume");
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
            let (renderer, commands) = engine.prepare(48_000);
            let stats = stats(2);
            engine.connect(commands, 48_000, Arc::clone(&stats));
            let mut callback = output::Callback::new(renderer, stats);
            for _ in 0..3 {
                engine
                    .cue_song(song(48_000), &[track(Pair(0))])
                    .expect("preparar");
                engine.play().expect("tocar");
                assert_no_alloc(|| callback.fill(&mut out));
                engine.collect_unused();
            }
            engine.disconnect(true).expect("desconectar");
        };
        // Os primeiros ciclos incluem o que fica alocado uma única vez.
        cycle();
        cycle();
        let baseline = live_bytes();
        for _ in 0..500 {
            cycle();
        }
        assert_eq!(live_bytes(), baseline);
    }

    /// Músicas de 1000 frames emendadas; o valor das amostras identifica cada uma.
    struct Show {
        engine: Engine,
        renderer: Renderer,
        setups: Vec<Arc<SongSetup>>,
        first: SongId,
    }

    impl Show {
        /// Toca a primeira de `count` músicas, com `queued` na fila.
        fn new(count: usize, queued: &[usize]) -> Self {
            let engine = Engine::default();
            let (renderer, commands) = engine.prepare(48_000);
            engine.connect(commands, 48_000, stats(2));
            let setup = |index: usize| {
                let song = Song {
                    sample_rate: 48_000,
                    stems: vec![Stem {
                        name: String::new(),
                        channels: vec![vec![index as f32; 1000]],
                        unknown_delay: false,
                    }],
                    rejected_files: Vec::new(),
                };
                let tracks = [track(Pair(0))];
                engine
                    .setup(Arc::new(song), &tracks, &[], AtEnd::Continue, None, 0)
                    .expect("preparar")
            };
            let setups: Vec<_> = (0..count).map(setup).collect();
            let first = engine.cue(&setups[0]).expect("colocar");
            let show = Self {
                engine,
                renderer,
                setups,
                first,
            };
            show.set_queue(queued).expect("fila");
            show.engine.play().expect("tocar");
            show
        }

        fn set_queue(&self, queued: &[usize]) -> Result<(), EngineError> {
            let setups: Vec<_> = queued
                .iter()
                .map(|&index| Arc::clone(&self.setups[index]))
                .collect();
            let song = self.engine.status().song.expect("música atual");
            self.engine.set_queue(song, &setups, false)
        }

        fn process(&mut self, frames: usize) -> f32 {
            let mut out = vec![0.0; frames * 2];
            self.renderer.process(&mut out, 2);
            out[frames * 2 - 1]
        }

        /// Uma callback; devolve a última amostra.
        fn run(&mut self, frames: usize) -> f32 {
            self.renderer.take_commands();
            self.process(frames)
        }

        /// Quem toca a cada 1000 frames, a partir do meio da música atual.
        fn order(&mut self, count: usize) -> Vec<f32> {
            (0..count)
                .map(|_| {
                    // Como faz a `audio-control`, várias vezes por música.
                    self.engine.collect_unused();
                    self.run(1000)
                })
                .collect()
        }
    }

    #[test]
    fn the_queue_can_change_while_a_song_plays() {
        let mut show = Show::new(5, &[1, 2, 3]);
        assert_eq!(show.run(500), 0.0);
        show.set_queue(&[3, 1, 4]).expect("reordenar");
        assert_eq!(show.engine.status().position_frames, 500);
        assert_eq!(show.order(3), [3.0, 1.0, 4.0]);
        assert_ne!(show.engine.status().song, Some(show.first));
    }

    /// A callback avança depois de o `Engine` enviar a lista e antes de recebê-la.
    #[test]
    fn a_queue_change_that_crosses_with_an_advance_loses_and_repeats_nothing() {
        for (edited, expected) in [
            // Reordenada: a 1 já começou e não toca de novo.
            (vec![2, 1, 3], vec![1.0, 2.0, 3.0]),
            // Removida tarde demais: continua, e as demais seguem.
            (vec![3, 2], vec![1.0, 3.0, 2.0]),
            (vec![4, 1], vec![1.0, 4.0]),
        ] {
            let mut show = Show::new(5, &[1, 2, 3]);
            show.run(500);
            show.set_queue(&edited).expect("editar");
            let mut order = vec![show.process(1000)];
            order.extend(show.order(expected.len() - 1));
            assert_eq!(order, expected, "edição {edited:?}");
        }
    }

    #[test]
    fn several_songs_may_pass_before_the_engine_notices() {
        let mut show = Show::new(5, &[1, 2, 3]);
        show.run(500);
        show.set_queue(&[1, 2, 3, 4]).expect("acrescentar");
        assert_eq!(show.process(2000), 2.0);
        assert_eq!(show.order(2), [3.0, 4.0]);
    }

    #[test]
    fn commands_for_the_previous_song_are_refused() {
        let mut show = Show::new(2, &[1]);
        show.run(1500);
        let old = show.first;
        let engine = &show.engine;
        let refused = Err(EngineError::SongChanged);
        assert_eq!(engine.set_track(old, 0, track(Pair(0))), refused);
        assert_eq!(engine.seek(old, 0), refused);
        assert_eq!(engine.schedule_jump(old, 900, 0), refused);
        assert_eq!(engine.set_queue(old, &[], false), refused);
    }

    #[test]
    fn a_reopened_output_keeps_the_song_that_was_playing_and_the_queue() {
        let mut show = Show::new(4, &[1, 2]);
        // Avança sem que o `Engine` seja consultado antes da falha.
        show.run(1500);
        let (renderer, commands) = show.engine.prepare(48_000);
        show.renderer = renderer;
        show.engine.connect(commands, 48_000, stats(2));
        assert_eq!(show.engine.status().position_frames, 500);
        show.engine.play().expect("retomar");
        assert_eq!(show.order(2), [2.0, 0.0]);
    }

    #[test]
    fn cueing_forgets_the_old_queue() {
        let mut show = Show::new(4, &[1, 2]);
        show.run(500);
        show.engine.cue(&show.setups[3]).expect("trocar");
        // A callback ainda avança na fila antiga antes de receber a troca.
        assert_eq!(show.process(1000), 1.0);
        let song = show.engine.status().song;
        show.run(1000);
        assert_eq!(show.engine.status().song, song);
        show.engine.play().expect("tocar");
        assert_eq!(show.run(500), 3.0);
        assert_eq!(show.run(1000), 0.0);
        assert_eq!(show.engine.status().state, TransportState::Stopped);
    }

    #[test]
    fn jumps_and_holds_are_validated() {
        let engine = Engine::default();
        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        let long = Arc::new(Song {
            sample_rate: 48_000,
            stems: vec![Stem {
                name: String::new(),
                channels: vec![vec![1.0; 50_000]],
                unknown_delay: false,
            }],
            rejected_files: Vec::new(),
        });
        let song = engine.cue_song(long, &[track(Pair(0))]).expect("preparar");
        engine.play().expect("tocar");
        renderer.take_commands();
        renderer.process(&mut [0.0; 20_000], 2);

        let jump = |at, to| engine.schedule_jump(song, at, to);
        assert_eq!(jump(14_800, 0), Err(EngineError::TooLate));
        assert_eq!(jump(50_001, 0), Err(EngineError::OutOfSong));
        assert_eq!(jump(20_000, 50_000), Err(EngineError::OutOfSong));
        assert_eq!(jump(14_801, 0), Ok(()));
        assert_eq!(engine.hold(song, 0, 14_800), Err(EngineError::TooLate));
        assert_eq!(
            engine.hold(song, 20_000, 20_100),
            Err(EngineError::Timeline(TimelineError::ShortRepeat))
        );
        assert_eq!(engine.hold(song, 5000, 20_000), Ok(()));
        renderer.take_commands();
        renderer.process(&mut [0.0; 20], 2);
        let status = engine.status();
        assert!(status.repeating && status.jump_scheduled);
        engine.cancel_jump().expect("cancelar");
        engine.release_repeat().expect("liberar");
        renderer.take_commands();
        renderer.process(&mut [0.0; 20], 2);
        let status = engine.status();
        assert!(!status.repeating && !status.jump_scheduled);
    }

    #[test]
    fn memory_does_not_grow_with_advances_and_queue_changes() {
        let mut show = Show::new(2, &[]);
        let mut cycle = || {
            show.set_queue(&[1]).expect("fila");
            show.run(700);
            show.set_queue(&[1, 0]).expect("fila");
            show.run(700);
            show.set_queue(&[0]).expect("fila");
            show.run(700);
            show.engine.play().expect("tocar");
            show.run(1);
            show.engine.collect_unused();
        };
        for _ in 0..50 {
            cycle();
        }
        let baseline = live_bytes();
        for _ in 0..500 {
            cycle();
        }
        let grown = live_bytes() as i64 - baseline as i64;
        assert!(grown.abs() < 5000, "{grown} bytes");
    }

    /// Compassos de 48 000 frames, com o click na saída 2.
    fn clicking_setup(engine: &Engine) -> Arc<SongSetup> {
        let frames = 48_000 * 5;
        let click = test_click(frames, 100, Mono(1));
        let long = Arc::new(Song {
            sample_rate: 48_000,
            stems: vec![Stem {
                name: String::new(),
                channels: vec![vec![0.0; frames as usize]],
                unknown_delay: false,
            }],
            rejected_files: Vec::new(),
        });
        let click = ClickSetup {
            grid: click.grid,
            sounds: click.sounds,
            settings: track(Mono(1)),
        };
        let tracks = [track(Mono(0))];
        engine
            .setup(long, &tracks, &[], AtEnd::Stop, Some(click), 0)
            .expect("preparar")
    }

    #[test]
    fn rescues_wait_for_the_bar_and_land_on_a_strong_beat() {
        type Rescue = fn(&Engine, SongId) -> Result<(), EngineError>;
        // Posição do pedido, pedido, e posição 1 frame depois do fim do compasso em que ele age.
        let cases: [(usize, Rescue, usize, u64); 8] = [
            (100_000, |e, s| e.jump_bars(s, -2), 144_000, 48_001),
            (100_000, |e, s| e.jump_bars(s, -9), 144_000, 1),
            (100_000, |e, s| e.jump_bars(s, 1), 144_000, 192_001),
            (100_000, |e, s| e.hold_bars(s, 1), 144_000, 96_001),
            (100_000, |e, s| e.hold_bars(s, 2), 144_000, 48_001),
            (100_000, |e, s| e.jump_to_bar_of(s, 47_000), 144_000, 48_001),
            // A menos de 100 ms do fim do compasso, vale o seguinte.
            (140_000, |e, s| e.jump_bars(s, -1), 192_000, 144_001),
            (140_000, |e, s| e.hold_bars(s, 1), 192_000, 144_001),
        ];
        for (index, (at, rescue, end, expected)) in cases.into_iter().enumerate() {
            let engine = Engine::default();
            let (mut renderer, commands) = engine.prepare(48_000);
            engine.connect(commands, 48_000, stats(2));
            let song = engine.cue(&clicking_setup(&engine)).expect("colocar");
            engine.play().expect("tocar");
            let mut run = |frames: usize| {
                let mut out = vec![0.0; frames * 2];
                renderer.take_commands();
                renderer.process(&mut out, 2);
                out[frames * 2 - 1]
            };
            run(at);
            rescue(&engine, song).expect("pedido");
            // O ataque do tempo forte soa inteiro no frame seguinte ao fim do compasso.
            assert_eq!(run(end - at), 0.0);
            assert_eq!(run(1), 1.0, "caso {index}");
            assert_eq!(engine.status().position_frames, expected, "caso {index}");
        }
    }

    #[test]
    fn a_rescue_near_the_end_of_a_loop_never_leaves_it_waiting() {
        // Frames até o fim do trecho quando o pedido chega, e se ainda dá tempo nesta passada.
        for (left, in_time) in [(1000, true), (100, false)] {
            let engine = Engine::default();
            let (mut renderer, commands) = engine.prepare(48_000);
            engine.connect(commands, 48_000, stats(2));
            let song = engine.cue(&clicking_setup(&engine)).expect("colocar");
            engine.play().expect("tocar");
            let mut run = |frames: usize| {
                renderer.take_commands();
                renderer.process(&mut vec![0.0; frames * 2], 2);
            };
            run(1000);
            engine.hold_bars(song, 1).expect("segurar");
            run(47_000 - left);
            engine.jump_bars(song, 1).expect("avançar");
            run(left + 1);
            if !in_time {
                // A emenda da repetição já havia começado.
                assert_eq!(engine.status().position_frames, 1);
                run(48_000);
            }
            let status = engine.status();
            assert_eq!(status.position_frames, 96_001);
            assert!(!status.jump_scheduled && !status.repeating);
        }
    }

    #[test]
    fn a_song_chosen_while_the_output_was_failing_starts_from_the_beginning() {
        let mut show = Show::new(2, &[]);
        show.run(500);
        let second = show.engine.cue(&show.setups[1]).expect("trocar");
        // A callback morreu antes de receber a troca.
        let (renderer, commands) = show.engine.prepare(48_000);
        show.renderer = renderer;
        show.engine.connect(commands, 48_000, stats(2));
        show.run(10);
        let status = show.engine.status();
        assert_eq!(status.song, Some(second));
        assert_eq!(status.position_frames, 0);
        assert_eq!(status.state, TransportState::Stopped);
    }

    #[test]
    fn rescues_that_make_no_sense_are_refused() {
        let engine = Engine::default();
        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(2));
        let plain = engine
            .cue_song(song(48_000), &[track(Pair(0))])
            .expect("preparar");
        assert_eq!(engine.jump_bars(plain, 1), Err(EngineError::NoTempoMap));
        assert_eq!(engine.hold_bars(plain, 1), Err(EngineError::NoTempoMap));
        assert_eq!(
            engine.set_click(plain, track(Mono(0))),
            Err(EngineError::NoClick)
        );

        let song = engine.cue(&clicking_setup(&engine)).expect("colocar");
        engine.play().expect("tocar");
        renderer.take_commands();
        renderer.process(&mut vec![0.0; 100_000 * 2], 2);
        assert_eq!(engine.jump_bars(song, 2), Err(EngineError::OutOfSong));
        // No último compasso, voltar ainda é possível; depois do aviso mínimo, não há mais onde.
        renderer.process(&mut vec![0.0; 138_000 * 2], 2);
        assert_eq!(engine.jump_bars(song, -1), Err(EngineError::TooLate));
    }

    #[test]
    fn the_life_tone_ignores_the_transport_and_owns_its_output() {
        let engine = Engine::default();
        let tone = |output, level_db| Some(LifeToneSettings { output, level_db });
        assert_eq!(
            engine.set_life_tone(tone(2, -12.0)),
            Err(EngineError::NoOutput)
        );
        let (mut renderer, commands) = engine.prepare(48_000);
        engine.connect(commands, 48_000, stats(3));
        engine.cue(&clicking_setup(&engine)).expect("colocar");
        for (settings, error) in [
            (tone(3, -12.0), EngineError::ToneRoute),
            (tone(2, f32::NAN), EngineError::ToneLevel),
            (tone(2, 0.1), EngineError::ToneLevel),
            (tone(0, -12.0), EngineError::OutputInUse(0)),
            (tone(1, -12.0), EngineError::OutputInUse(1)),
        ] {
            assert_eq!(engine.set_life_tone(settings), Err(error));
        }
        engine.set_life_tone(tone(2, 0.0)).expect("ligar");
        let song = engine.status().song.expect("música");
        let reserved = Err(EngineError::ReservedOutput(2));
        assert_eq!(engine.set_track(song, 0, track(Mono(2))), reserved);
        assert_eq!(engine.set_click(song, track(Mono(2))), reserved);

        let mut run = |command: Option<Result<(), EngineError>>| {
            command.transpose().expect("comando");
            let mut out = vec![0.0; 480 * 3];
            renderer.take_commands();
            renderer.process(&mut out, 3);
            out.chunks(3).map(|frame| frame[2]).collect::<Vec<_>>()
        };
        run(None);
        // Um período inteiro a cada bloco: o tom é idêntico em todos.
        let reference = run(None);
        assert!(reference.contains(&1.0));
        for command in [Engine::play, Engine::pause, Engine::play, Engine::stop] {
            assert_eq!(run(Some(command(&engine))), reference);
        }
        engine.cue(&clicking_setup(&engine)).expect("trocar");
        assert_eq!(run(None), reference);
        assert!(engine.life_tone_status().sounding);
    }
}
