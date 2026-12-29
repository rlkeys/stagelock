//! Carregamento de músicas: uma pasta de stems vira PCM `f32` planar em memória, na taxa do
//! dispositivo, antes do `Play`.

mod decode;
pub mod memory;
pub mod priority;
mod resample;

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde::Serialize;
use symphonia::core::errors::Error as SymphoniaError;

use super::device::SHOW_SAMPLE_RATES;
use decode::StemInfo;

const EXTENSIONS: [&str; 6] = ["wav", "aif", "aiff", "aifc", "flac", "mp3"];
/// Formatos de áudio que o app não lê. Servem para avisar que o arquivo ficou de fora.
const UNSUPPORTED_EXTENSIONS: [&str; 12] = [
    "aac", "alac", "ape", "caf", "m4a", "mp2", "mp4", "oga", "ogg", "opus", "wma", "wv",
];

const MAX_SOUND_SECONDS: u64 = 2;
/// Fração do pico abaixo da qual o início de um som de click é silêncio (-60 dB).
const SOUND_SILENCE: f32 = 0.001;

/// Áudio de uma pista. Imutável depois de carregado.
#[derive(Debug)]
pub struct Stem {
    /// Nome do arquivo.
    pub name: String,
    /// Um buffer por canal (1 ou 2), todos com a mesma duração.
    pub channels: Vec<Vec<f32>>,
    pub unknown_delay: bool,
}

#[derive(Debug)]
pub struct Song {
    pub sample_rate: u32,
    /// Os stems podem ter durações diferentes; depois do fim de cada um há silêncio.
    pub stems: Vec<Stem>,
    pub rejected_files: Vec<RejectedFile>,
}

/// Descrição de uma música para a UI, sem o áudio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SongSummary {
    pub sample_rate: u32,
    /// Duração do stem mais longo.
    pub frames: usize,
    pub stems: Vec<StemSummary>,
    /// A UI deve mostrá-los: a música foi carregada sem eles.
    pub rejected_files: Vec<RejectedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StemSummary {
    pub name: String,
    pub channels: usize,
    pub frames: usize,
    /// MP3 que não informa o atraso do codificador: pode soar atrasado em relação aos demais.
    pub unknown_delay: bool,
}

impl Stem {
    fn frames(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }
}

impl Song {
    /// Duração do stem mais longo.
    pub fn frames(&self) -> usize {
        self.stems.iter().map(Stem::frames).max().unwrap_or(0)
    }

    pub fn bytes(&self) -> u64 {
        let channels = self.stems.iter().flat_map(|stem| &stem.channels);
        channels.map(|c| size_of_val(c.as_slice()) as u64).sum()
    }

    /// Lê uma amostra de cada página de memória, para o sistema não mandar a música para o disco.
    pub fn touch(&self) {
        const PAGE_SAMPLES: usize = 4096 / size_of::<f32>();
        for channel in self.stems.iter().flat_map(|stem| &stem.channels) {
            for sample in channel.iter().step_by(PAGE_SAMPLES) {
                std::hint::black_box(*sample);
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
    /// De 0 a 1, para a música inteira.
    pub fraction: f64,
    /// Arquivo em processamento.
    pub stem: String,
}

/// Motivo pelo qual um arquivo não pôde ser carregado.
#[derive(Debug, thiserror::Error)]
pub enum StemError {
    #[error("não foi possível ler o arquivo: {0}")]
    Read(std::io::Error),
    /// Ao abrir, o `symphonia` não distingue um arquivo sem áudio de um cortado.
    #[error("não é um arquivo WAV, AIFF, FLAC ou MP3 válido, ou está incompleto")]
    NotAudio,
    #[error("formato não suportado: {0}")]
    Unsupported(String),
    #[error("tem {0} canais; use arquivos mono ou estéreo")]
    Channels(usize),
    #[error("não contém áudio")]
    Empty,
    #[error("é longo demais para um som de click; use até {MAX_SOUND_SECONDS} s")]
    TooLong,
    #[error("está incompleto; exporte ou copie o arquivo novamente")]
    Truncated,
    #[error("está corrompido: {0}")]
    Corrupted(String),
    #[error("não há memória suficiente")]
    OutOfMemory,
    #[error("falha interna: {0}")]
    Internal(String),
    #[error("carregamento cancelado")]
    Cancelled,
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

/// Arquivo de áudio da pasta que ficou de fora da música, com defeito ou em formato não suportado.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RejectedFile {
    pub name: String,
    pub reason: String,
}

impl RejectedFile {
    fn new(name: String, error: &StemError) -> Self {
        let reason = error.to_string();
        tracing::warn!(name, reason, "arquivo de áudio recusado");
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
    #[error("taxa de amostragem não suportada: {0} Hz")]
    SampleRate(u32),
    #[error("não foi possível abrir a pasta: {0}")]
    Folder(#[from] std::io::Error),
    #[error("a pasta não contém arquivos WAV, AIFF, FLAC ou MP3")]
    NoStems,
    #[error("nenhum arquivo pôde ser carregado:\n{}", .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"))]
    AllRejected(Vec<RejectedFile>),
    #[error("a memória acabou durante o carregamento")]
    OutOfMemory,
    #[error("a música precisa de {} MB de memória, mas só {} MB podem ser usados", .required.div_ceil(1_000_000), .usable / 1_000_000)]
    NotEnoughMemory { required: u64, usable: u64 },
    #[error("não foi possível consultar a memória disponível: {0}")]
    MemoryQuery(String),
    #[error("carregamento cancelado")]
    Cancelled,
}

/// Carrega os stems da pasta. Os que não puderem ser lidos ficam de fora e são relatados na música;
/// só há erro se nenhum servir. `available` consulta a RAM livre, em bytes.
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
        // Outro programa pode ter ocupado a RAM desde o início. Desistir é melhor que forçar o
        // sistema a mandar para o disco a música que está tocando.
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
        "música carregada"
    );
    Ok(Song {
        sample_rate,
        stems,
        rejected_files: rejected,
    })
}

/// Carrega um som curto em mono, na taxa pedida. O silêncio inicial sai: atrasaria o click.
pub fn load_sound(path: &Path, sample_rate: u32) -> Result<Vec<f32>, RejectedFile> {
    guarded(|| {
        let cancel = AtomicBool::new(false);
        let info = decode::inspect(path, &cancel)?;
        if info.frames > MAX_SOUND_SECONDS * u64::from(info.sample_rate) {
            return Err(StemError::TooLong);
        }
        let channels = decode::decode(path, &info, &cancel, |_| {})?;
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
        // Antes do resampling, que espalha um pouco do ataque para trás.
        sound.drain(..start);
        if info.sample_rate != sample_rate {
            let converted =
                resample::resample(vec![sound], info.sample_rate, sample_rate, &cancel, || {})?;
            sound = converted.into_iter().next().ok_or(StemError::Empty)?;
        }
        Ok(sound)
    })
    .map_err(|error| RejectedFile::new(file_name(path), &error))
}

struct StemFile {
    path: PathBuf,
    name: String,
    info: StemInfo,
}

impl StemFile {
    /// Unidades de progresso: a decodificação e, se houver, o resampling.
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
) -> Result<Vec<Vec<f32>>, StemError> {
    let info = &file.info;
    let channels = decode::decode(&file.path, info, cancel, |frames| progress.advance(frames))?;
    if info.sample_rate == target_rate {
        return Ok(channels);
    }
    let step = info.frames / info.channels as u64;
    resample::resample(channels, info.sample_rate, target_rate, cancel, || {
        progress.advance(step);
    })
}

/// Um arquivo malformado não pode derrubar o app, mesmo que cause um panic no decodificador.
fn guarded<T>(task: impl FnOnce() -> Result<T, StemError>) -> Result<T, StemError> {
    catch_unwind(AssertUnwindSafe(task))
        .unwrap_or_else(|_| Err(StemError::Internal("o decodificador falhou".into())))
}

/// Deixa o arquivo de fora, a menos que o problema não seja dele.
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

/// Lê as características dos arquivos e separa os que já se mostram inválidos.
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
    /// Em formato não suportado.
    rejected: Vec<RejectedFile>,
}

/// Arquivos de áudio da pasta, sem subpastas, na ordem em que uma pessoa os listaria.
fn list_folder(folder: &Path) -> Result<FolderFiles, LoadError> {
    let mut stems = Vec::new();
    let mut rejected = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        let name = file_name(&path);
        // O macOS cria arquivos "._nome.wav" sem áudio em pendrives.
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

/// Divide o nome em pares de texto e número, para que "2" venha antes de "10".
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

/// Avisa no máximo uma vez por ponto percentual, além do início de cada stem.
struct Progress<F> {
    done: u64,
    /// Valor de `done` quando o stem atual terminar.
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

    /// Completa o que faltou por arredondamento ou porque o arquivo foi recusado no meio.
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
        // O mesmo instante, 0,25 s, em todos os arquivos.
        pulse_wav(&dir.join("1 wav44.wav"), 44_100, 22_050, 11_025);
        pulse_wav(&dir.join("2 wav48.WAV"), 48_000, 24_000, 12_000);
        pulse_wav(&dir.join("3 wav96.wav"), 96_000, 48_000, 24_000);
        std::fs::copy(fixture("pulse.flac"), dir.join("4.flac")).expect("copiar");
        std::fs::copy(fixture("pulse_lame.mp3"), dir.join("5.mp3")).expect("copiar");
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
            let song = load(dir.path(), rate).expect("carregar");

            assert_eq!(song.stems.len(), 7);
            for stem in &song.stems {
                assert_eq!(stem.frames(), frames, "{} em {rate}", stem.name);
                for channel in &stem.channels {
                    assert_eq!(channel.len(), frames);
                    assert_eq!(
                        pulse_position(channel),
                        rate as usize / 4,
                        "{} em {rate}",
                        stem.name
                    );
                }
            }
        }
    }

    #[test]
    fn the_song_lasts_as_long_as_its_longest_stem() {
        let dir = TempDir::new();
        pulse_wav(&dir.join("curto.wav"), 48_000, 1000, 500);
        pulse_wav(&dir.join("longo.wav"), 48_000, 3000, 500);

        let summary = load(dir.path(), 48_000).expect("carregar").summary();

        assert_eq!(summary.frames, 3000);
        assert_eq!(summary.stems[0].frames, 1000);
    }

    #[test]
    fn lists_only_audio_files_in_natural_order() {
        let dir = TempDir::new();
        for name in [
            "10 Baixo.wav",
            "3 Teclas.aif",
            "4 Coro.AIFF",
            "5 Efeitos.aifc",
            "2 Guia.FLAC",
            "1 Click.mp3",
            "._1 Click.mp3",
            "letra.txt",
        ] {
            std::fs::write(dir.join(name), b"").expect("gravar");
        }
        std::fs::create_dir(dir.join("pasta.wav")).expect("criar pasta");

        let files = list_folder(dir.path()).expect("listar");

        assert!(files.rejected.is_empty());
        let names: Vec<_> = files.stems.iter().map(|path| file_name(path)).collect();
        assert_eq!(
            names,
            [
                "1 Click.mp3",
                "2 Guia.FLAC",
                "3 Teclas.aif",
                "4 Coro.AIFF",
                "5 Efeitos.aifc",
                "10 Baixo.wav"
            ]
        );
    }

    #[test]
    fn faulty_and_unsupported_files_are_left_out_and_reported() {
        let dir = TempDir::new();
        pulse_wav(&dir.join("1 Click.wav"), 48_000, 48_000, 500);
        std::fs::write(dir.join("2 Guia.M4A"), b"").expect("gravar");
        std::fs::write(dir.join("3 Baixo.wav"), b"lixo").expect("gravar");
        // Só se revela cortado durante a decodificação.
        let whole = std::fs::read(dir.join("1 Click.wav")).expect("ler");
        std::fs::write(dir.join("10 Coro.wav"), &whole[..whole.len() / 2]).expect("gravar");
        std::fs::write(dir.join("letra.txt"), b"").expect("gravar");
        let mut last = 0.0;

        let song = load_folder(
            dir.path(),
            44_100,
            PLENTY,
            &AtomicBool::new(false),
            |event| last = event.fraction,
        )
        .expect("carregar");
        let summary = song.summary();

        assert_eq!(summary.stems.len(), 1);
        assert_eq!(summary.stems[0].name, "1 Click.wav");
        let rejected: Vec<_> = summary
            .rejected_files
            .iter()
            .map(|file| file.name.as_str())
            .collect();
        assert_eq!(rejected, ["2 Guia.M4A", "3 Baixo.wav", "10 Coro.wav"]);
        assert_eq!(
            summary.rejected_files[0].reason,
            "formato não suportado: m4a"
        );
        assert!(summary.rejected_files[2].reason.contains("incompleto"));
        assert_eq!(last, 1.0);
    }

    #[test]
    fn a_folder_without_any_usable_file_is_an_error() {
        let dir = TempDir::new();
        std::fs::write(dir.join("a.wav"), b"").expect("gravar");
        std::fs::write(dir.join("b.ogg"), b"").expect("gravar");

        let error = load(dir.path(), 48_000).expect_err("deve falhar");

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
            load(&dir.join("inexistente"), 48_000),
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
        .expect_err("deve falhar");

        assert!(matches!(
            error,
            LoadError::NotEnoughMemory { required: 4000, .. }
        ));
        assert_eq!(progress, 0);
    }

    #[test]
    fn progress_never_goes_back_and_reaches_the_end() {
        let dir = TempDir::new();
        std::fs::copy(fixture("pulse.flac"), dir.join("a.flac")).expect("copiar");
        std::fs::copy(fixture("pulse_lame.mp3"), dir.join("b.mp3")).expect("copiar");
        let mut events = Vec::new();

        load_folder(
            dir.path(),
            48_000,
            PLENTY,
            &AtomicBool::new(false),
            |event| events.push(event),
        )
        .expect("carregar");

        assert!(events.is_sorted_by(|a, b| a.fraction <= b.fraction));
        assert_eq!(events[0].fraction, 0.0);
        assert_eq!(events.last().map(|event| event.fraction), Some(1.0));
        assert!(events.len() <= 102);
        assert!(events.iter().any(|event| event.stem == "b.mp3"));
    }

    #[test]
    fn a_decoder_panic_becomes_an_error() {
        let result: Result<(), _> = guarded(|| panic!("falha do decodificador"));

        assert!(matches!(result, Err(StemError::Internal(_))));
    }

    #[test]
    fn serializes_with_the_field_names_used_by_the_ui() {
        let song = Song {
            sample_rate: 48_000,
            stems: vec![Stem {
                name: "a.mp3".into(),
                channels: vec![vec![0.0; 3]; 2],
                unknown_delay: true,
            }],
            rejected_files: vec![RejectedFile {
                name: "b.ogg".into(),
                reason: "motivo".into(),
            }],
        };
        let progress = LoadProgress {
            fraction: 0.5,
            stem: "a.mp3".into(),
        };

        assert_eq!(
            serde_json::to_value(song.summary()).expect("SongSummary é serializável"),
            serde_json::json!({
                "sampleRate": 48_000,
                "frames": 3,
                "stems": [{ "name": "a.mp3", "channels": 2, "frames": 3, "unknownDelay": true }],
                "rejectedFiles": [{ "name": "b.ogg", "reason": "motivo" }]
            })
        );
        assert_eq!(
            serde_json::to_value(progress).expect("LoadProgress é serializável"),
            serde_json::json!({ "fraction": 0.5, "stem": "a.mp3" })
        );
    }

    /// Teste manual: `STAGELOCK_SONG_DIR` indica a pasta e `STAGELOCK_SAMPLE_RATE`, a taxa.
    #[test]
    #[ignore = "exige uma pasta de música real"]
    fn load_real_folder() {
        let folder = std::env::var("STAGELOCK_SONG_DIR").expect("defina STAGELOCK_SONG_DIR");
        let rate = std::env::var("STAGELOCK_SAMPLE_RATE")
            .map_or(48_000, |rate| rate.parse().expect("taxa numérica"));
        let start = Instant::now();

        let available = memory::available_bytes;
        let cancel = AtomicBool::new(false);
        let song = load_folder(Path::new(&folder), rate, available, &cancel, |progress| {
            println!("{:3.0}% {}", progress.fraction * 100.0, progress.stem);
        });
        let summary = song.unwrap_or_else(|error| panic!("{error}")).summary();

        let samples: usize = summary.stems.iter().map(|s| s.frames * s.channels).sum();
        println!("{summary:#?}");
        println!(
            "{:.1} s de música, {} MB, carregada em {:.2?}",
            summary.frames as f64 / f64::from(rate),
            samples * size_of::<f32>() / 1_000_000,
            start.elapsed()
        );
    }
}
