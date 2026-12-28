//! Abertura do dispositivo de saída. Usar apenas na thread `audio-control`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::str::FromStr;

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

/// Saída aberta. Descartar este valor fecha o dispositivo.
pub struct OpenOutput {
    pub info: OutputInfo,
    /// Erros relatados pelo dispositivo, às vezes a partir da callback.
    pub errors: Consumer<cpal::Error>,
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
    let (stream, errors) = match native.sample_format() {
        SampleFormat::I16 => build::<i16>(&device, config, renderer),
        SampleFormat::I24 => build::<I24>(&device, config, renderer),
        SampleFormat::I32 => build::<i32>(&device, config, renderer),
        SampleFormat::F32 => build::<f32>(&device, config, renderer),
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
        _stream: stream,
    })
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
    renderer: Renderer,
) -> Result<(cpal::Stream, Consumer<cpal::Error>), cpal::Error> {
    let (mut error_sender, errors) = RingBuffer::new(ERROR_QUEUE);
    let mut callback = Callback::new(renderer, config.channels);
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
    channels: usize,
    block: Vec<f32>,
}

impl Callback {
    fn new(renderer: Renderer, channels: u16) -> Self {
        let channels = usize::from(channels.max(1));
        Self {
            renderer,
            channels,
            block: vec![0.0; BLOCK_FRAMES * channels],
        }
    }

    fn fill<T: FromSample<f32>>(&mut self, out: &mut [T]) {
        self.renderer.take_commands();
        for out in out.chunks_mut(self.block.len()) {
            let Some(block) = self.block.get_mut(..out.len()) else {
                return;
            };
            self.renderer.process(block, self.channels);
            for (out, sample) in out.iter_mut().zip(block) {
                *out = to_device(*sample);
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
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::audio::engine::Engine;
    use crate::audio::engine::clock::TransportState;
    use crate::audio::loader::{Song, Stem};

    fn mono(sample_rate: u32, samples: Vec<f32>) -> Arc<Song> {
        Arc::new(Song {
            sample_rate,
            stems: vec![Stem {
                name: String::new(),
                channels: vec![samples],
                unknown_delay: false,
            }],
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
        engine.connect(commands, 48_000);
        engine
            .cue(mono(48_000, vec![0.25; 10_000]))
            .expect("preparar");
        engine.play().expect("tocar");
        let mut callback = Callback::new(renderer, 3);
        let frames = BLOCK_FRAMES * 3 + 7;
        let mut out = vec![9_i16; frames * 3];

        callback.fill(&mut out);

        assert!(out.chunks(3).all(|frame| *frame == [8192, 8192, 0]));
        assert_eq!(engine.status().device_frames, frames as u64);
        assert_eq!(engine.status().position_frames, frames as u64);
    }

    /// Teste de estabilidade com uma interface real. Não roda na bateria automática:
    ///
    /// `cargo test --release -- --ignored --nocapture soak`
    ///
    /// Variáveis: `STAGELOCK_DEVICE` (ID, ex.: `asio:DUO-CAPTURE EX`), `STAGELOCK_MINUTES`,
    /// `STAGELOCK_RATE` e `STAGELOCK_BUFFER`. Toca um tom de 440 Hz bem baixo (-50 dBFS).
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
        let tone = |seconds: usize| {
            let step = std::f64::consts::TAU * 440.0 / rate;
            let frames = seconds * request.sample_rate as usize;
            let samples = (0..frames).map(|i| ((i as f64 * step).sin() * 0.003) as f32);
            mono(request.sample_rate, samples.collect())
        };
        let songs = [tone(60), tone(45)];

        let engine = Engine::default();
        let mut output = engine.open_output(&request).expect("abrir a saída");
        println!("{:?}", output.device.info);
        engine.cue(Arc::clone(&songs[0])).expect("preparar");
        engine.play().expect("tocar");

        // A partida do driver não conta na medida da taxa.
        std::thread::sleep(Duration::from_secs(2));
        let start = Instant::now();
        let first_frame = engine.status().device_frames;
        let (mut last_frame, mut last_advance) = (first_frame, start);
        let mut longest_stall = Duration::ZERO;
        let (mut errors, mut actions) = (0, 0_u32);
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

            if now >= next_action {
                next_action += Duration::from_millis(1700);
                match actions % 6 {
                    0 => engine
                        .seek(u64::from(actions * 7919) % (30 * u64::from(request.sample_rate))),
                    1 => engine.pause(),
                    2 | 5 => engine.play(),
                    3 => engine.stop(),
                    _ => engine.cue(Arc::clone(&songs[actions as usize / 6 % 2])),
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
             avanço {longest_stall:?}, {actions} comandos, {errors} erros"
        );
        engine.stop().expect("parar");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(engine.status().state, TransportState::Stopped);
        engine.disconnect(false).expect("desconectar");
        engine.close_output(output);
        assert_eq!(errors, 0, "o dispositivo relatou erros");
        assert!(ppm.abs() < 1000.0, "o relógio não acompanha o tempo real");
    }
}
