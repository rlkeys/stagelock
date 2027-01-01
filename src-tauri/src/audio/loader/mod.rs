//! Song loading: a folder of stems becomes planar PCM in memory, at the device rate, before `Play`.

mod check;
mod decode;
pub mod memory;
pub mod pcm;
mod pin;
pub mod priority;
mod resample;
mod waveform;

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde::Serialize;
use symphonia::core::errors::Error as SymphoniaError;

use crate::message::{Explain, Message};

use super::device::SHOW_SAMPLE_RATES;
pub use check::FolderCheck;
use decode::StemInfo;
use pcm::{Channel, Pcm};
use pin::SongPin;
pub use waveform::PEAKS_PER_SECOND;

const EXTENSIONS: [&str; 6] = ["wav", "aif", "aiff", "aifc", "flac", "mp3"];
/// Audio formats the app does not read. Used to warn that the file was left out.
const UNSUPPORTED_EXTENSIONS: [&str; 12] = [
    "aac", "alac", "ape", "caf", "m4a", "mp2", "mp4", "oga", "ogg", "opus", "wma", "wv",
];

/// Tracks in a song, mono or stereo.
pub const MAX_TRACKS: usize = 32;
const MAX_SOUND_SECONDS: u64 = 2;
/// Fraction of the peak below which the start of a click sound counts as silence (-60 dB).
const SOUND_SILENCE: f32 = 0.001;

/// Audio of a track. Immutable once loaded.
#[derive(Debug)]
pub struct Stem {
    /// File name.
    pub name: String,
    /// One buffer per channel (1 or 2), all with the same length.
    pub channels: Vec<Pcm>,
    pub unknown_delay: bool,
}

#[derive(Debug)]
pub struct Song {
    /// The first field, to be freed before the audio it refers to.
    pub pin: SongPin,
    pub sample_rate: u32,
    /// Stems may have different lengths; after the end of each one there is silence.
    pub stems: Vec<Stem>,
    pub rejected_files: Vec<RejectedFile>,
}

/// Description of a song for the UI, without the audio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SongSummary {
    pub sample_rate: u32,
    /// Length of the longest stem.
    pub frames: usize,
    pub stems: Vec<StemSummary>,
    /// The UI should show them: the song was loaded without them.
    pub rejected_files: Vec<RejectedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StemSummary {
    pub name: String,
    pub channels: usize,
    pub frames: usize,
    /// MP3 that does not state its encoder delay: it may sound late relative to the others.
    pub unknown_delay: bool,
}

impl Stem {
    fn frames(&self) -> usize {
        self.channels.first().map_or(0, Pcm::frames)
    }

    /// Has peaks above 0 dBFS, so it takes more memory.
    fn is_loud(&self) -> bool {
        let mut channels = self.channels.iter();
        channels.any(|channel| matches!(channel, Pcm::Float(_)))
    }
}

impl Song {
    /// Length of the longest stem.
    pub fn frames(&self) -> usize {
        self.stems.iter().map(Stem::frames).max().unwrap_or(0)
    }

    pub fn has(&self, name: &str) -> bool {
        self.stems.iter().any(|stem| stem.name == name)
    }

    pub fn bytes(&self) -> u64 {
        let channels = self.stems.iter().flat_map(|stem| &stem.channels);
        channels.map(|c| c.bytes().len() as u64).sum()
    }

    /// Asks the system to keep the song in physical memory. If it refuses, `pin` tells why.
    pub fn keep_in_memory(&self) {
        let channels = self.stems.iter().flat_map(|stem| &stem.channels);
        self.pin.pin(channels.map(Pcm::bytes));
    }

    /// Reads one byte from each memory page, so the system does not page the song out to disk.
    /// For when it cannot be pinned.
    pub fn touch(&self) {
        const PAGE: usize = 4096;
        for channel in self.stems.iter().flat_map(|stem| &stem.channels) {
            for byte in channel.bytes().iter().step_by(PAGE) {
                std::hint::black_box(*byte);
            }
        }
    }

    pub fn summary(&self) -> SongSummary {
        SongSummary {
            sample_rate: self.sample_rate,
            frames: self.frames(),
            stems: self
                .stems
                .iter()
                .map(|stem| StemSummary {
                    name: stem.name.clone(),
                    channels: stem.channels.len(),
                    frames: stem.frames(),
                    unknown_delay: stem.unknown_delay,
                })
                .collect(),
            rejected_files: self.rejected_files.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadProgress {
    /// From 0 to 1, for the whole song.
    pub fraction: f64,
    /// File being processed.
    pub stem: String,
}

/// Why a file could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum StemError {
    #[error("could not read the file: {0}")]
    Read(std::io::Error),
    /// On opening, `symphonia` does not distinguish a file without audio from a truncated one.
    #[error("not a valid WAV, AIFF, FLAC or MP3 file, or it is incomplete")]
    NotAudio,
    #[error("unsupported format: {0}")]
    Unsupported(String),
    #[error("has {0} channels; use mono or stereo files")]
    Channels(usize),
    #[error("contains no audio")]
    Empty,
    #[error("too long for a click sound; use up to {MAX_SOUND_SECONDS} s")]
    TooLong,
    #[error("incomplete; export or copy the file again")]
    Truncated,
    #[error("corrupted: {0}")]
    Corrupted(String),
    #[error("the format changes midway")]
    FormatChanged,
    #[error("the audio does not match the file's checksum; export or copy the file again")]
    Checksum,
    #[error("not enough memory")]
    OutOfMemory,
    #[error("internal failure: {0}")]
    Internal(String),
    #[error("loading cancelled")]
    Cancelled,
}

impl Explain for StemError {
    fn explain(&self) -> Message {
        match self {
            Self::Read(error) => Message::new("stem.read", self).with("detail", error.to_string()),
            Self::NotAudio => Message::new("stem.notAudio", self),
            Self::Unsupported(format) => {
                Message::new("stem.unsupported", self).with("format", format)
            }
            Self::Channels(count) => Message::new("stem.channels", self).with("count", count),
            Self::Empty => Message::new("stem.empty", self),
            Self::TooLong => Message::new("stem.tooLong", self).with("max", MAX_SOUND_SECONDS),
            Self::Truncated => Message::new("stem.truncated", self),
            Self::Corrupted(detail) => Message::new("stem.corrupted", self).with("detail", detail),
            Self::FormatChanged => Message::new("stem.formatChanged", self),
            Self::Checksum => Message::new("stem.checksum", self),
            Self::OutOfMemory => Message::new("stem.outOfMemory", self),
            Self::Internal(detail) => Message::new("stem.internal", self).with("detail", detail),
            Self::Cancelled => Message::new("load.cancelled", self),
        }
    }
}

impl From<SymphoniaError> for StemError {
    fn from(error: SymphoniaError) -> Self {
        match error {
            SymphoniaError::IoError(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                Self::Truncated
            }
            SymphoniaError::IoError(e) => Self::Read(e),
            SymphoniaError::Unsupported(feature) => Self::Unsupported(feature.into()),
            other => Self::Corrupted(other.to_string()),
        }
    }
}

/// Audio file in the folder that was left out of the song, either faulty or in an unsupported
/// format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RejectedFile {
    pub name: String,
    pub reason: Message,
}

impl RejectedFile {
    fn new(name: String, error: &StemError) -> Self {
        let reason = error.explain();
        tracing::warn!(name, %reason, "audio file rejected");
        Self { name, reason }
    }
}

impl fmt::Display for RejectedFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name, self.reason)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("unsupported sample rate: {0} Hz")]
    SampleRate(u32),
    #[error("could not open the folder: {0}")]
    Folder(#[from] std::io::Error),
    #[error("the folder contains no WAV, AIFF, FLAC or MP3 files")]
    NoStems,
    #[error("the folder has {0} tracks, but a song can have up to {MAX_TRACKS}")]
    TooManyTracks(usize),
    #[error("no file could be loaded:\n{}", .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"))]
    AllRejected(Vec<RejectedFile>),
    #[error("memory ran out while loading")]
    OutOfMemory,
    #[error("the song needs {} MB of memory, but only {} MB can be used", .required.div_ceil(1_000_000), .usable / 1_000_000)]
    NotEnoughMemory { required: u64, usable: u64 },
    #[error("could not query the available memory: {0}")]
    MemoryQuery(String),
    #[error("loading cancelled")]
    Cancelled,
}

impl Explain for LoadError {
    fn explain(&self) -> Message {
        match self {
            Self::SampleRate(rate) => Message::new("load.sampleRate", self).with("rate", rate),
            Self::Folder(error) => {
                Message::new("load.folder", self).with("detail", error.to_string())
            }
            Self::NoStems => Message::new("load.noStems", self),
            Self::TooManyTracks(count) => Message::new("load.tooManyTracks", self)
                .with("count", count)
                .with("max", MAX_TRACKS),
            Self::AllRejected(files) => Message::new("load.allRejected", self).with("files", files),
            Self::OutOfMemory => Message::new("load.outOfMemory", self),
            Self::NotEnoughMemory { required, usable } => {
                Message::new("load.notEnoughMemory", self)
                    .with("required", required.div_ceil(1_000_000))
                    .with("usable", usable / 1_000_000)
            }
            Self::MemoryQuery(detail) => {
                Message::new("load.memoryQuery", self).with("detail", detail)
            }
            Self::Cancelled => Message::new("load.cancelled", self),
        }
    }
}

/// Names of the stems in the folder, without opening the files: some may still turn out to be
/// faulty.
pub fn list_stems(folder: &Path) -> Result<Vec<String>, LoadError> {
    let FolderFiles { stems, rejected } = list_folder(folder)?;
    if stems.is_empty() {
        return Err(LoadError::AllRejected(rejected));
    }
    Ok(stems.iter().map(|path| file_name(path)).collect())
}

/// Loads the stems in the folder. Those that cannot be read are left out and reported in the song;
/// it only fails if none is usable. `available` returns the free RAM, in bytes.
pub fn load_folder(
    folder: &Path,
    sample_rate: u32,
    available: impl Fn() -> Result<u64, LoadError>,
    cancel: &AtomicBool,
    on_progress: impl FnMut(LoadProgress),
) -> Result<Song, LoadError> {
    let start = Instant::now();
    if !SHOW_SAMPLE_RATES.contains(&sample_rate) {
        return Err(LoadError::SampleRate(sample_rate));
    }
    let FolderFiles {
        stems: paths,
        mut rejected,
    } = list_folder(folder)?;
    let files = inspect_all(paths, cancel, &mut rejected)?;
    let required = memory::required_bytes(files.iter().map(|file| &file.info), sample_rate);
    memory::check_budget(required, available()?)?;

    let work = files.iter().map(|file| file.work(sample_rate)).sum();
    let mut progress = Progress::new(work, on_progress);
    let mut stems = Vec::with_capacity(files.len());
    let mut files = files.into_iter();
    while let Some(file) = files.next() {
        // Another program may have taken up RAM since the start. Giving up is better than forcing
        // the system to page out the song that is playing.
        let pending = std::iter::once(&file).chain(files.as_slice());
        let pending = memory::required_bytes(pending.map(|file| &file.info), sample_rate);
        memory::check_budget(pending, available()?)?;
        progress.start_stem(&file.name, file.work(sample_rate));
        match guarded(|| load_stem(&file, sample_rate, cancel, &mut progress)) {
            Ok(channels) => stems.push(Stem {
                name: file.name,
                channels,
                unknown_delay: file.info.unknown_delay,
            }),
            Err(error) => reject(file.name, error, &mut rejected)?,
        }
        progress.finish_stem();
    }
    if stems.is_empty() {
        return Err(LoadError::AllRejected(rejected));
    }
    rejected.sort_by_cached_key(|file| sort_key(file.name.clone()));
    if cancel.load(Ordering::Relaxed) {
        return Err(LoadError::Cancelled);
    }
    tracing::info!(
        stems = stems.len(),
        rejected = rejected.len(),
        megabytes = required / 1_000_000,
        elapsed = ?start.elapsed(),
        "song loaded"
    );
    Ok(Song {
        pin: SongPin::default(),
        sample_rate,
        stems,
        rejected_files: rejected,
    })
}

/// Loads a short sound in mono, at the requested rate. The leading silence is removed: it would
/// delay the click.
pub fn load_sound(path: &Path, sample_rate: u32) -> Result<Vec<f32>, RejectedFile> {
    guarded(|| {
        let cancel = AtomicBool::new(false);
        let info = decode::inspect(path, &cancel)?;
        if info.frames > MAX_SOUND_SECONDS * u64::from(info.sample_rate) {
            return Err(StemError::TooLong);
        }
        let channels: Vec<Vec<f32>> = decode::decode(path, &info, &cancel, |_| {})?;
        let scale = 1.0 / channels.len() as f32;
        let mut channels = channels.into_iter();
        let mut sound = channels.next().ok_or(StemError::Empty)?;
        for channel in channels {
            for (sample, other) in sound.iter_mut().zip(channel) {
                *sample += other;
            }
        }
        sound.iter_mut().for_each(|sample| *sample *= scale);
        let peak = sound.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        let audible = |sample: &f32| sample.abs() > peak * SOUND_SILENCE;
        let start = sound.iter().position(audible).ok_or(StemError::Empty)?;
        // Before resampling, which smears a little of the attack backwards.
        sound.drain(..start);
        if info.sample_rate != sample_rate {
            let converted: Vec<Vec<f32>> =
                resample::resample(vec![sound], info.sample_rate, sample_rate, &cancel, || {})?;
            sound = converted.into_iter().next().ok_or(StemError::Empty)?;
        }
        Ok(sound)
    })
    .map_err(|error| RejectedFile::new(file_name(path), &error))
}

/// Audio file whose properties are known.
#[derive(Debug, Clone)]
pub struct StemFile {
    path: PathBuf,
    pub name: String,
    info: StemInfo,
}

impl StemFile {
    /// Units of progress: decoding and, if needed, resampling.
    fn work(&self, target_rate: u32) -> u64 {
        let steps = if self.info.sample_rate == target_rate {
            1
        } else {
            2
        };
        self.info.frames.saturating_mul(steps)
    }
}

fn load_stem(
    file: &StemFile,
    target_rate: u32,
    cancel: &AtomicBool,
    progress: &mut Progress<impl FnMut(LoadProgress)>,
) -> Result<Vec<Pcm>, StemError> {
    let info = &file.info;
    let on_frames = |frames| progress.advance(frames);
    if info.sample_rate == target_rate {
        return decode::decode(&file.path, info, cancel, on_frames);
    }
    let channels = decode::decode(&file.path, info, cancel, on_frames)?;
    let step = info.frames / info.channels as u64;
    resample::resample(channels, info.sample_rate, target_rate, cancel, || {
        progress.advance(step);
    })
}

/// A malformed file must not bring down the app, even if it makes the decoder panic.
fn guarded<T>(task: impl FnOnce() -> Result<T, StemError>) -> Result<T, StemError> {
    catch_unwind(AssertUnwindSafe(task))
        .unwrap_or_else(|_| Err(StemError::Internal("the decoder failed".into())))
}

/// Leaves the file out, unless the problem is not its own.
fn reject(
    name: String,
    error: StemError,
    rejected: &mut Vec<RejectedFile>,
) -> Result<(), LoadError> {
    match error {
        StemError::Cancelled => Err(LoadError::Cancelled),
        StemError::OutOfMemory => Err(LoadError::OutOfMemory),
        error => {
            rejected.push(RejectedFile::new(name, &error));
            Ok(())
        }
    }
}

/// Reads the properties of the files and separates those already known to be invalid.
fn inspect_all(
    paths: Vec<PathBuf>,
    cancel: &AtomicBool,
    rejected: &mut Vec<RejectedFile>,
) -> Result<Vec<StemFile>, LoadError> {
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        if cancel.load(Ordering::Relaxed) {
            return Err(LoadError::Cancelled);
        }
        let name = file_name(&path);
        match guarded(|| decode::inspect(&path, cancel)) {
            Ok(info) => files.push(StemFile { path, name, info }),
            Err(error) => reject(name, error, rejected)?,
        }
    }
    Ok(files)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

struct FolderFiles {
    stems: Vec<PathBuf>,
    /// In an unsupported format.
    rejected: Vec<RejectedFile>,
}

/// Audio files in the folder, without subfolders, in the order a person would list them. Too many
/// are refused here, before any of them is opened: leaving some out could go unnoticed.
fn list_folder(folder: &Path) -> Result<FolderFiles, LoadError> {
    let mut stems = Vec::new();
    let mut rejected = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        let name = file_name(&path);
        // macOS creates "._name.wav" files without audio on USB drives.
        if name.starts_with('.') || !path.is_file() {
            continue;
        }
        let format = file_extension(&path);
        if EXTENSIONS.contains(&format.as_str()) {
            stems.push(path);
        } else if UNSUPPORTED_EXTENSIONS.contains(&format.as_str()) {
            rejected.push(RejectedFile::new(name, &StemError::Unsupported(format)));
        }
    }
    if stems.is_empty() && rejected.is_empty() {
        return Err(LoadError::NoStems);
    }
    if stems.len() > MAX_TRACKS {
        return Err(LoadError::TooManyTracks(stems.len()));
    }
    stems.sort_by_cached_key(|path| sort_key(file_name(path)));
    Ok(FolderFiles { stems, rejected })
}

fn file_extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}

fn sort_key(name: String) -> (Vec<(String, u64)>, String) {
    (natural_key(&name), name)
}

/// Splits the name into text and number pairs, so that "2" comes before "10".
fn natural_key(name: &str) -> Vec<(String, u64)> {
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut chars = name.chars().flat_map(char::to_lowercase).peekable();
    while let Some(c) = chars.next() {
        let Some(digit) = c.to_digit(10) else {
            text.push(c);
            continue;
        };
        let mut number = u64::from(digit);
        while let Some(digit) = chars.peek().and_then(|next| next.to_digit(10)) {
            number = number.saturating_mul(10).saturating_add(digit.into());
            chars.next();
        }
        parts.push((std::mem::take(&mut text), number));
    }
    if !text.is_empty() {
        parts.push((text, 0));
    }
    parts
}

/// Reports at most once per percentage point, plus at the start of each stem.
struct Progress<F> {
    done: u64,
    /// Value of `done` when the current stem finishes.
    stem_end: u64,
    total: u64,
    reported_percent: u64,
    stem: String,
    report: F,
}

impl<F: FnMut(LoadProgress)> Progress<F> {
    fn new(total: u64, report: F) -> Self {
        Self {
            done: 0,
            stem_end: 0,
            total: total.max(1),
            reported_percent: 0,
            stem: String::new(),
            report,
        }
    }

    fn start_stem(&mut self, name: &str, work: u64) {
        self.stem_end = self.done.saturating_add(work);
        name.clone_into(&mut self.stem);
        self.send();
    }

    /// Fills in what was missing due to rounding or because the file was rejected halfway through.
    fn finish_stem(&mut self) {
        self.advance(self.stem_end.saturating_sub(self.done));
    }

    fn advance(&mut self, work: u64) {
        self.done = self.done.saturating_add(work).min(self.total);
        let percent = (self.fraction() * 100.0) as u64;
        if percent > self.reported_percent {
            self.reported_percent = percent;
            self.send();
        }
    }

    fn fraction(&self) -> f64 {
        self.done as f64 / self.total as f64
    }

    fn send(&mut self) {
        let progress = LoadProgress {
            fraction: self.fraction(),
            stem: self.stem.clone(),
        };
        (self.report)(progress);
    }
}

#[cfg(test)]
pub mod test_files;

#[cfg(test)]
mod tests {
    use super::test_files::{AiffFormat, TempDir, fixture, pulse_position, write_aiff, write_wav};
    use super::*;
    use hound::{SampleFormat, WavSpec};

    const PLENTY: fn() -> Result<u64, LoadError> = || Ok(u64::MAX);

    fn load(folder: &Path, sample_rate: u32) -> Result<Song, LoadError> {
        load_folder(folder, sample_rate, PLENTY, &AtomicBool::new(false), |_| {})
    }

    fn samples(channel: &Pcm) -> Vec<f32> {
        (0..channel.frames())
            .filter_map(|n| channel.get(n))
            .collect()
    }

    fn pulse(frame: usize, center: usize) -> f32 {
        let distance = frame.abs_diff(center) as f32 / 21.0;
        if distance < 1.0 {
            0.4 * (1.0 + (std::f32::consts::PI * distance).cos())
        } else {
            0.0
        }
    }

    fn pulse_wav(path: &Path, sample_rate: u32, frames: usize, center: usize) {
        let spec = WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 24,
            sample_format: SampleFormat::Int,
        };
        write_wav(path, spec, frames, |frame, _| pulse(frame, center));
    }

    #[test]
    fn stems_of_every_format_and_rate_stay_aligned() {
        let dir = TempDir::new();
        // The same instant, 0.25 s, in every file.
        pulse_wav(&dir.join("1 wav44.wav"), 44_100, 22_050, 11_025);
        pulse_wav(&dir.join("2 wav48.WAV"), 48_000, 24_000, 12_000);
        pulse_wav(&dir.join("3 wav96.wav"), 96_000, 48_000, 24_000);
        std::fs::copy(fixture("pulse.flac"), dir.join("4.flac")).expect("copy");
        std::fs::copy(fixture("pulse_lame.mp3"), dir.join("5.mp3")).expect("copy");
        write_aiff(
            &dir.join("6.aif"),
            AiffFormat::Pcm(24),
            44_100,
            2,
            22_050,
            |frame, _| pulse(frame, 11_025),
        );
        write_aiff(
            &dir.join("7.AIFF"),
            AiffFormat::Pcm(16),
            48_000,
            1,
            24_000,
            |frame, _| pulse(frame, 12_000),
        );

        for (rate, frames) in [(48_000, 24_000), (44_100, 22_050)] {
            let song = load(dir.path(), rate).expect("load");

            assert_eq!(song.stems.len(), 7);
            for stem in &song.stems {
                assert_eq!(stem.frames(), frames, "{} at {rate}", stem.name);
                for channel in &stem.channels {
                    assert_eq!(channel.frames(), frames);
                    assert_eq!(
                        pulse_position(&samples(channel)),
                        rate as usize / 4,
                        "{} at {rate}",
                        stem.name
                    );
                }
            }
        }
    }

    #[test]
    fn the_song_lasts_as_long_as_its_longest_stem() {
        let dir = TempDir::new();
        pulse_wav(&dir.join("1 short.wav"), 48_000, 1000, 500);
        pulse_wav(&dir.join("2 long.wav"), 48_000, 3000, 500);

        let summary = load(dir.path(), 48_000).expect("load").summary();

        assert_eq!(summary.frames, 3000);
        assert_eq!(summary.stems[0].frames, 1000);
    }

    #[test]
    fn lists_only_audio_files_in_natural_order() {
        let dir = TempDir::new();
        for name in [
            "10 Bass.wav",
            "3 Keys.aif",
            "4 Choir.AIFF",
            "5 Effects.aifc",
            "2 Guide.FLAC",
            "1 Click.mp3",
            "._1 Click.mp3",
            "lyrics.txt",
        ] {
            std::fs::write(dir.join(name), b"").expect("write");
        }
        std::fs::create_dir(dir.join("folder.wav")).expect("create folder");

        let files = list_folder(dir.path()).expect("list");

        assert!(files.rejected.is_empty());
        let names: Vec<_> = files.stems.iter().map(|path| file_name(path)).collect();
        assert_eq!(
            names,
            [
                "1 Click.mp3",
                "2 Guide.FLAC",
                "3 Keys.aif",
                "4 Choir.AIFF",
                "5 Effects.aifc",
                "10 Bass.wav"
            ]
        );
    }

    #[test]
    fn a_folder_with_too_many_tracks_is_refused_before_loading() {
        let dir = TempDir::new();
        for index in 0..MAX_TRACKS {
            pulse_wav(&dir.join(&format!("{index}.wav")), 48_000, 100, 50);
        }
        // It is not a track, so it does not count.
        std::fs::write(dir.join("extra.m4a"), b"").expect("write");
        assert_eq!(list_stems(dir.path()).expect("list").len(), MAX_TRACKS);
        assert_eq!(
            load(dir.path(), 48_000).expect("load").stems.len(),
            MAX_TRACKS
        );

        std::fs::write(dir.join("one more.wav"), b"").expect("write");

        for result in [
            list_stems(dir.path()).map(|_| ()),
            load(dir.path(), 48_000).map(|_| ()),
        ] {
            assert!(matches!(result, Err(LoadError::TooManyTracks(33))));
        }
    }

    #[test]
    fn songs_are_stored_in_24_bits_unless_that_would_clip_them() {
        let dir = TempDir::new();
        pulse_wav(&dir.join("1 plain.wav"), 48_000, 1000, 500);
        let spec = WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        };
        // Only the right channel goes above 0 dBFS.
        write_wav(&dir.join("2 loud.wav"), spec, 1000, |frame, channel| {
            pulse(frame, 500) * [1.0, 2.0][channel]
        });

        let song = load(dir.path(), 48_000).expect("load");

        let [plain, loud] = &song.stems[..] else {
            panic!("two stems");
        };
        assert!(matches!(plain.channels[..], [Pcm::Packed(_)]));
        assert!(matches!(loud.channels[..], [Pcm::Packed(_), Pcm::Float(_)]));
        assert!((loud.channels[1].get(500).expect("peak") - 1.6).abs() < 1e-6);
        assert_eq!(song.bytes(), 1000 * (3 + 3 + 4));
    }

    #[test]
    fn faulty_and_unsupported_files_are_left_out_and_reported() {
        let dir = TempDir::new();
        pulse_wav(&dir.join("1 Click.wav"), 48_000, 48_000, 500);
        std::fs::write(dir.join("2 Guide.M4A"), b"").expect("write");
        std::fs::write(dir.join("3 Bass.wav"), b"junk").expect("write");
        // Only turns out to be truncated during decoding.
        let whole = std::fs::read(dir.join("1 Click.wav")).expect("read");
        std::fs::write(dir.join("10 Choir.wav"), &whole[..whole.len() / 2]).expect("write");
        std::fs::write(dir.join("lyrics.txt"), b"").expect("write");
        let listed = list_stems(dir.path()).expect("list");
        assert_eq!(listed, ["1 Click.wav", "3 Bass.wav", "10 Choir.wav"]);
        let mut last = 0.0;

        let song = load_folder(
            dir.path(),
            44_100,
            PLENTY,
            &AtomicBool::new(false),
            |event| last = event.fraction,
        )
        .expect("load");
        let summary = song.summary();

        assert_eq!(summary.stems.len(), 1);
        assert_eq!(summary.stems[0].name, "1 Click.wav");
        let rejected: Vec<_> = summary
            .rejected_files
            .iter()
            .map(|file| file.name.as_str())
            .collect();
        assert_eq!(rejected, ["2 Guide.M4A", "3 Bass.wav", "10 Choir.wav"]);
        assert_eq!(
            summary.rejected_files[0].reason,
            StemError::Unsupported("m4a".into()).into()
        );
        assert_eq!(
            summary.rejected_files[2].reason,
            StemError::Truncated.into()
        );
        assert_eq!(last, 1.0);
    }

    #[test]
    fn a_folder_without_any_usable_file_is_an_error() {
        let dir = TempDir::new();
        std::fs::write(dir.join("a.wav"), b"").expect("write");
        std::fs::write(dir.join("b.ogg"), b"").expect("write");

        let error = load(dir.path(), 48_000).expect_err("must fail");

        assert!(matches!(&error, LoadError::AllRejected(files) if files.len() == 2));
        let message = error.to_string();
        assert!(
            message.contains("a.wav: ") && message.contains("b.ogg: "),
            "{message}"
        );
    }

    #[test]
    fn problems_outside_the_file_stop_the_load() {
        let mut rejected = Vec::new();

        assert!(matches!(
            reject("a".into(), StemError::OutOfMemory, &mut rejected),
            Err(LoadError::OutOfMemory)
        ));
        assert!(matches!(
            reject("a".into(), StemError::Cancelled, &mut rejected),
            Err(LoadError::Cancelled)
        ));
        assert!(rejected.is_empty());
    }

    #[test]
    fn rejects_bad_requests_with_specific_errors() {
        let dir = TempDir::new();

        assert!(matches!(load(dir.path(), 48_000), Err(LoadError::NoStems)));
        assert!(matches!(
            load(&dir.join("nonexistent"), 48_000),
            Err(LoadError::Folder(_))
        ));
        assert!(matches!(
            load(dir.path(), 12_345),
            Err(LoadError::SampleRate(12_345))
        ));
    }

    #[test]
    fn refuses_a_song_that_does_not_fit_before_decoding() {
        let dir = TempDir::new();
        pulse_wav(&dir.join("a.wav"), 48_000, 1000, 500);
        let mut progress = 0;

        let error = load_folder(
            dir.path(),
            48_000,
            || Ok(0),
            &AtomicBool::new(false),
            |_| {
                progress += 1;
            },
        )
        .expect_err("must fail");

        assert!(matches!(
            error,
            LoadError::NotEnoughMemory { required: 3000, .. }
        ));
        assert_eq!(progress, 0);
    }

    #[test]
    fn progress_never_goes_back_and_reaches_the_end() {
        let dir = TempDir::new();
        std::fs::copy(fixture("pulse.flac"), dir.join("a.flac")).expect("copy");
        std::fs::copy(fixture("pulse_lame.mp3"), dir.join("b.mp3")).expect("copy");
        let mut events = Vec::new();

        load_folder(
            dir.path(),
            48_000,
            PLENTY,
            &AtomicBool::new(false),
            |event| events.push(event),
        )
        .expect("load");

        assert!(events.is_sorted_by(|a, b| a.fraction <= b.fraction));
        assert_eq!(events[0].fraction, 0.0);
        assert_eq!(events.last().map(|event| event.fraction), Some(1.0));
        assert!(events.len() <= 102);
        assert!(events.iter().any(|event| event.stem == "b.mp3"));
    }

    #[test]
    fn a_decoder_panic_becomes_an_error() {
        let result: Result<(), _> = guarded(|| panic!("decoder failure"));

        assert!(matches!(result, Err(StemError::Internal(_))));
    }

    #[test]
    fn serializes_with_the_field_names_used_by_the_ui() {
        let song = Song {
            sample_rate: 48_000,
            stems: vec![Stem {
                name: "a.mp3".into(),
                channels: vec![Pcm::Float(vec![0.0; 3]), Pcm::Float(vec![0.0; 3])],
                unknown_delay: true,
            }],
            rejected_files: vec![RejectedFile {
                name: "b.ogg".into(),
                reason: Message::new("test.reason", "reason"),
            }],
            pin: SongPin::default(),
        };
        let progress = LoadProgress {
            fraction: 0.5,
            stem: "a.mp3".into(),
        };

        assert_eq!(
            serde_json::to_value(song.summary()).expect("SongSummary is serializable"),
            serde_json::json!({
                "sampleRate": 48_000,
                "frames": 3,
                "stems": [{ "name": "a.mp3", "channels": 2, "frames": 3, "unknownDelay": true }],
                "rejectedFiles": [{ "name": "b.ogg", "reason": {
                    "code": "test.reason", "params": {}, "text": "reason"
                } }]
            })
        );
        assert_eq!(
            serde_json::to_value(progress).expect("LoadProgress is serializable"),
            serde_json::json!({ "fraction": 0.5, "stem": "a.mp3" })
        );
    }

    /// Manual test: `STAGELOCK_SONG_DIR` gives the folder and `STAGELOCK_SAMPLE_RATE`, the rate.
    #[test]
    #[ignore = "requires a real song folder"]
    fn load_real_folder() {
        let folder = std::env::var("STAGELOCK_SONG_DIR").expect("set STAGELOCK_SONG_DIR");
        let rate = std::env::var("STAGELOCK_SAMPLE_RATE")
            .map_or(48_000, |rate| rate.parse().expect("numeric rate"));
        let start = Instant::now();

        let available = memory::available_bytes;
        let cancel = AtomicBool::new(false);
        let song = load_folder(Path::new(&folder), rate, available, &cancel, |progress| {
            println!("{:3.0}% {}", progress.fraction * 100.0, progress.stem);
        });
        let song = song.unwrap_or_else(|error| panic!("{error}"));
        let summary = song.summary();

        println!("{summary:#?}");
        println!(
            "{:.1} s of music, {} MB, loaded in {:.2?}",
            summary.frames as f64 / f64::from(rate),
            song.bytes() / 1_000_000,
            start.elapsed()
        );
    }
}
