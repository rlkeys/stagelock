//! Leitura de WAV, AIFF, FLAC e MP3 com `symphonia`.

use std::fs::File;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::well_known::FORMAT_ID_MP3;
use symphonia::core::formats::{FormatReader, Track, TrackType};
use symphonia::core::io::MediaSourceStream;

use super::StemError;

const SAMPLE_RATES: std::ops::RangeInclusive<u32> = 8_000..=384_000;

/// Características de um arquivo, obtidas sem decodificá-lo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StemInfo {
    pub sample_rate: u32,
    pub channels: usize,
    /// Duração do áudio na taxa original, já sem `delay` e `padding`.
    pub frames: u64,
    /// Silêncio que o codificador MP3 acrescentou no início.
    pub delay: u64,
    /// Silêncio que o codificador MP3 acrescentou no fim.
    pub padding: u64,
    /// O MP3 não informa `delay`: o stem pode soar atrasado em relação aos demais.
    pub unknown_delay: bool,
}

struct Source {
    format: Box<dyn FormatReader>,
    track: Track,
    params: AudioCodecParameters,
}

fn open(path: &Path) -> Result<Source, StemError> {
    let file = File::open(path).map_err(StemError::Read)?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(extension);
    }
    let format = symphonia::default::get_probe()
        .probe(&hint, stream, Default::default(), Default::default())
        .map_err(|error| match error {
            Error::IoError(e) if e.kind() == ErrorKind::UnexpectedEof => StemError::NotAudio,
            other => other.into(),
        })?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or(StemError::NotAudio)?
        .clone();
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or(StemError::NotAudio)?
        .clone();
    Ok(Source {
        format,
        track,
        params,
    })
}

pub fn inspect(path: &Path, cancel: &AtomicBool) -> Result<StemInfo, StemError> {
    let mut source = open(path)?;
    let sample_rate = source
        .params
        .sample_rate
        .filter(|rate| SAMPLE_RATES.contains(rate))
        .ok_or_else(|| StemError::Unsupported("taxa de amostragem inválida".into()))?;
    let channels = source.params.channels.as_ref().map_or(0, |c| c.count());
    if !(1..=2).contains(&channels) {
        return Err(StemError::Channels(channels));
    }

    let is_mp3 = source.format.format_info().format == FORMAT_ID_MP3;
    // Para codificadores que não reconhece, o `symphonia` informa atraso zero, impossível em MP3.
    let known_delay = source.track.delay.filter(|&delay| delay > 0);
    let delay = u64::from(known_delay.unwrap_or(0));
    let padding = u64::from(source.track.padding.unwrap_or(0));
    let frames = match source.track.num_frames {
        Some(frames) if !is_mp3 => frames,
        declared => {
            // Sem cabeçalho Xing, a duração que o `symphonia` informa para MP3 é só uma estimativa.
            let mp3_frame = is_mp3.then(|| mp3_frame_length(sample_rate));
            let total = count_frames(&mut source, mp3_frame, cancel)?;
            // Um quadro a menos já desalinharia o restante do stem.
            if known_delay.is_some() && declared.is_some_and(|n| total < n + delay + padding) {
                return Err(StemError::Truncated);
            }
            total.saturating_sub(delay + padding)
        }
    };
    if frames == 0 {
        return Err(StemError::Empty);
    }

    Ok(StemInfo {
        sample_rate,
        channels,
        frames,
        delay,
        padding,
        unknown_delay: is_mp3 && known_delay.is_none(),
    })
}

/// Amostras por canal em cada quadro MP3, definidas pela norma.
fn mp3_frame_length(sample_rate: u32) -> u64 {
    if sample_rate >= 32_000 { 1152 } else { 576 }
}

/// Percorre o arquivo sem decodificar. Em MP3, conta quadros de tamanho fixo porque o `symphonia`
/// 0.6.1 informa uma duração errada nos pacotes que contêm `delay` ou `padding`.
fn count_frames(
    source: &mut Source,
    mp3_frame: Option<u64>,
    cancel: &AtomicBool,
) -> Result<u64, StemError> {
    let mut total = 0;
    while let Some(packet) = source.format.next_packet()? {
        if cancel.load(Ordering::Relaxed) {
            return Err(StemError::Cancelled);
        }
        if packet.track_id == source.track.id {
            total += mp3_frame.unwrap_or(packet.dur.get());
        }
    }
    Ok(total)
}

/// Decodifica o arquivo inteiro para `f32` planar, na taxa original. Qualquer trecho ilegível é um
/// erro: pulá-lo adiantaria o restante do stem em relação aos demais.
pub fn decode(
    path: &Path,
    info: &StemInfo,
    cancel: &AtomicBool,
    mut on_frames: impl FnMut(u64),
) -> Result<Vec<Vec<f32>>, StemError> {
    let mut source = open(path)?;
    // O modo `gapless` cortaria o fim dos MP3 cuja duração é estimada; o corte é feito aqui.
    let options = AudioDecoderOptions::default().gapless(false).verify(true);
    let mut decoder =
        symphonia::default::get_codecs().make_audio_decoder(&source.params, &options)?;

    let frames = usize::try_from(info.frames).map_err(|_| StemError::OutOfMemory)?;
    let mut channels = vec![Vec::new(); info.channels];
    for channel in &mut channels {
        channel
            .try_reserve_exact(frames)
            .map_err(|_| StemError::OutOfMemory)?;
    }

    let mut block: Vec<Vec<f32>> = Vec::new();
    let mut skip = info.delay;
    let mut decoded = 0;
    let mut invalid_samples = 0_u64;
    while let Some(packet) = source.format.next_packet()? {
        if cancel.load(Ordering::Relaxed) {
            return Err(StemError::Cancelled);
        }
        if packet.track_id != source.track.id {
            continue;
        }
        let buffer = decoder.decode(&packet)?;
        if buffer.num_planes() != info.channels || buffer.spec().rate() != info.sample_rate {
            return Err(StemError::Corrupted("o formato muda no meio".into()));
        }
        buffer.copy_to_vecs_planar(&mut block);
        let length = buffer.frames();
        decoded += length as u64;

        let start = skip.min(length as u64) as usize;
        skip -= start as u64;
        let mut kept = 0;
        for (channel, samples) in channels.iter_mut().zip(&mut block) {
            let end = length.min(start + (frames - channel.len()));
            for sample in &mut samples[start..end] {
                if !sample.is_finite() {
                    *sample = 0.0;
                    invalid_samples += 1;
                }
            }
            channel.extend_from_slice(&samples[start..end]);
            kept = end - start;
        }
        on_frames(kept as u64);
    }

    if decoded < info.delay + info.frames {
        return Err(StemError::Truncated);
    }
    if decoder.finalize().verify_ok == Some(false) {
        return Err(StemError::Corrupted(
            "o áudio não confere com a verificação (MD5) do arquivo".into(),
        ));
    }
    if invalid_samples > 0 {
        tracing::warn!(
            path = %path.display(),
            invalid_samples,
            "amostras inválidas (NaN ou infinito) substituídas por silêncio"
        );
    }
    Ok(channels)
}

#[cfg(test)]
mod tests {
    use super::super::test_files::{
        AiffFormat, TempDir, fixture, pulse_position, write_aiff, write_wav,
    };
    use super::*;
    use hound::{SampleFormat, WavSpec};

    fn load(path: &Path) -> Result<(StemInfo, Vec<Vec<f32>>), StemError> {
        let cancel = AtomicBool::new(false);
        let info = inspect(path, &cancel)?;
        let mut reported = 0;
        let channels = decode(path, &info, &cancel, |frames| reported += frames)?;
        assert_eq!(reported, info.frames);
        Ok((info, channels))
    }

    #[test]
    fn wav_formats_keep_values_and_channel_order() {
        let dir = TempDir::new();
        for (bits, format) in [
            (16, SampleFormat::Int),
            (24, SampleFormat::Int),
            (32, SampleFormat::Int),
            (32, SampleFormat::Float),
        ] {
            for channels in [1, 2] {
                let path = dir.join("a.wav");
                let spec = WavSpec {
                    channels,
                    sample_rate: 48_000,
                    bits_per_sample: bits,
                    sample_format: format,
                };
                // Mais longo que um pacote do leitor, com o segundo canal invertido.
                let signal = |frame: usize, channel: usize| {
                    let value = (frame % 1000) as f32 / 1000.0 - 0.5;
                    if channel == 0 { value } else { -value }
                };
                write_wav(&path, spec, 5000, signal);

                let (info, decoded) = load(&path).expect("WAV válido");

                assert_eq!((info.frames, info.channels), (5000, channels as usize));
                assert_eq!(decoded.len(), channels as usize);
                for (c, samples) in decoded.iter().enumerate() {
                    assert_eq!(samples.len(), 5000);
                    for (n, &sample) in samples.iter().enumerate() {
                        assert!(
                            (sample - signal(n, c)).abs() < 1.0 / 32_000.0,
                            "{bits} bits {format:?}, canal {c}, frame {n}"
                        );
                    }
                }
            }
        }
    }

    /// Duração ímpar: em 24 bits mono, o bloco de áudio exige um byte de alinhamento.
    #[test]
    fn aiff_formats_keep_values_and_channel_order() {
        let dir = TempDir::new();
        let path = dir.join("a.aif");
        let signal = |frame: usize, channel: usize| {
            let value = (frame % 1000) as f32 / 1000.0 - 0.5;
            if channel == 0 { value } else { -value }
        };
        for format in [
            AiffFormat::Pcm(16),
            AiffFormat::Pcm(24),
            AiffFormat::Pcm(32),
            AiffFormat::LittleEndian16,
            AiffFormat::Float32,
        ] {
            for channels in [1, 2] {
                write_aiff(&path, format, 44_100, channels, 5001, signal);

                let (info, decoded) = load(&path).expect("AIFF válido");

                assert_eq!(info.sample_rate, 44_100);
                assert_eq!((info.frames, info.channels), (5001, channels));
                assert!(!info.unknown_delay);
                for (c, samples) in decoded.iter().enumerate() {
                    for (n, &sample) in samples.iter().enumerate() {
                        assert!(
                            (sample - signal(n, c)).abs() < 1.0 / 32_000.0,
                            "{format:?}, canal {c}, frame {n}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn invalid_float_samples_become_silence() {
        let dir = TempDir::new();
        let path = dir.join("a.wav");
        let spec = WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        };
        write_wav(&path, spec, 4, |frame, _| {
            [0.25, f32::NAN, f32::INFINITY, -0.25][frame]
        });

        let (_, decoded) = load(&path).expect("WAV válido");

        assert_eq!(decoded, [[0.25, 0.0, 0.0, -0.25]]);
    }

    #[test]
    fn flac_and_tagged_mp3_match_the_original_timing() {
        for name in ["pulse.flac", "pulse_lame.mp3"] {
            let (info, decoded) = load(&fixture(name)).expect(name);

            assert_eq!((info.sample_rate, info.channels), (44_100, 2), "{name}");
            assert_eq!(info.frames, 22_050, "{name}");
            assert!(!info.unknown_delay, "{name}");
            assert_eq!(pulse_position(&decoded[0]), 11_025, "{name}");
            assert!((decoded[0][11_025] - 0.8).abs() < 0.05, "{name}");
            assert!((decoded[1][11_025] + 0.4).abs() < 0.05, "{name}");
        }
    }

    #[test]
    fn untagged_mp3_is_decoded_to_the_end_and_flagged() {
        let (info, decoded) = load(&fixture("pulse_untagged.mp3")).expect("MP3 válido");

        assert!(info.unknown_delay);
        assert_eq!(info.frames % 1152, 0);
        assert!(info.frames >= 22_050);
        assert!(pulse_position(&decoded[0]) > 11_025);
    }

    #[test]
    fn mp3_from_an_unknown_encoder_is_flagged() {
        let dir = TempDir::new();
        let path = dir.join("a.mp3");
        let mut bytes = std::fs::read(fixture("pulse_lame.mp3")).expect("fixture");
        assert_eq!(&bytes[156..159], b"Lav");
        bytes[156..160].copy_from_slice(b"Outr");
        std::fs::write(&path, bytes).expect("gravar");

        let (info, _) = load(&path).expect("MP3 válido");

        assert!(info.unknown_delay);
    }

    /// O `symphonia` estima a duração pelos primeiros quadros; aqui os seguintes são menores.
    #[test]
    fn untagged_mp3_is_not_cut_at_the_estimated_duration() {
        let dir = TempDir::new();
        let path = dir.join("a.mp3");
        let start = std::fs::read(fixture("pulse_untagged.mp3")).expect("fixture");
        let rest = std::fs::read(fixture("pulse_untagged_32k.mp3")).expect("fixture");
        std::fs::write(&path, [start, rest.repeat(10)].concat()).expect("gravar");

        let (info, decoded) = load(&path).expect("MP3 válido");

        let estimate = open(&path).expect("abrir").track.num_frames;
        assert!(estimate.is_some_and(|estimate| estimate < info.frames / 2));
        // Onze trechos de 0,5 s, com o último pulso presente.
        assert!(info.frames >= 11 * 22_050);
        assert!(
            decoded[0][info.frames as usize - 22_050..]
                .iter()
                .any(|s| *s > 0.5)
        );
    }

    #[test]
    fn mp3_with_a_large_cover_is_accepted() {
        let dir = TempDir::new();
        let path = dir.join("a.mp3");
        // Tag ID3v2.3 com um quadro APIC de 2 MB.
        let picture = 2_u32 << 20;
        let size = picture + 10;
        let mut bytes = b"ID3\x03\x00\x00".to_vec();
        bytes.extend([21, 14, 7, 0].map(|shift| ((size >> shift) & 0x7f) as u8));
        bytes.extend(b"APIC");
        bytes.extend(picture.to_be_bytes());
        bytes.extend([0, 0]);
        bytes.extend(b"\0image/jpeg\0\x03\0");
        bytes.resize(20 + picture as usize, 0xAA);
        bytes.extend(std::fs::read(fixture("pulse_lame.mp3")).expect("fixture"));
        std::fs::write(&path, bytes).expect("gravar");

        let (info, decoded) = load(&path).expect("MP3 válido");

        assert_eq!(info.frames, 22_050);
        assert_eq!(pulse_position(&decoded[0]), 11_025);
    }

    #[test]
    fn truncated_files_are_rejected() {
        let dir = TempDir::new();
        let wav = dir.join("inteiro.wav");
        write_wav(
            &wav,
            WavSpec {
                channels: 2,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: SampleFormat::Int,
            },
            22_050,
            |_, _| 0.1,
        );
        let aiff = dir.join("inteiro.aif");
        write_aiff(&aiff, AiffFormat::Pcm(16), 44_100, 2, 22_050, |_, _| 0.1);
        for source in [wav, aiff, fixture("pulse.flac"), fixture("pulse_lame.mp3")] {
            let bytes = std::fs::read(&source).expect("ler");
            let path = dir
                .join("cortado")
                .with_extension(source.extension().expect("extensão"));
            std::fs::write(&path, &bytes[..bytes.len() * 19 / 20]).expect("gravar");

            let result = load(&path);

            assert!(
                matches!(result, Err(StemError::Truncated | StemError::NotAudio)),
                "{source:?}: {result:?}"
            );
        }
    }

    #[test]
    fn damaged_flac_is_rejected() {
        let dir = TempDir::new();
        let path = dir.join("a.flac");
        let mut bytes = std::fs::read(fixture("pulse.flac")).expect("fixture");
        let position = bytes.len() - 400;
        bytes[position..position + 16].fill(0x55);
        std::fs::write(&path, bytes).expect("gravar");

        assert!(load(&path).is_err());
    }

    #[test]
    fn damaged_mp3_never_changes_the_duration_silently() {
        let dir = TempDir::new();
        let path = dir.join("a.mp3");
        let original = std::fs::read(fixture("pulse_lame.mp3")).expect("fixture");
        for position in (500..original.len() - 600).step_by(97) {
            let mut bytes = original.clone();
            bytes[position..position + 500].fill(0x55);
            std::fs::write(&path, bytes).expect("gravar");

            if let Ok((info, _)) = load(&path) {
                assert_eq!(info.frames, 22_050, "dano em {position}");
            }
        }
    }

    #[test]
    fn files_without_audio_are_rejected() {
        let dir = TempDir::new();
        let cases: [(&str, Vec<u8>); 4] = [
            ("vazio.wav", Vec::new()),
            ("lixo.wav", vec![0x5A; 50_000]),
            ("lixo.mp3", b"texto qualquer".repeat(1000)),
            ("cabecalho.wav", b"RIFF\x24\0\0\0WAVE".to_vec()),
        ];
        for (name, bytes) in cases {
            let path = dir.join(name);
            std::fs::write(&path, bytes).expect("gravar");
            assert!(load(&path).is_err(), "{name}");
        }
        assert!(matches!(
            load(&dir.join("inexistente.wav")),
            Err(StemError::Read(_))
        ));
    }

    #[test]
    fn empty_and_multichannel_wavs_are_rejected() {
        let dir = TempDir::new();
        let path = dir.join("a.wav");
        let spec = |channels| WavSpec {
            channels,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };

        write_wav(&path, spec(2), 0, |_, _| 0.0);
        assert!(matches!(load(&path), Err(StemError::Empty)));

        write_wav(&path, spec(6), 10, |_, _| 0.0);
        assert!(matches!(load(&path), Err(StemError::Channels(6))));
    }

    #[test]
    fn stops_when_cancelled() {
        let path = fixture("pulse_lame.mp3");
        let info = inspect(&path, &AtomicBool::new(false)).expect("MP3 válido");
        let cancelled = AtomicBool::new(true);

        assert!(matches!(
            inspect(&path, &cancelled),
            Err(StemError::Cancelled)
        ));
        assert!(matches!(
            decode(&path, &info, &cancelled, |_| {}),
            Err(StemError::Cancelled)
        ));
    }
}
