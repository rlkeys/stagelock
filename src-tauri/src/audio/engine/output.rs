//! Abertura do dispositivo de saída. Usar apenas na thread `audio-control`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, DeviceId, FromSample, I24, SampleFormat, SizedSample, StreamConfig};
use rtrb::{Consumer, RingBuffer};
use serde::{Deserialize, Serialize};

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
    #[error("falha interna ao abrir a saída de áudio")]
    Panicked,
}

/// Amostras cortadas em cada saída física, por passarem de 0 dBFS ou serem inválidas. Só a callback
/// escreve.
#[derive(Debug)]
pub struct ClipCounters(Box<[AtomicU64]>);

impl ClipCounters {
    pub fn new(channels: u16) -> Self {
        Self((0..channels.max(1)).map(|_| AtomicU64::new(0)).collect())
    }

    pub fn channels(&self) -> usize {
        self.0.len()
    }

    pub fn totals(&self) -> Vec<u64> {
        self.0.iter().map(|n| n.load(Ordering::Relaxed)).collect()
    }
}

/// Saída aberta. Descartar este valor fecha o dispositivo.
pub struct OpenOutput {
    pub info: OutputInfo,
    /// Erros relatados pelo dispositivo, às vezes a partir da callback.
    pub errors: Consumer<cpal::Error>,
    pub clips: Arc<ClipCounters>,
    _stream: cpal::Stream,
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
    let clips = Arc::new(ClipCounters::new(config.channels));
    let callback = Callback::new(renderer, Arc::clone(&clips));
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
        clips,
        _stream: stream,
    })
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
    mut callback: Callback,
) -> Result<(cpal::Stream, Consumer<cpal::Error>), cpal::Error> {
    let (mut error_sender, errors) = RingBuffer::new(ERROR_QUEUE);
    let stream = device.build_output_stream(
        config,
        move |out: &mut [T], _| callback.fill(out),
        move |error| {
            // Pode rodar na thread de áudio: só enfileira. Com a fila cheia, os primeiros bastam.
            let _ = error_sender.push(error);
        },
        None,
    )?;
    Ok((stream, errors))
}

struct Callback {
    renderer: Renderer,
    clips: Arc<ClipCounters>,
    block: Vec<f32>,
}

impl Callback {
    fn new(renderer: Renderer, clips: Arc<ClipCounters>) -> Self {
        let block = vec![0.0; BLOCK_FRAMES * clips.channels()];
        Self {
            renderer,
            clips,
            block,
        }
    }

    fn fill<T: FromSample<f32>>(&mut self, out: &mut [T]) {
        let channels = self.clips.channels();
        self.renderer.take_commands();
        for out in out.chunks_mut(self.block.len()) {
            let Some(block) = self.block.get_mut(..out.len()) else {
                return;
            };
            self.renderer.process(block, channels);
            for (out, frame) in out.chunks_mut(channels).zip(block.chunks(channels)) {
                for ((out, &sample), clipped) in out.iter_mut().zip(frame).zip(&self.clips.0) {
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

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::audio::engine::Engine;
    use crate::audio::engine::clock::TransportState;
    use crate::audio::engine::mixer::{OutputRoute, TrackSettings};
    use crate::audio::loader::{Song, Stem};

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
        let (renderer, commands, _retired) = engine.prepare(48_000);
        let clips = Arc::new(ClipCounters::new(3));
        engine.connect(commands, 48_000, Arc::clone(&clips));
        let quiet = song(48_000, vec![vec![0.25; 10_000]]);
        engine
            .cue(quiet, &[track(OutputRoute::Pair(0))])
            .expect("preparar");
        engine.play().expect("tocar");
        let mut callback = Callback::new(renderer, clips);
        let frames = BLOCK_FRAMES * 3 + 7;
        let mut out = vec![9_i16; frames * 3];

        callback.fill(&mut out);

        assert!(out.chunks(3).all(|frame| *frame == [8192, 8192, 0]));
        assert_eq!(engine.status().device_frames, frames as u64);
        assert_eq!(engine.status().position_frames, frames as u64);
    }

    #[test]
    fn loud_sums_are_limited_and_counted_per_output() {
        let engine = Engine::default();
        let (renderer, commands, _retired) = engine.prepare(48_000);
        let clips = Arc::new(ClipCounters::new(4));
        engine.connect(commands, 48_000, Arc::clone(&clips));
        let values = [0.75, 0.75, 1.0, f32::MAX, f32::MAX];
        let loud = song(48_000, values.map(|value| vec![value; 1000]).to_vec());
        let outputs = [0, 0, 1, 2, 2].map(|channel| track(OutputRoute::Mono(channel)));
        engine.cue(loud, &outputs).expect("preparar");
        engine.play().expect("tocar");
        let mut out = [9_i16; 400];

        Callback::new(renderer, clips).fill(&mut out);

        // A soma infinita vira silêncio, sem afetar as outras saídas.
        assert!(
            out.chunks(4)
                .all(|frame| *frame == [i16::MAX, i16::MAX, 0, 0])
        );
        assert_eq!(engine.mixer_status().clipped_samples, [100, 0, 100, 0]);
    }

    /// Teste de estabilidade com uma interface real. Não roda na bateria automática:
    ///
    /// `cargo test --release -- --ignored --nocapture soak`
    ///
    /// Variáveis: `STAGELOCK_DEVICE` (ID, ex.: `asio:DUO-CAPTURE EX`), `STAGELOCK_MINUTES`,
    /// `STAGELOCK_RATE` e `STAGELOCK_BUFFER`. Toca um tom bem baixo (-50 dBFS) em cada saída, até a 8ª:
    /// 440 Hz na primeira e 110 Hz a mais em cada uma das seguintes.
    #[test]
    #[ignore = "exige uma interface de áudio"]
    fn soak_on_real_hardware() {
        fn number(name: &str) -> Option<u32> {
            std::env::var(name).ok()?.parse().ok()
        }
        let request = OutputRequest {
            device_id: std::env::var("STAGELOCK_DEVICE").expect("defina STAGELOCK_DEVICE"),
            sample_rate: number("STAGELOCK_RATE").unwrap_or(48_000),
            buffer_frames: number("STAGELOCK_BUFFER"),
        };
        let duration =
            Duration::from_secs(u64::from(number("STAGELOCK_MINUTES").unwrap_or(30)) * 60);
        let rate = f64::from(request.sample_rate);

        let engine = Engine::default();
        let mut output = engine.open_output(&request).expect("abrir a saída");
        println!("{:?}", output.device.info);
        let tracks = output.device.info.channels.min(8);
        let tones = |seconds: usize| {
            let frames = seconds * request.sample_rate as usize;
            let tone = |track: u16| {
                let step = std::f64::consts::TAU * (440.0 + 110.0 * f64::from(track)) / rate;
                let samples = (0..frames).map(|i| ((i as f64 * step).sin() * 0.003) as f32);
                samples.collect()
            };
            song(request.sample_rate, (0..tracks).map(tone).collect())
        };
        let songs = [tones(60), tones(45)];
        let direct: Vec<_> = (0..tracks).map(|i| track(OutputRoute::Mono(i))).collect();
        engine
            .cue(Arc::clone(&songs[0]), &direct)
            .expect("preparar");
        engine.play().expect("tocar");

        // A partida do driver não conta na medida da taxa.
        std::thread::sleep(Duration::from_secs(2));
        let start = Instant::now();
        let first_frame = engine.status().device_frames;
        let (mut last_frame, mut last_advance) = (first_frame, start);
        let mut longest_stall = Duration::ZERO;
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
            while let Ok(error) = output.device.errors.pop() {
                errors += 1;
                println!("{:?}: {error}", start.elapsed());
            }
            output.drop_retired_songs();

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
                        (index + 1) % tracks
                    } else {
                        index
                    }),
                };
                engine
                    .set_track(usize::from(index), settings)
                    .expect("ajuste do mixer");
                mixer_actions += 1;
            }
            if now >= next_action {
                next_action += Duration::from_millis(1700);
                match actions % 6 {
                    0 => engine
                        .seek(u64::from(actions * 7919) % (30 * u64::from(request.sample_rate))),
                    1 => engine.pause(),
                    2 | 5 => engine.play(),
                    3 => engine.stop(),
                    _ => engine.cue(Arc::clone(&songs[actions as usize / 6 % 2]), &direct),
                }
                .expect("comando de transporte");
                actions += 1;
            }
            if now >= next_report {
                next_report += Duration::from_secs(300);
                println!("{:?}: {last_frame} frames, {errors} erros", start.elapsed());
            }
        }

        let elapsed = (last_advance - start).as_secs_f64();
        let measured = (last_frame - first_frame) as f64 / elapsed;
        let ppm = (measured / rate - 1.0) * 1e6;
        println!(
            "{elapsed:.0} s, taxa medida {measured:.2} Hz ({ppm:+.0} ppm), maior intervalo sem \
             avanço {longest_stall:?}, {actions} comandos, {mixer_actions} ajustes, {errors} erros"
        );
        let clipped = engine.mixer_status().clipped_samples;
        assert!(clipped.iter().all(|&n| n == 0), "clipping: {clipped:?}");
        engine.stop().expect("parar");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(engine.status().state, TransportState::Stopped);
        engine.disconnect(false).expect("desconectar");
        engine.close_output(output);
        assert_eq!(errors, 0, "o dispositivo relatou erros");
        assert!(ppm.abs() < 1000.0, "o relógio não acompanha o tempo real");
    }
}
