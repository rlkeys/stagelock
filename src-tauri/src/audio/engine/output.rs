//! Opening the output device. Use only on the `audio-control` thread.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

#[cfg(windows)]
use cpal::HostId;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, DeviceId, ErrorKind, FromSample, I24, SampleFormat, SizedSample, StreamConfig,
};
use rtrb::{Consumer, RingBuffer};
use serde::{Deserialize, Serialize};

use super::health::{CallbackTimer, OutputStats};
use super::render::Renderer;
use crate::audio::device::DriverError;
use crate::message::{Explain, Message};

/// Frames processed at a time. Larger callbacks are split; their size may vary.
const BLOCK_FRAMES: usize = 512;
const ERROR_QUEUE: usize = 64;
/// Audio queued in WASAPI. By default there are 22 ms, and a skipped callback leaves only 2.
#[cfg(windows)]
const WASAPI_QUEUE_MS: u32 = 40;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputRequest {
    /// `OutputDevice::id`.
    pub device_id: String,
    pub sample_rate: u32,
    /// `None` uses the driver's preferred size.
    pub buffer_frames: Option<u32>,
}

impl OutputRequest {
    /// The same request, to open the interface again later.
    pub fn for_reopening(mut self) -> Self {
        if self.device_id.starts_with("asio:") {
            // The user may have chosen another size in the driver panel since.
            self.buffer_frames = None;
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputInfo {
    pub device_id: String,
    pub name: String,
    pub host: &'static str,
    pub channels: u16,
    /// Given by the driver, in order. Empty if the system has none.
    pub output_names: Vec<String>,
    /// The ones it accepts. Empty if they are only known from the listing.
    pub sample_rates: Vec<u32>,
    pub sample_rate: u32,
    pub buffer_frames: Option<u32>,
    pub sample_format: String,
}

#[derive(Debug, thiserror::Error)]
pub enum OutputError {
    #[error("the audio interface was not found or did not respond")]
    NotFound,
    #[error("unsupported sample format: {0}")]
    Format(SampleFormat),
    #[error("could not open the audio output: {0}")]
    Device(#[from] cpal::Error),
    #[error("the audio interface is not ready: {0}")]
    Driver(#[from] DriverError),
    #[error("internal failure while opening the audio output")]
    Panicked,
}

impl Explain for OutputError {
    fn explain(&self) -> Message {
        match self {
            Self::NotFound => Message::new("output.notFound", self),
            Self::Format(format) => {
                Message::new("output.format", self).with("format", format.to_string())
            }
            Self::Device(error) => {
                Message::new("output.device", self).with("detail", error.to_string())
            }
            Self::Driver(error) => {
                Message::new("output.driver", self).with("reason", error.explain())
            }
            Self::Panicked => Message::new("output.panicked", self),
        }
    }
}

/// Open output. Dropping this value closes the device.
pub struct OpenOutput {
    pub info: OutputInfo,
    /// Errors reported by the device, sometimes from the callback. Xruns are only counted.
    pub errors: Consumer<cpal::Error>,
    pub stats: Arc<OutputStats>,
    stream: Box<dyn DeviceStream>,
}

impl OpenOutput {
    /// Stops the driver, which stays loaded. To hear anything again, the output must be reopened.
    pub fn stop_driver(&self) -> Result<(), cpal::Error> {
        self.stream.stop_driver()
    }
}

/// `cpal::Stream`, or a simulated device in tests.
trait DeviceStream {
    fn stop_driver(&self) -> Result<(), cpal::Error>;
}

impl DeviceStream for cpal::Stream {
    fn stop_driver(&self) -> Result<(), cpal::Error> {
        #[cfg(windows)]
        if let cpal::platform::StreamInner::Asio(stream) = self.as_inner() {
            return stream.stop_driver();
        }
        Ok(())
    }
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
    #[cfg_attr(not(windows), expect(unused_mut))]
    let mut config = StreamConfig {
        channels: native.channels(),
        sample_rate: request.sample_rate,
        buffer_size: request
            .buffer_frames
            .map_or(BufferSize::Default, BufferSize::Fixed),
    };
    let stats = Arc::new(OutputStats::new(config.channels, config.sample_rate));
    #[cfg_attr(not(windows), expect(unused_mut))]
    let mut callback = Callback::new(renderer, Arc::clone(&stats));
    #[cfg(windows)]
    if id.host() == HostId::Wasapi {
        // Windows sets the size of each callback; this only changes how much audio is queued.
        config.buffer_size = BufferSize::Fixed(config.sample_rate * WASAPI_QUEUE_MS / 1000);
        callback.timer = CallbackTimer::with_queue();
    }
    let (stream, errors) = match native.sample_format() {
        SampleFormat::I16 => build::<i16>(&device, config, callback),
        SampleFormat::I24 => build::<I24>(&device, config, callback),
        SampleFormat::I32 => build::<i32>(&device, config, callback),
        SampleFormat::F32 => build::<f32>(&device, config, callback),
        format => return Err(OutputError::Format(format)),
    }?;
    // Called only once: pausing the stream would make ASIO repeat the last buffer.
    stream.play()?;

    Ok(OpenOutput {
        info: OutputInfo {
            device_id: request.device_id.clone(),
            name: device.description()?.name().to_owned(),
            host: id.host().name(),
            channels: config.channels,
            output_names: Vec::new(),
            sample_rates: Vec::new(),
            sample_rate: config.sample_rate,
            buffer_frames: stream.buffer_size().ok(),
            sample_format: native.sample_format().to_string(),
        },
        errors,
        stats,
        stream: Box::new(stream),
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
        move |out: &mut [T], info| {
            let time = info.timestamp();
            let latency = time.playback.saturating_duration_since(time.callback);
            callback.stats.health.set_latency(latency);
            callback.fill(out);
        },
        move |error| {
            // May run on the audio thread: it only counts or enqueues. Xruns stay out of the queue
            // so they never take the place of an error that requires reopening the output.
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
    /// Highest level at each output during this callback.
    peaks: Vec<f32>,
}

impl Callback {
    pub(super) fn new(renderer: Renderer, stats: Arc<OutputStats>) -> Self {
        let block = vec![0.0; BLOCK_FRAMES * stats.clips.channels()];
        let peaks = vec![0.0; stats.clips.channels()];
        Self {
            renderer,
            stats,
            timer: CallbackTimer::default(),
            block,
            peaks,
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
                let outputs = self.stats.clips.iter().zip(&mut self.peaks);
                for ((out, &sample), (clipped, peak)) in out.iter_mut().zip(frame).zip(outputs) {
                    if !(-1.0..=1.0).contains(&sample) {
                        clipped.store(clipped.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
                    }
                    let sample = safe(sample);
                    *peak = peak.max(sample.abs());
                    *out = T::from_sample_(sample);
                }
            }
        }
        self.stats.levels.raise(&mut self.peaks);
    }
}

/// The `cpal` conversions require values in [-1, 1): outside it, the 24-bit ones overflow.
fn safe(sample: f32) -> f32 {
    const MAX: f32 = 1.0 - f32::EPSILON / 2.0;
    if sample.is_finite() {
        sample.clamp(-1.0, MAX)
    } else {
        0.0
    }
}

/// Device without hardware: the test decides when it asks for audio or fails.
#[cfg(test)]
pub mod simulated {
    use std::sync::atomic::AtomicBool;
    use std::sync::{Mutex, Weak};

    use rtrb::Producer;

    use super::*;

    pub struct SimulatedDevice {
        /// The open output owns the callback, as in `cpal`.
        callback: Weak<Mutex<Callback>>,
        errors: Producer<cpal::Error>,
        stopped: Arc<AtomicBool>,
    }

    struct SimulatedStream {
        _callback: Arc<Mutex<Callback>>,
        stopped: Arc<AtomicBool>,
    }

    impl DeviceStream for SimulatedStream {
        fn stop_driver(&self) -> Result<(), cpal::Error> {
            self.stopped.store(true, Ordering::Relaxed);
            Ok(())
        }
    }

    pub fn open(request: &OutputRequest, renderer: Renderer) -> (OpenOutput, SimulatedDevice) {
        let stats = Arc::new(OutputStats::new(2, request.sample_rate));
        let callback = Arc::new(Mutex::new(Callback::new(renderer, Arc::clone(&stats))));
        let (sender, errors) = RingBuffer::new(ERROR_QUEUE);
        let stopped = Arc::new(AtomicBool::new(false));
        let device = SimulatedDevice {
            callback: Arc::downgrade(&callback),
            errors: sender,
            stopped: Arc::clone(&stopped),
        };
        let output = OpenOutput {
            info: OutputInfo {
                device_id: request.device_id.clone(),
                name: "Simulated".into(),
                host: "Test",
                channels: 2,
                output_names: Vec::new(),
                sample_rates: Vec::new(),
                sample_rate: request.sample_rate,
                buffer_frames: request.buffer_frames,
                sample_format: SampleFormat::F32.to_string(),
            },
            errors,
            stats,
            stream: Box::new(SimulatedStream {
                _callback: callback,
                stopped,
            }),
        };
        (output, device)
    }

    impl SimulatedDevice {
        pub fn is_open(&self) -> bool {
            self.callback.strong_count() > 0
        }

        pub fn is_stopped(&self) -> bool {
            self.stopped.load(Ordering::Relaxed)
        }

        pub fn run(&mut self, frames: usize) {
            let callback = self.callback.upgrade().expect("open output");
            let mut out = vec![0.0_f32; frames * 2];
            callback.lock().expect("callback").fill(&mut out);
        }

        pub fn fail(&mut self, kind: ErrorKind) {
            self.errors.push(kind.into()).expect("queue with room");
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
    use crate::audio::engine::timeline::{AtEnd, Timeline};
    use crate::audio::engine::{ClickSetup, Engine, HoldSilence, RescueMoment};
    use crate::audio::loader::pcm::{Pcm, stored};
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

    /// One mono track for each list of samples.
    fn song(sample_rate: u32, tracks: Vec<Vec<f32>>) -> Arc<Song> {
        let stem = |samples: Vec<f32>| Stem {
            name: String::new(),
            channels: vec![stored(&samples)],
            unknown_delay: false,
        };
        Arc::new(Song {
            sample_rate,
            stems: tracks.into_iter().map(stem).collect(),
            rejected_files: Vec::new(),
            pin: Default::default(),
        })
    }

    fn to_device<T: FromSample<f32>>(sample: f32) -> T {
        T::from_sample_(safe(sample))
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
            .expect("cue");
        engine.play().expect("play");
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
        engine.cue_song(loud, &outputs).expect("cue");
        engine.play().expect("play");
        let mut out = [9_i16; 400];

        let mut callback = Callback::new(renderer, stats);
        assert_no_alloc(|| callback.fill(&mut out));

        // The infinite sum becomes silence, without affecting the other outputs.
        assert!(
            out.chunks(4)
                .all(|frame| *frame == [i16::MAX, i16::MAX, 0, 0])
        );
        assert_eq!(engine.mixer_status().clipped_samples, [100, 0, 100, 0]);
        let levels = engine.live_status().levels;
        assert!(levels[0] > 0.999 && levels[0] < 1.0);
        assert!(levels[1] > 0.999 && levels[1] < 1.0);
        assert_eq!(levels[2..], [0.0, 0.0]);
        assert_eq!(engine.live_status().levels, [0.0; 4]);
    }

    /// Compares what each way of storing the audio costs in the callback, with the longest song a
    /// folder may have: 32 stereo tracks. Without an interface:
    ///
    /// `cargo test --release -- --ignored --nocapture storage_cost`
    #[test]
    #[ignore = "measures time, which depends on what else is running"]
    fn storage_cost_of_the_largest_song() {
        const TRACKS: usize = 32;
        const BUFFER: usize = 320;
        const RATE: usize = 48_000;
        const SECONDS: usize = 20;
        let deadline = Duration::from_secs_f64(BUFFER as f64 / RATE as f64);
        let measure = |name: &str, store: fn(&[f32]) -> Pcm| {
            // Far more than the cache of the processor, as in a real song.
            let channel = |index: usize| {
                let samples = (0..SECONDS * RATE).map(|n| (n * (index + 7) % 4096) as f32 / 1e6);
                store(&samples.collect::<Vec<_>>())
            };
            let stem = |index: usize| Stem {
                name: String::new(),
                channels: vec![channel(2 * index), channel(2 * index + 1)],
                unknown_delay: false,
            };
            let song = Arc::new(Song {
                sample_rate: RATE as u32,
                stems: (0..TRACKS).map(stem).collect(),
                rejected_files: Vec::new(),
                pin: Default::default(),
            });
            let megabytes = song.bytes() / 1_000_000;
            let engine = Engine::default();
            let (renderer, commands) = engine.prepare(RATE as u32);
            let stats = Arc::new(OutputStats::new(2, RATE as u32));
            engine.connect(commands, RATE as u32, Arc::clone(&stats));
            engine
                .cue_song(song, &[track(OutputRoute::Pair(0)); TRACKS])
                .expect("cue");
            engine.play().expect("play");
            let mut callback = Callback::new(renderer, stats);
            let mut out = [0_i32; 2 * BUFFER];
            let mut times: Vec<_> = (0..SECONDS * RATE / BUFFER)
                .map(|_| {
                    let start = Instant::now();
                    callback.fill(&mut out);
                    start.elapsed()
                })
                .collect();
            times.sort_unstable();
            let load = |time: Duration| 100.0 * time.as_secs_f64() / deadline.as_secs_f64();
            let mean = times.iter().sum::<Duration>() / times.len() as u32;
            println!(
                "{name}: {megabytes} MB, {:.2}% of the deadline on average, {:.2}% in the slowest \
                 1%, {:.2}% at worst",
                load(mean),
                load(times[times.len() * 99 / 100]),
                load(times[times.len() - 1]),
            );
        };
        for _ in 0..3 {
            measure("32-bit float", |samples| Pcm::Float(samples.to_vec()));
            measure("24 bits", stored);
        }
    }

    /// Load of the callback with one song and then with two at once, each with 32 stereo tracks,
    /// which is the most there can be. Without an interface:
    ///
    /// `cargo test --release -- --ignored --nocapture overlap_cost`
    #[test]
    #[ignore = "measures time, which depends on what else is running"]
    fn overlap_cost_of_the_largest_songs() {
        const TRACKS: usize = 32;
        const BUFFER: usize = 320;
        const RATE: usize = 48_000;
        const ALONE: usize = 5 * RATE;
        const TOGETHER: usize = 15 * RATE;
        let deadline = BUFFER as f64 / RATE as f64;
        let engine = Engine::default();
        let (renderer, commands) = engine.prepare(RATE as u32);
        let stats = Arc::new(OutputStats::new(2, RATE as u32));
        engine.connect(commands, RATE as u32, Arc::clone(&stats));
        let setup = |seed: usize| {
            let channel = |index: usize| {
                let samples = 0..ALONE + TOGETHER;
                let samples = samples.map(|n| (n * (index + seed) % 4096) as f32 / 1e6);
                stored(&samples.collect::<Vec<_>>())
            };
            let stem = |index: usize| Stem {
                name: String::new(),
                channels: vec![channel(2 * index), channel(2 * index + 1)],
                unknown_delay: false,
            };
            let song = Arc::new(Song {
                sample_rate: RATE as u32,
                stems: (0..TRACKS).map(stem).collect(),
                rejected_files: Vec::new(),
                pin: Default::default(),
            });
            let tracks = [track(OutputRoute::Pair(0)); TRACKS];
            let at_end = AtEnd::Overlap(TOGETHER as u64);
            engine.setup(song, &tracks, Timeline::ending(at_end), None, 0)
        };
        let [first, next] = [7, 11].map(|seed| setup(seed).expect("build"));
        let mut callback = Callback::new(renderer, stats);
        let mut out = [0_i32; 2 * BUFFER];
        for _ in 0..3 {
            let song = engine.cue(&first).expect("cue");
            engine
                .set_queue(song, &[Arc::clone(&next)], false)
                .expect("queue");
            engine.play().expect("play");
            for (name, frames) in [("one song", ALONE), ("two songs", TOGETHER)] {
                let together = engine.status().ending_frames > 0;
                assert_eq!(together, name == "two songs");
                let mut times: Vec<_> = (0..frames / BUFFER)
                    .map(|_| {
                        let start = Instant::now();
                        callback.fill(&mut out);
                        start.elapsed()
                    })
                    .collect();
                times.sort_unstable();
                let load = |time: Duration| 100.0 * time.as_secs_f64() / deadline;
                println!(
                    "{name}: {:.2}% of the deadline on average, {:.2}% in the slowest 1%, {:.2}% \
                     at worst",
                    load(times.iter().sum::<Duration>() / times.len() as u32),
                    load(times[times.len() * 99 / 100]),
                    load(times[times.len() - 1]),
                );
            }
            engine.stop().expect("stop");
            callback.fill(&mut out);
            engine.collect_unused();
        }
    }

    fn number(name: &str) -> Option<u32> {
        std::env::var(name).ok()?.parse().ok()
    }

    fn hardware_request() -> OutputRequest {
        OutputRequest {
            device_id: std::env::var("STAGELOCK_DEVICE").expect("set STAGELOCK_DEVICE"),
            sample_rate: number("STAGELOCK_RATE").unwrap_or(48_000),
            buffer_frames: number("STAGELOCK_BUFFER"),
        }
    }

    fn open_hardware(engine: &Engine, request: &OutputRequest) -> OpenOutput {
        engine
            .open_output(request.sample_rate, |renderer| open(request, renderer))
            .expect("open the output")
    }

    /// Reopens a real interface and checks that the process memory does not grow:
    ///
    /// `cargo test --release -- --ignored --nocapture reopening`
    ///
    /// Uses the variables of `soak_on_real_hardware`, plus `STAGELOCK_CYCLES`.
    #[test]
    #[ignore = "requires an audio interface"]
    fn reopening_real_hardware_does_not_leak() {
        fn private_bytes() -> u64 {
            let pid = Pid::from_u32(std::process::id());
            let mut system = System::new().expect("query the system");
            system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
            system.process(pid).expect("this process").virtual_memory()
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
                assert!(start.elapsed() < Duration::from_secs(5), "no audio");
                std::thread::sleep(Duration::from_millis(1));
            }
            engine.disconnect(false).expect("disconnect");
            engine.close_output(output);
            // The first cycles include what the driver allocates only once.
            if cycle == cycles / 4 {
                baseline = private_bytes();
            }
        }
        let grown = private_bytes().saturating_sub(baseline);
        println!("{cycles} openings, {grown} bytes more than after a quarter of them");
        assert!(grown < 5_000_000, "memory grew by {grown} bytes");
    }

    /// Folder with 12 stereo stems of 30 s, at a rate that requires resampling.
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
            std::fs::copy(&first, dir.join(&format!("{stem}.wav"))).expect("copy the stem");
        }
        dir
    }

    /// Stability test with a real interface. Not part of the automated suite:
    ///
    /// `cargo test --release -- --ignored --nocapture soak`
    ///
    /// Variables: `STAGELOCK_DEVICE` (ID, e.g. `asio:DUO-CAPTURE EX`), `STAGELOCK_MINUTES`,
    /// `STAGELOCK_RATE` and `STAGELOCK_BUFFER`. Plays 12 stereo stems with very quiet tones (-50
    /// dBFS) spread over the outputs, up to the 8th, with the click on the first and the life tone
    /// on the last, while continuously loading another 12-stem song that needs resampling.
    /// `STAGELOCK_LOAD=0` turns that loading off, for comparison.
    #[test]
    #[ignore = "requires an audio interface"]
    fn soak_on_real_hardware() {
        let request = hardware_request();
        let duration =
            Duration::from_secs(u64::from(number("STAGELOCK_MINUTES").unwrap_or(30)) * 60);
        let rate = f64::from(request.sample_rate);

        // As `audio-control` does while the output is open.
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
            .expect("turn on the life tone");
        watchdog::spawn(engine.clone()).expect("start the watchdog");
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
                grid: grid.expect("map"),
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
                    channels: vec![stored(&samples), stored(&samples)],
                    unknown_delay: false,
                }
            };
            Arc::new(Song {
                sample_rate: request.sample_rate,
                stems: (0..tracks).map(tone).collect(),
                rejected_files: Vec::new(),
                pin: Default::default(),
            })
        };
        let songs = [tones(60), tones(45)];
        let direct: Vec<_> = (0..tracks)
            .map(|i| track(OutputRoute::Mono(i % outputs)))
            .collect();
        engine
            .cue_song(Arc::clone(&songs[0]), &direct)
            .expect("cue");
        engine.play().expect("play");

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
                        Err(error) => panic!("load during the song: {error}"),
                    }
                }
                loaded
            })
        };

        // The driver startup does not count towards the measured rate.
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
            assert!(status.device_frames >= last_frame, "the clock went back");
            if status.device_frames > last_frame {
                last_frame = status.device_frames;
                last_advance = now;
            }
            longest_stall = longest_stall.max(now - last_advance);
            assert!(
                longest_stall < Duration::from_secs(2),
                "the device stopped asking for audio"
            );
            while let Ok(error) = output.errors.pop() {
                errors += 1;
                println!("{:?}: {error}", start.elapsed());
            }
            engine.collect_unused();
            let health = engine.output_health().expect("open output");
            if health.late + health.driver_xruns > failures {
                failures = health.late + health.driver_xruns;
                println!(
                    "{:?}: {} late callbacks and {} xruns; longest stall {longest_stall:?}, \
                     last command {:?} ago",
                    start.elapsed(),
                    health.late,
                    health.driver_xruns,
                    Duration::from_millis(1700).saturating_sub(next_action - now),
                );
            }

            // Pace of a fader being dragged, with an occasional mute, solo and output change.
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
                    .expect("mixer change");
                let volumes = vec![1.0 - phase as f32 / 198.0; usize::from(outputs)];
                engine
                    .set_output_volumes(0, &volumes)
                    .expect("master change");
                mixer_actions += 1;
            }
            if now >= next_action {
                next_action += Duration::from_millis(1700);
                match actions % 8 {
                    // Holds 2 s of the current song, then takes it almost to the end to join the
                    // next in the queue.
                    6 => {
                        let status = engine.status();
                        let start = status.position_frames;
                        let end = start + 2 * u64::from(request.sample_rate);
                        let song = status.song.expect("song");
                        // Half of them in silence, which then comes back with a fade.
                        if actions % 16 == 6 {
                            let silence = HoldSilence {
                                keep: Vec::new(),
                                fade: true,
                            };
                            engine.hold_bars(song, 1, RescueMoment::Beat, Some(&silence))
                        } else {
                            engine.hold(song, start, end)
                        }
                    }
                    7 => {
                        let status = engine.status();
                        let half_second = u64::from(request.sample_rate) / 2;
                        engine.schedule_jump(
                            status.song.expect("song"),
                            status.position_frames + half_second,
                            status.song_frames.expect("duration") - half_second,
                        )
                    }
                    0 => engine.seek(
                        engine.status().song.expect("song"),
                        u64::from(actions * 7919) % (30 * u64::from(request.sample_rate)),
                    ),
                    1 => engine.pause(),
                    2 | 5 => engine.play(),
                    3 => engine.stop(),
                    _ => {
                        let setup = |index: usize| {
                            let song = Arc::clone(&songs[index % 2]);
                            let click = click(&song);
                            // Half of them start over the end of the previous one.
                            let at_end = match index % 2 {
                                0 => AtEnd::Overlap(u64::from(request.sample_rate) / 4),
                                _ => AtEnd::Continue,
                            };
                            engine.setup(song, &direct, Timeline::ending(at_end), click, 0)
                        };
                        let first = actions as usize / 8;
                        let queue = [first + 1, first + 2].map(|i| setup(i).expect("build"));
                        setup(first)
                            .and_then(|setup| engine.cue(&setup))
                            .and_then(|song| engine.set_queue(song, &queue, false))
                    }
                }
                .expect("transport command");
                actions += 1;
            }
            if now >= next_report {
                next_report += Duration::from_secs(300);
                println!(
                    "{:?}: {last_frame} frames, {errors} errors",
                    start.elapsed()
                );
            }
        }

        finished.store(true, Ordering::Relaxed);
        cancel.store(true, Ordering::Relaxed);
        let loaded = loader.join().expect("parallel loading");
        let health = engine.output_health().expect("open output");
        println!("{loaded} songs loaded, {health:?}");
        let elapsed = (last_advance - start).as_secs_f64();
        let measured = (last_frame - first_frame) as f64 / elapsed;
        let ppm = (measured / rate - 1.0) * 1e6;
        println!(
            "{elapsed:.0} s, measured rate {measured:.2} Hz ({ppm:+.0} ppm), longest stall \
             {longest_stall:?}, {actions} commands, {mixer_actions} mixer changes, {errors} errors"
        );
        let clipped = engine.mixer_status().clipped_samples;
        assert_eq!(
            engine.life_tone_status().fault,
            None,
            "the tone was silenced"
        );
        assert!(clipped.iter().all(|&n| n == 0), "clipping: {clipped:?}");
        engine.stop().expect("stop");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(engine.status().state, TransportState::Stopped);
        engine.disconnect(false).expect("disconnect");
        engine.close_output(output);
        assert_eq!(errors, 0, "the device reported errors");
        assert_eq!(
            (health.driver_xruns, health.late),
            (0, 0),
            "there were glitches"
        );
        assert!(health.worst_load < 0.5, "callback too slow");
        assert!(
            ppm.abs() < 1000.0,
            "the clock does not keep up with real time"
        );
    }
}
