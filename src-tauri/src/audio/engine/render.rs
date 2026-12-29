//! Processamento de áudio, independente do dispositivo.
//!
//! Tudo em `Renderer`, exceto a criação, roda na callback: sem alocar, desalocar, bloquear ou
//! causar panic.

use std::sync::Arc;

use rtrb::{Consumer, Producer};

use super::clock::{EngineClock, TransportState};
use super::mixer::{Crossfade, Deck};
use super::timeline::{AtEnd, Repeat, fade_frames};

/// Uma troca pode devolver a música que esperava o fade e, depois, a que estava tocando.
const RETIRED_PER_CUE: usize = 2;

pub enum Command {
    Play,
    Pause,
    Stop,
    Seek(u64),
    /// Troca a música e esvazia a fila, que pertencia à sequência anterior.
    Cue(Box<Deck>),
    /// Substitui as próximas músicas, sem afetar a atual.
    Queue(Box<Upcoming>),
    /// Sai do trecho repetido ao fim da passada atual.
    ReleaseRepeat,
}

/// Próximas músicas, em ordem.
pub struct Upcoming {
    decks: Vec<Deck>,
    /// Índice da próxima. As posições anteriores guardam músicas já tocadas, à espera do descarte.
    next: usize,
    /// Há outra música depois destas, mas ela ainda não está pronta.
    more_pending: bool,
}

impl Upcoming {
    pub fn new(decks: Vec<Deck>, more_pending: bool) -> Self {
        Self {
            decks,
            next: 0,
            more_pending,
        }
    }
}

/// O que a callback não usa mais, para ser desalocado fora dela.
#[expect(
    dead_code,
    reason = "o conteúdo só existe para ser descartado; os testes o conferem"
)]
pub enum Retired {
    Deck(Box<Deck>),
    Upcoming(Box<Upcoming>),
}

/// Andamento do trecho repetido em que a posição está.
#[derive(Default)]
struct RepeatProgress {
    /// Passadas completas.
    passes: u32,
    released: bool,
    /// Se volta ao início. Decidido ao entrar no crossfade, para não mudar no meio dele.
    looping: Option<bool>,
}

pub struct Renderer {
    commands: Consumer<Command>,
    retired: Producer<Retired>,
    clock: Arc<EngineClock>,
    deck: Option<Box<Deck>>,
    upcoming: Option<Box<Upcoming>>,
    state: TransportState,
    /// Próximo frame a ser lido.
    position: u64,
    /// Frames de silêncio que faltam para a próxima música, no estado `Waiting`.
    wait: u64,
    repeat: RepeatProgress,
    /// Troca e salto que esperam o fade de saída terminar.
    next_deck: Option<Box<Deck>>,
    jump: Option<u64>,
    /// Ganho do fade, de 0 a `fade_frames`. Inteiro para não acumular erro.
    gain: u32,
    fade_frames: u32,
}

impl Renderer {
    pub fn new(
        commands: Consumer<Command>,
        retired: Producer<Retired>,
        clock: Arc<EngineClock>,
        deck: Option<Box<Deck>>,
        sample_rate: u32,
    ) -> Self {
        // Uma saída nova nunca começa tocando.
        let (state, position) = match clock.transport() {
            (state, position) if state.is_running() => (TransportState::Paused, position),
            other => other,
        };
        Self {
            commands,
            retired,
            clock,
            deck,
            upcoming: None,
            state,
            position,
            wait: 0,
            repeat: RepeatProgress::default(),
            next_deck: None,
            jump: None,
            gain: 0,
            fade_frames: fade_frames(sample_rate),
        }
    }

    /// Aplica os comandos pendentes e lê os ajustes do mixer. Chamar uma vez no início de cada callback.
    pub fn take_commands(&mut self) {
        while let Ok(command) = self.commands.peek() {
            let retired = match command {
                Command::Cue(_) => RETIRED_PER_CUE,
                Command::Queue(_) => 1,
                _ => 0,
            };
            if self.retired.slots() < retired {
                // Sem espaço para devolver o que sai de uso; tenta de novo na próxima callback.
                break;
            }
            let Ok(command) = self.commands.pop() else {
                break;
            };
            self.apply(command);
        }
        for deck in [&mut self.deck, &mut self.next_deck].into_iter().flatten() {
            deck.read_controls();
        }
    }

    fn apply(&mut self, command: Command) {
        match command {
            // Durante a espera ou depois do fim, não há mais o que tocar da música atual.
            Command::Play if self.state != TransportState::Playing && self.is_at_end() => {
                self.advance(TransportState::Playing);
            }
            Command::Play if self.deck.is_some() || self.next_deck.is_some() => {
                self.state = TransportState::Playing;
            }
            Command::Pause if self.state.is_running() => {
                self.state = TransportState::Paused;
            }
            Command::Play | Command::Pause => {}
            Command::Stop => {
                self.state = TransportState::Stopped;
                self.jump = Some(0);
            }
            Command::Seek(frame) => {
                let deck = self.next_deck.as_ref().or(self.deck.as_ref());
                self.jump = Some(frame.min(deck.map_or(0, |deck| deck.frames)));
                if self.state == TransportState::Waiting {
                    self.state = TransportState::Playing;
                }
            }
            Command::Cue(deck) => {
                self.state = TransportState::Stopped;
                self.jump = Some(0);
                if let Some(upcoming) = &mut self.upcoming {
                    upcoming.next = upcoming.decks.len();
                    upcoming.more_pending = false;
                }
                if let Some(unused) = self.next_deck.replace(deck) {
                    self.retire(Retired::Deck(unused));
                }
            }
            Command::Queue(upcoming) => {
                if let Some(old) = self.upcoming.replace(upcoming) {
                    self.retire(Retired::Upcoming(old));
                }
                // Parou no fim porque a próxima não estava pronta: agora ela pode ser preparada.
                if self.state == TransportState::Stopped && self.is_at_end() {
                    self.advance(TransportState::Stopped);
                }
            }
            Command::ReleaseRepeat => {
                self.repeat.released = self.jump.is_none() && self.current_repeat().is_some();
            }
        }
    }

    /// Preenche `out`, intercalado em `channels` canais, e avança os relógios.
    pub fn process(&mut self, out: &mut [f32], channels: usize) {
        if channels == 0 {
            return;
        }
        out.fill(0.0);
        let total = out.len() / channels;
        let mut rest = &mut *out;
        while !rest.is_empty() {
            self.settle();
            let frames = self.run_length(rest.len() / channels);
            if frames == 0 {
                break;
            }
            let Some((run, tail)) = rest.split_at_mut_checked(frames * channels) else {
                break;
            };
            if self.state == TransportState::Waiting {
                self.count_down(frames as u64);
            } else {
                self.play(run, channels, frames as u64);
            }
            rest = tail;
        }
        self.settle();
        self.clock.advance_device(total as u64);
        self.clock
            .set_transport(self.state, self.jump.unwrap_or(self.position));
    }

    fn song_frames(&self) -> u64 {
        self.deck.as_ref().map_or(0, |deck| deck.frames)
    }

    fn current_repeat(&self) -> Option<Repeat> {
        self.next_repeat()
            .filter(|repeat| repeat.start <= self.position)
    }

    /// O trecho atual ou o seguinte.
    fn next_repeat(&self) -> Option<Repeat> {
        self.deck.as_ref()?.timeline.next_repeat(self.position)
    }

    fn next_stop(&self) -> Option<u64> {
        self.deck.as_ref()?.timeline.next_stop(self.position)
    }

    /// Se a música deve soar. Do contrário, o que estiver soando está em fade de saída.
    fn is_sounding(&self) -> bool {
        self.state == TransportState::Playing && self.jump.is_none() && self.next_deck.is_none()
    }

    /// Se a música atual terminou e continua sendo a escolhida.
    fn is_at_end(&self) -> bool {
        self.deck.is_some()
            && self.position >= self.song_frames()
            && self.jump.is_none()
            && self.next_deck.is_none()
    }

    /// Conclui o que só pode acontecer em silêncio e trata o fim da música.
    fn settle(&mut self) {
        if self.position >= self.song_frames() {
            self.gain = 0;
        }
        if self.gain == 0 {
            if let Some(deck) = self.next_deck.take()
                && let Some(old) = self.deck.replace(deck)
            {
                self.retire(Retired::Deck(old));
            }
            if let Some(position) = self.jump.take() {
                self.position = position;
                self.repeat = RepeatProgress::default();
            }
            if let Some(deck) = &mut self.deck {
                deck.skip_ramps();
            }
        }
        // Termina: cada volta consome uma música da fila ou deixa de tocar.
        while self.is_sounding() && self.position >= self.song_frames() {
            self.finish_song();
        }
        if self.is_sounding() && self.position == 0 && self.gain == 0 {
            // Não há som anterior a emendar, e um fade amaciaria o primeiro ataque.
            self.gain = self.fade_frames;
        }
    }

    fn finish_song(&mut self) {
        let at_end = self
            .deck
            .as_ref()
            .map_or(AtEnd::Stop, |deck| deck.timeline.at_end());
        let has_next = self
            .upcoming
            .as_ref()
            .is_some_and(|upcoming| upcoming.more_pending || upcoming.next < upcoming.decks.len());
        match at_end {
            AtEnd::ContinueAfter(frames) if has_next && frames > 0 => {
                self.state = TransportState::Waiting;
                self.wait = frames;
            }
            AtEnd::Continue | AtEnd::ContinueAfter(_) => self.advance(TransportState::Playing),
            AtEnd::Stop => self.advance(TransportState::Stopped),
        }
    }

    /// Passa ao início da próxima música. Se ela não estiver pronta, para no fim da atual; se não
    /// houver outra, volta ao início da atual.
    fn advance(&mut self, state: TransportState) {
        self.gain = 0;
        self.repeat = RepeatProgress::default();
        let upcoming = self.upcoming.as_deref_mut();
        let more_pending = upcoming.as_ref().is_some_and(|queue| queue.more_pending);
        let next = upcoming.and_then(|queue| {
            let slot = queue.decks.get_mut(queue.next)?;
            queue.next += 1;
            Some(slot)
        });
        if let (Some(next), Some(deck)) = (next, &mut self.deck) {
            // A música terminada fica no lugar da próxima até a fila ser substituída.
            std::mem::swap(&mut **deck, next);
            deck.read_controls();
            deck.skip_ramps();
            self.state = state;
            self.position = 0;
        } else {
            self.state = TransportState::Stopped;
            self.position = if more_pending { self.song_frames() } else { 0 };
        }
    }

    /// Frames que podem ser processados de uma vez, até a próxima mudança. Zero em silêncio.
    fn run_length(&self, available: usize) -> usize {
        let limit = if self.state == TransportState::Waiting {
            self.wait
        } else {
            let fade = if !self.is_sounding() {
                u64::from(self.gain)
            } else if self.gain < self.fade_frames {
                u64::from(self.fade_frames - self.gain)
            } else {
                u64::MAX
            };
            fade.min(self.next_boundary().saturating_sub(self.position))
        };
        available.min(usize::try_from(limit).unwrap_or(usize::MAX))
    }

    /// Fim da música ou, antes dele, início de um trecho repetido e início ou fim do fade de uma
    /// parada ou repetição.
    fn next_boundary(&self) -> u64 {
        let repeat = self.next_repeat();
        if let Some(repeat) = repeat
            && self.position < repeat.start
        {
            return self.fade_boundary(self.next_stop()).min(repeat.start);
        }
        self.fade_boundary(self.next_stop())
            .min(self.fade_boundary(repeat.map(|repeat| repeat.end)))
    }

    fn fade_boundary(&self, end: Option<u64>) -> u64 {
        let boundary = |end: u64| {
            let fade_start = end.saturating_sub(self.fade_frames.into());
            if self.position < fade_start {
                fade_start
            } else {
                end
            }
        };
        end.map_or(self.song_frames(), boundary)
    }

    fn count_down(&mut self, frames: u64) {
        self.wait = self.wait.saturating_sub(frames);
        if self.wait == 0 {
            self.advance(TransportState::Playing);
        }
    }

    /// Toca um trecho que termina, no máximo, na próxima mudança.
    fn play(&mut self, run: &mut [f32], channels: usize, frames: u64) {
        let stop = self.next_stop();
        let repeat = self.current_repeat();
        let crossfade = self.crossfade(repeat);
        if let Some(deck) = &mut self.deck {
            let start = usize::try_from(self.position).unwrap_or(usize::MAX);
            deck.mix(start, run, channels, crossfade);
        }
        if let Some(stop) = stop {
            self.fade_into_stop(run, channels, stop);
        }
        self.apply_fade(run, channels);
        self.position += frames;

        if stop == Some(self.position) {
            // Já em silêncio, mesmo que outro fade de saída estivesse em andamento.
            if self.is_sounding() {
                self.state = TransportState::Paused;
            }
            self.gain = 0;
        }
        if let Some(repeat) = repeat
            && self.position >= repeat.end
        {
            if crossfade.is_some() {
                self.position = repeat.start;
                self.repeat.passes = self.repeat.passes.saturating_add(1);
                self.repeat.looping = None;
            } else {
                self.repeat = RepeatProgress::default();
            }
        }
    }

    /// Crossfade de volta ao início, se a posição estiver nele e o trecho for repetir.
    fn crossfade(&mut self, repeat: Option<Repeat>) -> Option<Crossfade> {
        let repeat = repeat?;
        if repeat.end - self.position > u64::from(self.fade_frames) {
            return None;
        }
        let progress = &mut self.repeat;
        let looping = *progress.looping.get_or_insert_with(|| {
            let last = |total| progress.passes.saturating_add(1) >= total;
            !progress.released && !repeat.passes.is_some_and(last)
        });
        looping.then_some(Crossfade {
            repeat,
            frames: self.fade_frames,
        })
    }

    /// Chega ao silêncio no último frame antes da parada, para não soar o que vem depois dela.
    fn fade_into_stop(&self, run: &mut [f32], channels: usize, stop: u64) {
        let left = stop - self.position;
        if left > u64::from(self.fade_frames) {
            return;
        }
        for (frame, left) in run.chunks_exact_mut(channels).zip((0..left).rev()) {
            let gain = left as f32 / self.fade_frames as f32;
            for sample in frame {
                *sample *= gain;
            }
        }
    }

    fn apply_fade(&mut self, run: &mut [f32], channels: usize) {
        let rising = self.is_sounding();
        if rising && self.gain == self.fade_frames {
            return;
        }
        for frame in run.chunks_exact_mut(channels) {
            self.gain = if rising {
                (self.gain + 1).min(self.fade_frames)
            } else {
                self.gain.saturating_sub(1)
            };
            let gain = self.gain as f32 / self.fade_frames as f32;
            for sample in frame {
                *sample *= gain;
            }
        }
    }

    fn retire(&mut self, unused: Retired) {
        if let Err(rtrb::PushError::Full(unused)) = self.retired.push(unused) {
            // `take_commands` garante o espaço. Se isso falhasse, vazar seria melhor que desalocar.
            std::mem::forget(unused);
        }
    }
}

#[cfg(test)]
mod tests {
    use assert_no_alloc::assert_no_alloc;
    use rtrb::RingBuffer;

    use super::*;
    use crate::audio::engine::mixer::{MixControls, OutputRoute, TrackSettings};
    use crate::audio::engine::timeline::{Action, Timeline};
    use crate::audio::loader::{Song, Stem};
    use TransportState::{Paused, Playing, Stopped, Waiting};

    const RATE: u32 = 48_000;
    const FADE: usize = 240;

    fn song(stems: Vec<Vec<Vec<f32>>>) -> Arc<Song> {
        Arc::new(Song {
            sample_rate: RATE,
            stems: stems
                .into_iter()
                .map(|channels| Stem {
                    name: String::new(),
                    channels,
                    unknown_delay: false,
                })
                .collect(),
            rejected_files: Vec::new(),
        })
    }

    const DEFAULT: TrackSettings = TrackSettings {
        gain: 1.0,
        muted: false,
        solo: false,
        output: OutputRoute::Pair(0),
    };

    /// Todas as pistas nas saídas 1-2, sem alterar o volume.
    fn deck(song: Arc<Song>) -> Box<Deck> {
        let controls = MixControls::new(&vec![DEFAULT; song.stems.len()]);
        Box::new(Deck::new(song, Arc::new(controls), Arc::default()))
    }

    fn constant(value: f32, frames: usize) -> Arc<Song> {
        song(vec![vec![vec![value; frames]]])
    }

    /// Cada amostra identifica o próprio frame, sem perda em `f32`.
    fn ramp(frames: usize) -> Arc<Song> {
        song(vec![vec![(0..frames).map(|i| i as f32).collect()]])
    }

    struct Rig {
        commands: Producer<Command>,
        retired: Consumer<Retired>,
        clock: Arc<EngineClock>,
        renderer: Renderer,
    }

    impl Rig {
        fn new(song: Option<Arc<Song>>) -> Self {
            Self::with_retired_capacity(song, 8)
        }

        fn with_retired_capacity(song: Option<Arc<Song>>, capacity: usize) -> Self {
            let (commands, consumer) = RingBuffer::new(16);
            let (producer, retired) = RingBuffer::new(capacity);
            let clock = Arc::new(EngineClock::default());
            let renderer =
                Renderer::new(consumer, producer, Arc::clone(&clock), song.map(deck), RATE);
            Self {
                commands,
                retired,
                clock,
                renderer,
            }
        }

        fn send(&mut self, command: Command) {
            assert!(self.commands.push(command).is_ok(), "fila cheia");
        }

        /// Uma callback estéreo; devolve o canal esquerdo.
        fn run(&mut self, frames: usize) -> Vec<f32> {
            let mut out = vec![f32::NAN; frames * 2];
            assert_no_alloc(|| {
                self.renderer.take_commands();
                self.renderer.process(&mut out, 2);
            });
            out.chunks(2).map(|frame| frame[0]).collect()
        }
    }

    fn largest_step(samples: &[f32]) -> f32 {
        samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn starts_at_full_volume_and_stops_at_the_end() {
        let mut rig = Rig::new(Some(ramp(1000)));
        assert_eq!(rig.run(10), [0.0; 10]);
        rig.send(Command::Play);

        let out = rig.run(1200);

        let expected: Vec<f32> = (0..1000).map(|i| i as f32).collect();
        assert_eq!(out[..1000], expected);
        assert_eq!(out[1000..], [0.0; 200]);
        assert_eq!(rig.clock.transport(), (Stopped, 0));
        assert_eq!(rig.clock.device_frames(), 1210);
    }

    #[test]
    fn mixes_stems_of_different_lengths_and_centers_mono() {
        let mut rig = Rig::new(Some(song(vec![
            vec![vec![1.0; 2]],
            vec![vec![10.0; 3], vec![20.0; 3]],
        ])));
        rig.send(Command::Play);
        let mut out = [9.0; 16];

        rig.renderer.take_commands();
        rig.renderer.process(&mut out, 4);

        assert_eq!(out[..4], [11.0, 21.0, 0.0, 0.0]);
        assert_eq!(out[4..8], [11.0, 21.0, 0.0, 0.0]);
        assert_eq!(out[8..12], [10.0, 20.0, 0.0, 0.0]);
        assert_eq!(out[12..], [0.0; 4]);
    }

    #[test]
    fn a_single_output_receives_both_sides() {
        let mut rig = Rig::new(Some(song(vec![vec![vec![1.0; 2], vec![0.0; 2]]])));
        rig.send(Command::Play);
        let mut out = [0.0; 2];

        rig.renderer.take_commands();
        rig.renderer.process(&mut out, 1);

        assert_eq!(out, [0.5, 0.5]);
    }

    /// A mesma sequência de comandos, nos mesmos frames, com blocos de tamanhos diferentes.
    #[test]
    fn the_result_does_not_depend_on_the_block_size() {
        let render = |block: usize| {
            let mut rig = Rig::new(Some(ramp(20_000)));
            let mut out = Vec::new();
            for (command, frames) in [
                (Command::Play, 5000),
                (Command::Seek(12_000), 100),
                (Command::Seek(3000), 3000),
                (Command::Pause, 700),
                (Command::Play, 50),
                (Command::Stop, 400),
                (Command::Seek(19_000), 10),
                (Command::Play, 1500),
            ] {
                rig.send(command);
                rig.renderer.take_commands();
                let mut segment = vec![0.0; frames * 2];
                for chunk in segment.chunks_mut(block * 2) {
                    rig.renderer.process(chunk, 2);
                }
                out.extend(segment);
            }
            (out, rig.clock.transport(), rig.clock.device_frames())
        };

        let reference = render(1);
        for block in [64, 441, 4096] {
            assert!(render(block) == reference, "bloco de {block} frames");
        }
    }

    #[test]
    fn pause_keeps_the_position_and_play_resumes_from_it() {
        let mut rig = Rig::new(Some(ramp(10_000)));
        rig.send(Command::Play);
        rig.run(1000);
        rig.send(Command::Pause);
        let out = rig.run(1000);

        assert!(out[0] > 990.0, "o fade deve partir do som atual");
        assert_eq!(out[FADE - 1..], [0.0; 1000 - FADE + 1]);
        let position = (1000 + FADE) as u64;
        assert_eq!(rig.clock.transport(), (Paused, position));

        rig.send(Command::Play);
        let out = rig.run(1000);
        assert_eq!(out[FADE], (position as usize + FADE) as f32);
        assert_eq!(rig.clock.transport(), (Playing, position + 1000));
    }

    #[test]
    fn stop_returns_to_the_start() {
        let mut rig = Rig::new(Some(ramp(10_000)));
        rig.send(Command::Play);
        rig.run(1000);
        rig.send(Command::Stop);
        // O fade ainda não terminou, mas a posição já é a de destino.
        rig.run(10);
        assert_eq!(rig.clock.transport(), (Stopped, 0));
        rig.run(1000);

        rig.send(Command::Play);
        assert_eq!(rig.run(3), [0.0, 1.0, 2.0]);
    }

    #[test]
    fn seek_works_in_every_state_and_the_last_one_wins() {
        let mut rig = Rig::new(Some(ramp(10_000)));
        rig.send(Command::Seek(500));
        rig.run(1);
        assert_eq!(rig.clock.transport(), (Stopped, 500));

        rig.send(Command::Play);
        rig.run(1000);
        rig.send(Command::Seek(8000));
        rig.run(10);
        rig.send(Command::Seek(4000));
        let out = rig.run(1000);
        assert_eq!(rig.clock.transport().0, Playing);
        // Restavam FADE - 10 frames do fade de saída.
        assert_eq!(out[999], (4000 + 999 - (FADE - 10)) as f32);

        rig.send(Command::Pause);
        rig.run(1000);
        rig.send(Command::Seek(7000));
        assert_eq!(rig.run(100), [0.0; 100]);
        assert_eq!(rig.clock.transport(), (Paused, 7000));
    }

    #[test]
    fn seeking_past_the_end_while_playing_stops() {
        let mut rig = Rig::new(Some(ramp(10_000)));
        rig.send(Command::Play);
        rig.run(1000);
        rig.send(Command::Seek(u64::MAX));
        rig.run(1000);

        assert_eq!(rig.clock.transport(), (Stopped, 0));
    }

    #[test]
    fn transport_commands_never_click() {
        let mut rig = Rig::new(Some(constant(1.0, 100_000)));
        rig.send(Command::Play);
        let mut out = rig.run(1000);
        for (command, frames) in [
            (Command::Seek(5000), 100),
            (Command::Pause, 50),
            (Command::Play, 30),
            (Command::Seek(9000), 2000),
            (Command::Pause, 100),
            (Command::Play, 1000),
            (Command::Pause, 1000),
            (Command::Play, 1000),
            (Command::Stop, 1000),
        ] {
            rig.send(command);
            out.extend(rig.run(frames));
        }

        let step = largest_step(&out);
        assert!(step <= 1.01 / FADE as f32, "salto de {step}");
    }

    #[test]
    fn cueing_while_playing_fades_out_and_hands_back_the_old_song() {
        let old = constant(1.0, 10_000);
        let mut rig = Rig::new(Some(Arc::clone(&old)));
        rig.send(Command::Play);
        rig.run(1000);
        rig.send(Command::Cue(deck(constant(0.5, 10_000))));
        let out = rig.run(1000);

        assert!(largest_step(&out) <= 1.01 / FADE as f32);
        assert_eq!(rig.clock.transport(), (Stopped, 0));
        let Ok(Retired::Deck(retired)) = rig.retired.pop() else {
            panic!("música não devolvida");
        };
        assert!(Arc::ptr_eq(&retired.song, &old));

        rig.send(Command::Play);
        assert_eq!(rig.run(2), [0.5, 0.5]);
    }

    #[test]
    fn replaced_songs_are_never_dropped_by_the_renderer() {
        let songs: Vec<_> = (0..4).map(|_| constant(1.0, 10_000)).collect();
        let mut rig = Rig::with_retired_capacity(Some(Arc::clone(&songs[0])), 2);
        rig.send(Command::Play);
        rig.run(1000);
        for song in &songs[1..] {
            rig.send(Command::Cue(deck(Arc::clone(song))));
        }
        rig.run(10);
        rig.run(1000);

        // Fila cheia: a última troca espera, sem perder nenhuma música.
        assert!(songs.iter().all(|song| Arc::strong_count(song) == 2));

        while rig.retired.pop().is_ok() {}
        rig.run(1000);
        while rig.retired.pop().is_ok() {}
        let owners: Vec<_> = songs.iter().map(Arc::strong_count).collect();
        assert_eq!(owners, [1, 1, 1, 2]);
    }

    #[test]
    fn mixer_changes_do_not_depend_on_the_block_size() {
        let render = |block: usize| {
            let song = song(vec![vec![vec![0.7; 9000]], vec![vec![0.2; 9000]]]);
            let controls = Arc::new(MixControls::new(&[DEFAULT; 2]));
            let mut rig = Rig::new(None);
            rig.send(Command::Cue(Box::new(Deck::new(
                song,
                Arc::clone(&controls),
                Arc::default(),
            ))));
            rig.send(Command::Play);
            let mut out = Vec::new();
            for (track, settings, frames) in [
                (0, DEFAULT, 300),
                (
                    0,
                    TrackSettings {
                        gain: 0.3,
                        ..DEFAULT
                    },
                    200,
                ),
                (
                    1,
                    TrackSettings {
                        solo: true,
                        ..DEFAULT
                    },
                    900,
                ),
                (
                    1,
                    TrackSettings {
                        output: OutputRoute::Mono(1),
                        ..DEFAULT
                    },
                    1500,
                ),
            ] {
                controls.set(track, settings);
                rig.renderer.take_commands();
                let mut segment = vec![0.0; frames * 2];
                for chunk in segment.chunks_mut(block * 2) {
                    rig.renderer.process(chunk, 2);
                }
                out.extend(segment);
            }
            out
        };

        let reference = render(1);
        for block in [64, 441, 4096] {
            assert!(render(block) == reference, "bloco de {block} frames");
        }
    }

    #[test]
    fn a_mute_made_in_silence_leaks_nothing_on_play() {
        let song = constant(1.0, 10_000);
        let controls = Arc::new(MixControls::new(&[DEFAULT]));
        let mut rig = Rig::new(None);
        rig.send(Command::Cue(Box::new(Deck::new(
            song,
            Arc::clone(&controls),
            Arc::default(),
        ))));
        rig.run(10);
        controls.set(
            0,
            TrackSettings {
                muted: true,
                ..DEFAULT
            },
        );
        rig.send(Command::Play);
        assert_eq!(rig.run(1000), [0.0; 1000]);

        rig.send(Command::Pause);
        rig.run(1000);
        controls.set(0, DEFAULT);
        rig.send(Command::Play);
        // Só resta o fade do transporte.
        assert_eq!(rig.run(FADE)[FADE - 1], 1.0);
    }

    #[test]
    fn play_without_a_song_does_nothing() {
        let mut rig = Rig::new(None);
        rig.send(Command::Play);

        assert_eq!(rig.run(100), [0.0; 100]);
        assert_eq!(rig.clock.transport(), (Stopped, 0));
        assert_eq!(rig.clock.device_frames(), 100);
    }

    fn deck_with(song: Arc<Song>, actions: &[Action], at_end: AtEnd) -> Box<Deck> {
        let controls = MixControls::new(&vec![DEFAULT; song.stems.len()]);
        let timeline = Timeline::new(actions, at_end, song.frames() as u64, RATE);
        Box::new(Deck::new(
            song,
            Arc::new(controls),
            Arc::new(timeline.expect("linha do tempo")),
        ))
    }

    fn queue(decks: impl IntoIterator<Item = Box<Deck>>, more_pending: bool) -> Command {
        Command::Queue(Box::new(Upcoming::new(
            decks.into_iter().map(|deck| *deck).collect(),
            more_pending,
        )))
    }

    fn repeat(start: u64, end: u64, passes: Option<u32>) -> Action {
        Action::Repeat(Repeat { start, end, passes })
    }

    /// Amostras de `ramp` neste intervalo.
    fn frames(range: std::ops::Range<usize>) -> Vec<f32> {
        range.map(|i| i as f32).collect()
    }

    /// Toca `total` frames em callbacks de `block`, enviando cada comando antes do frame indicado.
    fn play_in_blocks(
        rig: &mut Rig,
        block: usize,
        total: usize,
        commands: Vec<(usize, Command)>,
    ) -> Vec<f32> {
        let mut out = Vec::new();
        let mut commands = commands.into_iter().peekable();
        while out.len() < total {
            while let Some((_, command)) = commands.next_if(|(at, _)| *at == out.len()) {
                rig.send(command);
            }
            let next = commands.peek().map_or(total, |(at, _)| *at);
            out.extend(rig.run(block.min(next - out.len())));
        }
        out
    }

    /// O último é maior que qualquer música dos testes.
    const BLOCKS: [usize; 5] = [1, 64, 441, 4096, 50_000];

    #[test]
    fn songs_are_joined_on_the_exact_frame_even_if_shorter_than_a_block() {
        for block in BLOCKS {
            let mut rig = Rig::new(None);
            let next = |frames| deck_with(ramp(frames), &[], AtEnd::Continue);
            let out = play_in_blocks(
                &mut rig,
                block,
                6000,
                vec![
                    (0, Command::Cue(next(1000))),
                    (
                        0,
                        queue(vec![next(10), next(1), next(700), deck(ramp(2000))], false),
                    ),
                    (0, Command::Play),
                ],
            );

            let expected = [1000, 10, 1, 700, 2000].map(|end| frames(0..end)).concat();
            assert!(out[..3711] == expected, "bloco de {block} frames");
            assert!(out[3711..].iter().all(|&sample| sample == 0.0));
            // Não há outra: a última volta ao início.
            assert_eq!(rig.clock.transport(), (Stopped, 0));
            rig.send(Command::Play);
            assert_eq!(rig.run(3), [0.0, 1.0, 2.0]);
            assert_eq!(rig.clock.device_frames(), 6003);
        }
    }

    #[test]
    fn stopping_at_the_end_prepares_the_next_song() {
        let mut rig = Rig::new(Some(ramp(1000)));
        rig.send(queue(vec![deck(constant(0.5, 1000))], false));
        rig.send(Command::Play);
        assert_eq!(rig.run(1500)[1000..], [0.0; 500]);
        assert_eq!(rig.clock.transport(), (Stopped, 0));

        rig.send(Command::Play);
        assert_eq!(rig.run(2), [0.5, 0.5]);
    }

    #[test]
    fn the_wait_between_songs_is_exact() {
        for block in BLOCKS {
            let mut rig = Rig::new(None);
            let out = play_in_blocks(
                &mut rig,
                block,
                4000,
                vec![
                    (
                        0,
                        Command::Cue(deck_with(ramp(1000), &[], AtEnd::ContinueAfter(777))),
                    ),
                    (0, queue(vec![deck(constant(0.5, 9000))], false)),
                    (0, Command::Play),
                ],
            );
            assert_eq!(out[999], 999.0);
            assert_eq!(out[1000..1777], [0.0; 777], "bloco de {block} frames");
            assert_eq!(out[1777..], [0.5; 4000 - 1777]);
        }
    }

    #[test]
    fn the_operator_can_change_the_wait() {
        let waiting = || {
            let mut rig = Rig::new(None);
            rig.send(Command::Cue(deck_with(
                ramp(1000),
                &[],
                AtEnd::ContinueAfter(5000),
            )));
            rig.send(queue(vec![deck(constant(0.5, 9000))], false));
            rig.send(Command::Play);
            rig.run(1100);
            assert_eq!(rig.clock.transport(), (Waiting, 1000));
            rig
        };

        let mut rig = waiting();
        rig.send(Command::Play);
        assert_eq!(rig.run(2), [0.5, 0.5]);

        let mut rig = waiting();
        rig.send(Command::Pause);
        assert_eq!(rig.run(9000), [0.0; 9000]);
        assert_eq!(rig.clock.transport(), (Paused, 1000));
        rig.send(Command::Play);
        assert_eq!(rig.run(2), [0.5, 0.5]);

        let mut rig = waiting();
        rig.send(Command::Stop);
        rig.run(9000);
        assert_eq!(rig.clock.transport(), (Stopped, 0));

        let mut rig = waiting();
        rig.send(Command::Seek(500));
        assert_eq!(rig.run(400)[399], 899.0);
        assert_eq!(rig.clock.transport(), (Playing, 900));
    }

    #[test]
    fn a_song_that_is_not_ready_stops_in_silence_and_never_starts_alone() {
        let mut rig = Rig::new(None);
        rig.send(Command::Cue(deck_with(ramp(1000), &[], AtEnd::Continue)));
        rig.send(queue(Vec::new(), true));
        rig.send(Command::Play);
        assert_eq!(rig.run(1500)[1000..], [0.0; 500]);
        assert_eq!(rig.clock.transport(), (Stopped, 1000));
        rig.send(Command::Play);
        assert_eq!(rig.run(100), [0.0; 100]);
        assert_eq!(rig.clock.transport(), (Stopped, 1000));

        rig.send(queue(vec![deck(constant(0.5, 1000))], false));
        assert_eq!(rig.run(100), [0.0; 100]);
        assert_eq!(rig.clock.transport(), (Stopped, 0));
        rig.send(Command::Play);
        assert_eq!(rig.run(2), [0.5, 0.5]);
    }

    #[test]
    fn replacing_the_queue_does_not_touch_the_current_song() {
        let mut rig = Rig::new(None);
        let removed = constant(1.0, 100);
        rig.send(Command::Cue(deck_with(ramp(2000), &[], AtEnd::Continue)));
        rig.send(queue(vec![deck(Arc::clone(&removed))], false));
        rig.send(Command::Play);
        let mut out = rig.run(1000);
        rig.send(queue(vec![deck(constant(0.5, 1000))], false));
        out.extend(rig.run(1500));

        assert_eq!(out[..2000], frames(0..2000));
        assert_eq!(out[2000..], [0.5; 500]);
        assert_eq!(Arc::strong_count(&removed), 2);
        while rig.retired.pop().is_ok() {}
        assert_eq!(Arc::strong_count(&removed), 1);
    }

    #[test]
    fn cueing_another_song_empties_the_queue() {
        let mut rig = Rig::new(Some(ramp(1000)));
        rig.send(queue(vec![deck(ramp(1000))], true));
        rig.send(Command::Cue(deck_with(
            constant(0.5, 100),
            &[],
            AtEnd::Continue,
        )));
        rig.send(Command::Play);
        assert_eq!(rig.run(300)[100..], [0.0; 200]);
        assert_eq!(rig.clock.transport(), (Stopped, 0));
    }

    #[test]
    fn a_stop_action_is_silent_from_its_frame_and_play_continues_from_it() {
        for block in BLOCKS {
            let mut rig = Rig::new(None);
            let song = deck_with(
                constant(1.0, 20_000),
                &[Action::Stop { at: 5000 }],
                AtEnd::Stop,
            );
            let out = play_in_blocks(
                &mut rig,
                block,
                9000,
                vec![
                    (0, Command::Cue(song)),
                    (0, Command::Play),
                    (8000, Command::Play),
                ],
            );
            assert_eq!(out[5000 - FADE - 1], 1.0);
            assert!(out[4998] > 0.0);
            assert_eq!(out[4999..8000], [0.0; 3001], "bloco de {block} frames");
            assert!(largest_step(&out) <= 1.01 / FADE as f32);
            assert_eq!(rig.clock.transport(), (Playing, 6000));
        }
    }

    #[test]
    fn a_stop_action_reached_while_pausing_does_not_click() {
        let mut rig = Rig::new(None);
        rig.send(Command::Cue(deck_with(
            constant(1.0, 20_000),
            &[Action::Stop { at: 5000 }],
            AtEnd::Stop,
        )));
        rig.send(Command::Play);
        let mut out = rig.run(4900);
        rig.send(Command::Pause);
        out.extend(rig.run(1000));

        assert!(largest_step(&out) <= 2.01 / FADE as f32);
        assert_eq!(out[4999..], [0.0; 901]);
        assert_eq!(rig.clock.transport(), (Paused, 5000));
    }

    #[test]
    fn a_section_repeats_the_exact_number_of_times() {
        // O trecho vai até o fim da música, que só termina depois da última passada.
        for (start, end) in [(1000, 7000), (0, 6000), (4000, 10_000)] {
            for block in BLOCKS {
                let mut rig = Rig::new(None);
                let actions = [repeat(start as u64, end as u64, Some(3))];
                let song = deck_with(ramp(10_000), &actions, AtEnd::Stop);
                let out = play_in_blocks(
                    &mut rig,
                    block,
                    24_000,
                    vec![(0, Command::Cue(song)), (0, Command::Play)],
                );

                let first = end - FADE;
                assert_eq!(out[..first], frames(0..first));
                assert_eq!(out[end..end + 6000 - FADE], frames(start..end - FADE));
                let rest = 10_000 - start;
                assert_eq!(
                    out[end + 6000..end + 6000 + rest],
                    frames(start..10_000),
                    "bloco de {block} frames"
                );
                assert_eq!(rig.clock.transport(), (Stopped, 0));
            }
        }
    }

    #[test]
    fn repeating_does_not_click() {
        // Um período não cabe um número inteiro de vezes no trecho.
        let wave = (0..20_000).map(|i| (i as f32 * 0.01).sin()).collect();
        let mut rig = Rig::new(None);
        let actions = [repeat(3000, 8123, Some(2))];
        rig.send(Command::Cue(deck_with(
            song(vec![vec![wave]]),
            &actions,
            AtEnd::Stop,
        )));
        rig.send(Command::Play);
        let step = largest_step(&rig.run(20_000));
        assert!(step <= 0.01 + 2.0 / FADE as f32, "salto de {step}");

        // Conteúdo igual dos dois lados: nenhuma variação de volume.
        let mut rig = Rig::new(None);
        rig.send(Command::Cue(deck_with(
            constant(1.0, 20_000),
            &actions,
            AtEnd::Stop,
        )));
        rig.send(Command::Play);
        assert!(largest_step(&rig.run(20_000)) < 1e-6);
    }

    #[test]
    fn an_open_repeat_ends_at_the_end_of_the_pass_in_which_it_is_released() {
        for (release_at, passes) in [
            (500, None),
            (2000, Some(1)),
            (13_000, Some(3)),
            // O crossfade de volta já começou: toca mais uma vez.
            (6900, Some(2)),
        ] {
            let render = |block| {
                let mut rig = Rig::new(None);
                let actions = [repeat(1000, 7000, None)];
                let song = deck_with(ramp(10_000), &actions, AtEnd::Stop);
                let commands = vec![
                    (0, Command::Cue(song)),
                    (0, Command::Play),
                    (release_at, Command::ReleaseRepeat),
                ];
                play_in_blocks(&mut rig, block, 40_000, commands)
            };
            let out = render(64);
            let last = out.iter().position(|&sample| sample == 9999.0);
            let expected = passes.map(|passes: usize| 9999 + (passes - 1) * 6000);
            assert_eq!(last, expected, "liberado em {release_at}");
            for block in BLOCKS {
                assert!(render(block) == out, "bloco de {block} frames");
            }
        }
    }

    #[test]
    fn seeking_restarts_the_count_and_pausing_keeps_it() {
        let play = |command: Command| {
            let mut rig = Rig::new(None);
            let actions = [repeat(1000, 7000, Some(2))];
            rig.send(Command::Cue(deck_with(ramp(10_000), &actions, AtEnd::Stop)));
            rig.send(Command::Play);
            // Na segunda e última passada.
            rig.run(8000);
            rig.send(command);
            rig.run(1000);
            rig.send(Command::Play);
            rig.run(6000);
            rig.clock.transport().1
        };
        assert_eq!(play(Command::Pause), 8240);
        assert!(play(Command::Seek(3000)) < 7000);
    }

    #[test]
    fn a_stop_inside_a_repeat_happens_in_every_pass() {
        let mut rig = Rig::new(None);
        let actions = [repeat(1000, 7000, Some(2)), Action::Stop { at: 4000 }];
        rig.send(Command::Cue(deck_with(ramp(10_000), &actions, AtEnd::Stop)));
        for expected in [(Paused, 4000), (Paused, 4000), (Stopped, 0)] {
            rig.send(Command::Play);
            rig.run(12_000);
            assert_eq!(rig.clock.transport(), expected);
        }
    }

    #[test]
    fn transport_commands_do_not_click_inside_a_repeat() {
        for at in (6700..7010).step_by(7) {
            for command in [Command::Pause, Command::Stop, Command::Seek(2000)] {
                let mut rig = Rig::new(None);
                let actions = [repeat(1000, 7000, None)];
                let song = deck_with(constant(1.0, 10_000), &actions, AtEnd::Stop);
                let out = play_in_blocks(
                    &mut rig,
                    64,
                    9000,
                    vec![(0, Command::Cue(song)), (0, Command::Play), (at, command)],
                );
                let step = largest_step(&out);
                assert!(step <= 1.01 / FADE as f32, "salto de {step} em {at}");
            }
        }
    }
}
