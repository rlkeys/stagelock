//! Processamento de áudio, independente do dispositivo.
//!
//! Tudo em `Renderer`, exceto a criação, roda na callback: sem alocar, desalocar, bloquear ou
//! causar panic.

use std::sync::Arc;

use rtrb::{Consumer, Producer};

use super::clock::{EngineClock, TransportState};
use super::mixer::Deck;

const FADE_MS: u32 = 5;
/// Uma troca pode devolver a música que esperava o fade e, depois, a que estava tocando.
const RETIRED_PER_CUE: usize = 2;

pub enum Command {
    Play,
    Pause,
    Stop,
    Seek(u64),
    Cue(Box<Deck>),
}

pub struct Renderer {
    commands: Consumer<Command>,
    /// Músicas substituídas, para serem desalocadas fora da callback.
    retired: Producer<Box<Deck>>,
    clock: Arc<EngineClock>,
    deck: Option<Box<Deck>>,
    state: TransportState,
    /// Próximo frame a ser lido.
    position: u64,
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
        retired: Producer<Box<Deck>>,
        clock: Arc<EngineClock>,
        deck: Option<Box<Deck>>,
        sample_rate: u32,
    ) -> Self {
        // Uma saída nova nunca começa tocando.
        let (state, position) = match clock.transport() {
            (TransportState::Playing, position) => (TransportState::Paused, position),
            other => other,
        };
        Self {
            commands,
            retired,
            clock,
            deck,
            state,
            position,
            next_deck: None,
            jump: None,
            gain: 0,
            fade_frames: (sample_rate * FADE_MS / 1000).max(1),
        }
    }

    /// Aplica os comandos pendentes e lê os ajustes do mixer. Chamar uma vez no início de cada callback.
    pub fn take_commands(&mut self) {
        while let Ok(command) = self.commands.peek() {
            if matches!(command, Command::Cue(_)) && self.retired.slots() < RETIRED_PER_CUE {
                // Sem espaço para devolver a música antiga; tenta de novo na próxima callback.
                break;
            }
            let Ok(command) = self.commands.pop() else {
                break;
            };
            match command {
                Command::Play if self.deck.is_some() || self.next_deck.is_some() => {
                    self.state = TransportState::Playing;
                }
                Command::Pause if self.state == TransportState::Playing => {
                    self.state = TransportState::Paused;
                }
                Command::Play | Command::Pause => {}
                Command::Stop => {
                    self.state = TransportState::Stopped;
                    self.jump = Some(0);
                }
                Command::Seek(frame) => {
                    let deck = self.next_deck.as_ref().or(self.deck.as_ref());
                    self.jump = Some(frame.min(deck.map_or(0, |deck| deck.song.frames() as u64)));
                }
                Command::Cue(deck) => {
                    self.state = TransportState::Stopped;
                    self.jump = Some(0);
                    if let Some(unused) = self.next_deck.replace(deck) {
                        self.retire(unused);
                    }
                }
            }
        }
        for deck in [&mut self.deck, &mut self.next_deck].into_iter().flatten() {
            deck.read_controls();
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
            self.mix(run, channels);
            self.apply_fade(run, channels);
            self.position += frames as u64;
            rest = tail;
        }
        self.settle();
        self.clock.advance_device(total as u64);
        self.clock
            .set_transport(self.state, self.jump.unwrap_or(self.position));
    }

    fn song_frames(&self) -> u64 {
        self.deck
            .as_ref()
            .map_or(0, |deck| deck.song.frames() as u64)
    }

    /// Se a música deve soar. Do contrário, o que estiver soando está em fade de saída.
    fn is_sounding(&self) -> bool {
        self.state == TransportState::Playing && self.jump.is_none() && self.next_deck.is_none()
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
                self.retire(old);
            }
            if let Some(position) = self.jump.take() {
                self.position = position;
            }
            if let Some(deck) = &mut self.deck {
                deck.skip_ramps();
            }
        }
        if !self.is_sounding() {
            return;
        }
        if self.position >= self.song_frames() {
            self.state = TransportState::Stopped;
            self.position = 0;
        } else if self.position == 0 && self.gain == 0 {
            // Não há som anterior a emendar, e um fade amaciaria o primeiro ataque.
            self.gain = self.fade_frames;
        }
    }

    /// Frames que podem ser processados de uma vez, com o fade em um só sentido. Zero em silêncio.
    fn run_length(&self, available: usize) -> usize {
        let fade = if !self.is_sounding() {
            self.gain as usize
        } else if self.gain < self.fade_frames {
            (self.fade_frames - self.gain) as usize
        } else {
            available
        };
        let left = self.song_frames().saturating_sub(self.position);
        available
            .min(fade)
            .min(usize::try_from(left).unwrap_or(usize::MAX))
    }

    fn mix(&mut self, run: &mut [f32], channels: usize) {
        if let Some(deck) = &mut self.deck {
            let start = usize::try_from(self.position).unwrap_or(usize::MAX);
            deck.mix(start, run, channels);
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

    fn retire(&mut self, deck: Box<Deck>) {
        if let Err(rtrb::PushError::Full(deck)) = self.retired.push(deck) {
            // `take_commands` garante o espaço. Se isso falhasse, vazar seria melhor que desalocar.
            std::mem::forget(deck);
        }
    }
}

#[cfg(test)]
mod tests {
    use assert_no_alloc::assert_no_alloc;
    use rtrb::RingBuffer;

    use super::*;
    use crate::audio::engine::mixer::{MixControls, OutputRoute, TrackSettings};
    use crate::audio::loader::{Song, Stem};
    use TransportState::{Paused, Playing, Stopped};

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
        Box::new(Deck::new(song, Arc::new(controls)))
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
        retired: Consumer<Box<Deck>>,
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
        let retired = rig.retired.pop().expect("música devolvida");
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
}
