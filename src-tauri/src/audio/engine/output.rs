//! Abertura do dispositivo de saída. Usar apenas na thread `audio-control`.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, DeviceId, ErrorKind, FromSample, I24, SampleFormat, SizedSample, StreamConfig,
};
use rtrb::{Consumer, RingBuffer};
use serde::{Deserialize, Serialize};

use super::health::{CallbackTimer, OutputStats};
use super::render::Renderer;

/// Frames processados por vez. Callbacks maiores são divididas; o tamanho delas pode variar.
const BLOCK_FRAMES: usize = 512;
const ERROR_QUEUE: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputRequest {
    /// `OutputDevice::id`.
    pub device_id: String,
    pub sample_rate: u32,
    /// `None` usa o tamanho preferido pelo driver.
    pub buffer_frames: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputInfo {
    pub device_id: String,
    pub name: String,
    pub host: &'static str,
    pub channels: u16,
    pub sample_rate: u32,
    pub buffer_frames: Option<u32>,
    pub sample_format: String,
}

#[derive(Debug, thiserror::Error)]
pub enum OutputError {
    #[error("a interface de áudio não foi encontrada ou não respondeu")]
    NotFound,
    #[error("formato de amostra não suportado: {0}")]
    Format(SampleFormat),
    #[error("não foi possível abrir a saída de áudio: {0}")]
    Device(#[from] cpal::Error),
    #[error("a interface de áudio não está pronta: {0}")]
    Driver(String),
    #[error("falha interna ao abrir a saída de áudio")]
    Panicked,
}

/// Saída aberta. Descartar este valor fecha o dispositivo.
pub struct OpenOutput {
    pub info: OutputInfo,
    /// Erros relatados pelo dispositivo, às vezes a partir da callback. Os xruns são só contados.
    pub errors: Consumer<cpal::Error>,
    pub stats: Arc<OutputStats>,
    /// `cpal::Stream`, ou um dispositivo simulado nos testes.
    _stream: Box<dyn Any>,
}

pub fn open(request: &OutputRequest, renderer: Renderer) -> Result<OpenOutput, OutputError> {
    catch_unwind(AssertUnwindSafe(|| try_open(request, renderer)))
        .unwrap_or(Err(OutputError::Panicked))
}

fn try_open(request: &OutputRequest, renderer: Renderer) -> Result<OpenOutput, OutputError> {
    let id = DeviceId::from_str(&request.device_id)?;
    let device = cpal::host_from_id(id.host())?
        .device_by_id(&id)
        .ok_or(OutputError::NotFound)?;
    let native = device.default_output_config()?;
    let config = StreamConfig {
        channels: native.channels(),
        sample_rate: request.sample_rate,
        buffer_size: request
            .buffer_frames
            .map_or(BufferSize::Default, BufferSize::Fixed),
    };
    let stats = Arc::new(OutputStats::new(config.channels, config.sample_rate));
    let callback = Callback::new(renderer, Arc::clone(&stats));
    let (stream, errors) = match native.sample_format() {
        SampleFormat::I16 => build::<i16>(&device, config, callback),
        SampleFormat::I24 => build::<I24>(&device, config, callback),
        SampleFormat::I32 => build::<i32>(&device, config, callback),
        SampleFormat::F32 => build::<f32>(&device, config, callback),
        format => return Err(OutputError::Format(format)),
    }?;
    // Única chamada: pausar o stream faria o ASIO repetir o último buffer.
    stream.play()?;

    Ok(OpenOutput {
        info: OutputInfo {
            device_id: request.device_id.clone(),
            name: device.description()?.name().to_owned(),
            host: id.host().name(),
            channels: config.channels,
            sample_rate: config.sample_rate,
            buffer_frames: stream.buffer_size().ok(),
            sample_format: native.sample_format().to_string(),
        },
        errors,
        stats,
        _stream: Box::new(stream),
    })
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
    mut callback: Callback,
) -> Result<(cpal::Stream, Consumer<cpal::Error>), cpal::Error> {
    let (mut error_sender, errors) = RingBuffer::new(ERROR_QUEUE);
    let stats = Arc::clone(&callback.stats);
    let stream = device.build_output_stream(
        config,
        move |out: &mut [T], _| callback.fill(out),
        move |error| {
            // Pode rodar na thread de áudio: só conta ou enfileira. Os xruns ficam fora da fila para
            // nunca tomarem o lugar de um erro que exige reabrir a saída.
            if error.kind() == ErrorKind::Xrun {
                stats.health.count_driver_xrun();
            } else if error_sender.push(error).is_err() {
                stats.health.count_lost_error();
            }
        },
        None,
    )?;
    Ok((stream, errors))
}

pub(super) struct Callback {
    renderer: Renderer,
    stats: Arc<OutputStats>,
    timer: CallbackTimer,
    block: Vec<f32>,
}

impl Callback {
    pub(super) fn new(renderer: Renderer, stats: Arc<OutputStats>) -> Self {
        let block = vec![0.0; BLOCK_FRAMES * stats.clips.channels()];
        Self {
            renderer,
            stats,
            timer: CallbackTimer::default(),
            block,
        }
    }

    pub(super) fn fill<T: FromSample<f32>>(&mut self, out: &mut [T]) {
        let frames = out.len() / self.stats.clips.channels();
        self.timer.begin(&self.stats.health, Instant::now(), frames);
        self.render(out);
        self.timer.end(&self.stats.health, Instant::now());
    }

    fn render<T: FromSample<f32>>(&mut self, out: &mut [T]) {
        let channels = self.stats.clips.channels();
        self.renderer.take_commands();
        for out in out.chunks_mut(self.block.len()) {
            let Some(block) = self.block.get_mut(..out.len()) else {
                return;
            };
            self.renderer.process(block, channels);
            for (out, frame) in out.chunks_mut(channels).zip(block.chunks(channels)) {
                for ((out, &sample), clipped) in
                    out.iter_mut().zip(frame).zip(self.stats.clips.iter())
                {
                    if !(-1.0..=1.0).contains(&sample) {
                        clipped.store(clipped.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
                    }
                    *out = to_device(sample);
                }
            }
        }
    }
}

/// As conversões do `cpal` exigem valores em [-1, 1): fora disso, as de 24 bits estouram.
fn to_device<T: FromSample<f32>>(sample: f32) -> T {
    const MAX: f32 = 1.0 - f32::EPSILON / 2.0;
    let safe = if sample.is_finite() {
        sample.clamp(-1.0, MAX)
    } else {
        0.0
    };
    T::from_sample_(safe)
}

/// Dispositivo sem hardware: o teste decide quando ele pede áudio ou falha.
#[cfg(test)]
pub mod simulated {
    use std::sync::{Mutex, Weak};

    use rtrb::Producer;

    use super::*;

    pub struct SimulatedDevice {
        /// A saída aberta é a dona da callback, como no `cpal`.
        callback: Weak<Mutex<Callback>>,
        errors: Producer<cpal::Error>,
    }

    pub fn open(request: &OutputRequest, renderer: Renderer) -> (OpenOutput, SimulatedDevice) {
        let stats = Arc::new(OutputStats::new(2, request.sample_rate));
        let callback = Arc::new(Mutex::new(Callback::new(renderer, Arc::clone(&stats))));
        let (sender, errors) = RingBuffer::new(ERROR_QUEUE);
        let device = SimulatedDevice {
            callback: Arc::downgrade(&callback),
            errors: sender,
        };
        let output = OpenOutput {
            info: OutputInfo {
                device_id: request.device_id.clone(),
                name: "Simulado".into(),
                host: "Teste",
                channels: 2,
                sample_rate: request.sample_rate,
                buffer_frames: request.buffer_frames,
                sample_format: SampleFormat::F32.to_string(),
            },
            errors,
            stats,
            _stream: Box::new(callback),
        };
        (output, device)
    }

    impl SimulatedDevice {
        pub fn is_open(&self) -> bool {
            self.callback.strong_count() > 0
        }

        pub fn run(&mut self, frames: usize) {
            let callback = self.callback.upgrade().expect("saída aberta");
            let mut out = vec![0.0_f32; frames * 2];
            callback.lock().expect("callback").fill(&mut out);
        }

        pub fn fail(&mut self, kind: ErrorKind) {
            self.errors.push(kind.into()).expect("fila com espaço");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    use assert_no_alloc::assert_no_alloc;
    use sysinfo::{Pid, ProcessesToUpdate, System};

    use super::*;
    use crate::audio::awake::KeepAwake;
    use crate::audio::click::sound::ClickSounds;
    use crate::audio::click::tempo::{BeatGrid, TempoChange, TempoMap};
    use crate::audio::engine::clock::TransportState;
    use crate::audio::engine::life_tone::LifeToneSettings;
    use crate::audio::engine::mixer::{OutputRoute, TrackSettings};
    use crate::audio::engine::timeline::AtEnd;
    use crate::audio::engine::{ClickSetup, Engine};
    use crate::audio::loader::priority::LowPriority;
    use crate::audio::loader::test_files::{TempDir, write_wav};
    use crate::audio::loader::{LoadError, Song, Stem, load_folder, memory};
    use crate::audio::watchdog;

    fn track(output: OutputRoute) -> TrackSettings {
        TrackSettings {
            gain: 1.0,
            muted: false,
            solo: false,
            output,
        }
    }

    /// Uma pista mono para cada lista de amostras.
    fn song(sample_rate: u32, tracks: Vec<Vec<f32>>) -> Arc<Song> {
        let stem = |samples| Stem {
            name: String::new(),
            channels: vec![samples],
            unknown_delay: false,
        };
        Arc::new(Song {
            sample_rate,
            stems: tracks.into_iter().map(stem).collect(),
            rejected_files: Vec::new(),
        })
    }

    #[test]
    fn converts_the_limits_of_every_format() {
        for (sample, i16, i24, i32) in [
            (0.0, 0, 0, 0),
            (0.5, 1 << 14, 1 << 22, 1 << 30),
            (-1.0, i16::MIN, -8_388_608, i32::MIN),
            (-7.0, i16::MIN, -8_388_608, i32::MIN),
            (1.0, i16::MAX, 8_388_607, 2_147_483_520),
            (7.0, i16::MAX, 8_388_607, 2_147_483_520),
            (f32::NAN, 0, 0, 0),
            (f32::INFINITY, 0, 0, 0),
        ] {
            assert_eq!(to_device::<i16>(sample), i16, "{sample}");
            assert_eq!(to_device::<I24>(sample).inner(), i24, "{sample}");
            assert_eq!(to_device::<i32>(sample), i32, "{sample}");
        }
        assert_eq!(to_device::<f32>(-0.25), -0.25);
        assert_eq!(to_device::<f32>(f32::NAN), 0.0);
        assert!(to_device::<f32>(3.0) <= 1.0);
    }

    #[test]
    fn callbacks_larger_than_the_block_are_filled_completely() {
        let engine = Engine::default();
        let (renderer, commands) = engine.prepare(48_000);
        let stats = Arc::new(OutputStats::new(3, 48_000));
        engine.connect(commands, 48_000, Arc::clone(&stats));
        let quiet = song(48_000, vec![vec![0.25; 10_000]]);
        engine
            .cue_song(quiet, &[track(OutputRoute::Pair(0))])
            .expect("preparar");
        engine.play().expect("tocar");
        let mut callback = Callback::new(renderer, stats);
        let frames = BLOCK_FRAMES * 3 + 7;
        let mut out = vec![9_i16; frames * 3];

        assert_no_alloc(|| callback.fill(&mut out));

        assert!(out.chunks(3).all(|frame| *frame == [8192, 8192, 0]));
        assert_eq!(engine.status().device_frames, frames as u64);
        assert_eq!(engine.status().position_frames, frames as u64);
    }

    #[test]
    fn loud_sums_are_limited_and_counted_per_output() {
        let engine = Engine::default();
        let (renderer, commands) = engine.prepare(48_000);
        let stats = Arc::new(OutputStats::new(4, 48_000));
        engine.connect(commands, 48_000, Arc::clone(&stats));
        let values = [0.75, 0.75, 1.0, f32::MAX, f32::MAX];
        let loud = song(48_000, values.map(|value| vec![value; 1000]).to_vec());
        let outputs = [0, 0, 1, 2, 2].map(|channel| track(OutputRoute::Mono(channel)));
        engine.cue_song(loud, &outputs).expect("preparar");
        engine.play().expect("tocar");
        let mut out = [9_i16; 400];

        let mut callback = Callback::new(renderer, stats);
        assert_no_alloc(|| callback.fill(&mut out));

        // A soma infinita vira silêncio, sem afetar as outras saídas.
        assert!(
            out.chunks(4)
                .all(|frame| *frame == [i16::MAX, i16::MAX, 0, 0])
        );
        assert_eq!(engine.mixer_status().clipped_samples, [100, 0, 100, 0]);
    }

    fn number(name: &str) -> Option<u32> {
        std::env::var(name).ok()?.parse().ok()
    }

    fn hardware_request() -> OutputRequest {
        OutputRequest {
            device_id: std::env::var("STAGELOCK_DEVICE").expect("defina STAGELOCK_DEVICE"),
            sample_rate: number("STAGELOCK_RATE").unwrap_or(48_000),
            buffer_frames: number("STAGELOCK_BUFFER"),
        }
    }

    fn open_hardware(engine: &Engine, request: &OutputRequest) -> OpenOutput {
        engine
            .open_output(request.sample_rate, |renderer| open(request, renderer))
            .expect("abrir a saída")
    }

    /// Reabre uma interface real e confere se a memória do processo não cresce:
    ///
    /// `cargo test --release -- --ignored --nocapture reopening`
    ///
    /// Usa as variáveis de `soak_on_real_hardware`, além de `STAGELOCK_CYCLES`.
    #[test]
    #[ignore = "exige uma interface de áudio"]
    fn reopening_real_hardware_does_not_leak() {
        fn private_bytes() -> u64 {
            let pid = Pid::from_u32(std::process::id());
            let mut system = System::new().expect("consultar o sistema");
            system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
            system.process(pid).expect("este processo").virtual_memory()
        }
        let request = hardware_request();
        let cycles = number("STAGELOCK_CYCLES").unwrap_or(200);
        let engine = Engine::default();
        let mut baseline = 0;
        for cycle in 0..cycles {
            let output = open_hardware(&engine, &request);
            let first = engine.status().device_frames;
            let start = Instant::now();
            while engine.status().device_frames == first {
                assert!(start.elapsed() < Duration::from_secs(5), "sem áudio");
                std::thread::sleep(Duration::from_millis(1));
            }
            engine.disconnect(false).expect("desconectar");
            engine.close_output(output);
            // Os primeiros ciclos incluem o que o driver aloca uma única vez.
            if cycle == cycles / 4 {
                baseline = private_bytes();
            }
        }
        let grown = private_bytes().saturating_sub(baseline);
        println!("{cycles} aberturas, {grown} bytes a mais que após um quarto delas");
        assert!(grown < 5_000_000, "a memória cresceu {grown} bytes");
    }

    /// Pasta com 12 stems estéreo de 30 s, em uma taxa que exige resampling.
    fn folder_to_resample(sample_rate: u32) -> TempDir {
        let source = if sample_rate == 44_100 {
            48_000
        } else {
            44_100
        };
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: source,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let dir = TempDir::new();
        let first = dir.join("0.wav");
        write_wav(&first, spec, 30 * source as usize, |frame, _| {
            (frame % 100) as f32 / 1000.0
        });
        for stem in 1..12 {
            std::fs::copy(&first, dir.join(&format!("{stem}.wav"))).expect("copiar stem");
        }
        dir
    }

    /// Teste de estabilidade com uma interface real. Não roda na bateria automática:
    ///
    /// `cargo test --release -- --ignored --nocapture soak`
    ///
    /// Variáveis: `STAGELOCK_DEVICE` (ID, ex.: `asio:DUO-CAPTURE EX`), `STAGELOCK_MINUTES`,
    /// `STAGELOCK_RATE` e `STAGELOCK_BUFFER`. Toca 12 stems estéreo com tons bem baixos (-50 dBFS),
    /// distribuídos entre as saídas, até a 8ª, com click na primeira e o Tom de Vida na última,
    /// enquanto carrega outra música de 12 stems, com
    /// resampling, sem parar. `STAGELOCK_LOAD=0` desliga esse carregamento, para comparar.
    #[test]
    #[ignore = "exige uma interface de áudio"]
    fn soak_on_real_hardware() {
        let request = hardware_request();
        let duration =
            Duration::from_secs(u64::from(number("STAGELOCK_MINUTES").unwrap_or(30)) * 60);
        let rate = f64::from(request.sample_rate);

        // Como faz a `audio-control` com a saída aberta.
        let _awake = KeepAwake::start();
        let engine = Engine::default();
        let mut output = open_hardware(&engine, &request);
        println!("{:?}", output.info);
        let outputs = output.info.channels.min(8) - 1;
        engine
            .set_life_tone(Some(LifeToneSettings {
                output: outputs,
                level_db: -50.0,
            }))
            .expect("ligar o Tom de Vida");
        watchdog::spawn(engine.clone()).expect("iniciar o watchdog");
        let sounds = Arc::new(ClickSounds::synthesized(request.sample_rate));
        let click = |song: &Song| {
            let map = TempoMap {
                first_beat: 0,
                changes: vec![TempoChange {
                    bar: 0,
                    beat: 0,
                    bpm: 137.0,
                    beats: 4,
                    unit: 4,
                    gradual: false,
                }],
            };
            let grid = BeatGrid::new(&map, 0, song.frames() as u64, song.sample_rate);
            Some(ClickSetup {
                grid: grid.expect("mapa"),
                sounds: Arc::clone(&sounds),
                settings: TrackSettings {
                    gain: 0.005,
                    ..track(OutputRoute::Mono(0))
                },
            })
        };
        let tracks = 12_u16;
        let tones = |seconds: usize| {
            let frames = seconds * request.sample_rate as usize;
            let tone = |track: u16| {
                let step = std::f64::consts::TAU * (440.0 + 110.0 * f64::from(track)) / rate;
                let samples = (0..frames).map(|i| ((i as f64 * step).sin() * 0.003) as f32);
                let samples: Vec<f32> = samples.collect();
                Stem {
                    name: String::new(),
                    channels: vec![samples.clone(), samples],
                    unknown_delay: false,
                }
            };
            Arc::new(Song {
                sample_rate: request.sample_rate,
                stems: (0..tracks).map(tone).collect(),
                rejected_files: Vec::new(),
            })
        };
        let songs = [tones(60), tones(45)];
        let direct: Vec<_> = (0..tracks)
            .map(|i| track(OutputRoute::Mono(i % outputs)))
            .collect();
        engine
            .cue_song(Arc::clone(&songs[0]), &direct)
            .expect("preparar");
        engine.play().expect("tocar");

        let folder = folder_to_resample(request.sample_rate);
        let cancel = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(number("STAGELOCK_LOAD") == Some(0)));
        let loader = {
            let (cancel, finished) = (Arc::clone(&cancel), Arc::clone(&finished));
            let rate = request.sample_rate;
            std::thread::spawn(move || {
                let _priority = LowPriority::enter();
                let mut loaded = 0;
                while !finished.load(Ordering::Relaxed) {
                    match load_folder(
                        folder.path(),
                        rate,
                        memory::available_bytes,
                        &cancel,
                        |_| {},
                    ) {
                        Ok(_) => loaded += 1,
                        Err(LoadError::Cancelled) => {}
                        Err(error) => panic!("carregar durante a música: {error}"),
                    }
                }
                loaded
            })
        };

        // A partida do driver não conta na medida da taxa.
        std::thread::sleep(Duration::from_secs(2));
        let start = Instant::now();
        let first_frame = engine.status().device_frames;
        let (mut last_frame, mut last_advance) = (first_frame, start);
        let mut longest_stall = Duration::ZERO;
        let mut failures = 0;
        let (mut errors, mut actions, mut mixer_actions) = (0, 0_u32, 0_u32);
        let mut next_mixer_action = start;
        let mut next_action = start;
        let mut next_report = start;
        while start.elapsed() < duration {
            std::thread::sleep(Duration::from_millis(1));
            let now = Instant::now();
            let status = engine.status();
            assert!(status.device_frames >= last_frame, "o relógio voltou");
            if status.device_frames > last_frame {
                last_frame = status.device_frames;
                last_advance = now;
            }
            longest_stall = longest_stall.max(now - last_advance);
            assert!(
                longest_stall < Duration::from_secs(2),
                "o dispositivo parou de pedir áudio"
            );
            while let Ok(error) = output.errors.pop() {
                errors += 1;
                println!("{:?}: {error}", start.elapsed());
            }
            engine.collect_unused();
            let health = engine.output_health().expect("saída aberta");
            if health.late + health.driver_xruns > failures {
                failures = health.late + health.driver_xruns;
                println!(
                    "{:?}: {} atrasos e {} xruns; maior intervalo sem avanço {longest_stall:?}, \
                     último comando há {:?}",
                    start.elapsed(),
                    health.late,
                    health.driver_xruns,
                    Duration::from_millis(1700).saturating_sub(next_action - now),
                );
            }

            // Ritmo de um fader sendo arrastado, com mute, solo e troca de saída de tempos em tempos.
            if now >= next_mixer_action {
                next_mixer_action += Duration::from_millis(20);
                let index = (mixer_actions / 100 % u32::from(tracks)) as u16;
                let phase = mixer_actions % 100;
                let settings = TrackSettings {
                    gain: phase as f32 / 99.0,
                    muted: (40..50).contains(&phase),
                    solo: (60..70).contains(&phase),
                    output: OutputRoute::Mono(if (80..90).contains(&phase) {
                        (index + 1) % outputs
                    } else {
                        index % outputs
                    }),
                };
                engine
                    .set_current_track(usize::from(index), settings)
                    .expect("ajuste do mixer");
                mixer_actions += 1;
            }
            if now >= next_action {
                next_action += Duration::from_millis(1700);
                match actions % 8 {
                    // Segura 2 s da música atual e depois a leva quase ao fim, para emendar na fila.
                    6 => {
                        let status = engine.status();
                        let start = status.position_frames;
                        let end = start + 2 * u64::from(request.sample_rate);
                        engine.hold(status.song.expect("música"), start, end)
                    }
                    7 => {
                        let status = engine.status();
                        let half_second = u64::from(request.sample_rate) / 2;
                        engine.schedule_jump(
                            status.song.expect("música"),
                            status.position_frames + half_second,
                            status.song_frames.expect("duração") - half_second,
                        )
                    }
                    0 => engine.seek(
                        engine.status().song.expect("música"),
                        u64::from(actions * 7919) % (30 * u64::from(request.sample_rate)),
                    ),
                    1 => engine.pause(),
                    2 | 5 => engine.play(),
                    3 => engine.stop(),
                    _ => {
                        let setup = |index: usize| {
                            let song = Arc::clone(&songs[index % 2]);
                            let click = click(&song);
                            engine.setup(song, &direct, &[], AtEnd::Continue, click, 0)
                        };
                        let first = actions as usize / 8;
                        let queue = [first + 1, first + 2].map(|i| setup(i).expect("montar"));
                        setup(first)
                            .and_then(|setup| engine.cue(&setup))
                            .and_then(|song| engine.set_queue(song, &queue, false))
                    }
                }
                .expect("comando de transporte");
                actions += 1;
            }
            if now >= next_report {
                next_report += Duration::from_secs(300);
                println!("{:?}: {last_frame} frames, {errors} erros", start.elapsed());
            }
        }

        finished.store(true, Ordering::Relaxed);
        cancel.store(true, Ordering::Relaxed);
        let loaded = loader.join().expect("carregamento em paralelo");
        let health = engine.output_health().expect("saída aberta");
        println!("{loaded} músicas carregadas, {health:?}");
        let elapsed = (last_advance - start).as_secs_f64();
        let measured = (last_frame - first_frame) as f64 / elapsed;
        let ppm = (measured / rate - 1.0) * 1e6;
        println!(
            "{elapsed:.0} s, taxa medida {measured:.2} Hz ({ppm:+.0} ppm), maior intervalo sem \
             avanço {longest_stall:?}, {actions} comandos, {mixer_actions} ajustes, {errors} erros"
        );
        let clipped = engine.mixer_status().clipped_samples;
        assert_eq!(
            engine.life_tone_status().fault,
            None,
            "o tom foi silenciado"
        );
        assert!(clipped.iter().all(|&n| n == 0), "clipping: {clipped:?}");
        engine.stop().expect("parar");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(engine.status().state, TransportState::Stopped);
        engine.disconnect(false).expect("desconectar");
        engine.close_output(output);
        assert_eq!(errors, 0, "o dispositivo relatou erros");
        assert_eq!((health.driver_xruns, health.late), (0, 0), "houve falhas");
        assert!(health.worst_load < 0.5, "callback lenta demais");
        assert!(ppm.abs() < 1000.0, "o relógio não acompanha o tempo real");
    }
}
