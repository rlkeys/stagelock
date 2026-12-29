//! Cálculo e orçamento de RAM. O áudio fica inteiro em memória durante o show.

use sysinfo::{MemoryRefreshKind, System};

use super::LoadError;
use super::decode::StemInfo;
use super::resample::resampled_frames;

/// RAM que precisa sobrar para o sistema e para os demais buffers do app.
const RESERVE_BYTES: u64 = 1 << 30;

/// RAM física livre neste momento; já desconta as músicas carregadas.
pub fn available_bytes() -> Result<u64, LoadError> {
    let mut system = System::new().map_err(|error| LoadError::MemoryQuery(error.to_string()))?;
    system.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
    Ok(system.available_memory())
}

/// RAM instalada, ou zero se não for possível consultar.
pub fn total_bytes() -> u64 {
    let Ok(mut system) = System::new() else {
        return 0;
    };
    system.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
    system.total_memory()
}

/// Memória livre que permite usar `bytes`, descontada a reserva do sistema.
pub fn with_reserve(bytes: u64) -> u64 {
    bytes.saturating_add(RESERVE_BYTES)
}

fn pcm_bytes(frames: u64, channels: usize) -> u64 {
    frames
        .saturating_mul(channels as u64)
        .saturating_mul(size_of::<f32>() as u64)
}

/// Pico de RAM do carregamento: todos os buffers finais mais o maior original em resampling, já
/// que os stems são processados um por vez.
pub fn required_bytes<'a>(stems: impl IntoIterator<Item = &'a StemInfo>, target_rate: u32) -> u64 {
    let mut total = 0_u64;
    let mut largest_source = 0;
    for stem in stems {
        let frames = resampled_frames(stem.frames, stem.sample_rate, target_rate);
        total = total.saturating_add(pcm_bytes(frames, stem.channels));
        if stem.sample_rate != target_rate {
            largest_source = largest_source.max(pcm_bytes(stem.frames, stem.channels));
        }
    }
    total.saturating_add(largest_source)
}

pub fn check_budget(required: u64, available: u64) -> Result<(), LoadError> {
    let usable = available.saturating_sub(RESERVE_BYTES);
    if required > usable {
        return Err(LoadError::NotEnoughMemory { required, usable });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stem(sample_rate: u32, channels: usize, frames: u64) -> StemInfo {
        StemInfo {
            sample_rate,
            channels,
            frames,
            delay: 0,
            padding: 0,
            unknown_delay: false,
        }
    }

    #[test]
    fn counts_every_final_buffer() {
        let stems = vec![stem(48_000, 2, 5 * 60 * 48_000); 12];

        assert_eq!(required_bytes(&stems, 48_000), 1_382_400_000);
    }

    #[test]
    fn adds_only_the_largest_original_when_resampling() {
        let stems = [
            stem(44_100, 1, 44_100),
            stem(44_100, 2, 44_100),
            stem(48_000, 2, 48_000),
        ];

        assert_eq!(
            required_bytes(&stems, 48_000),
            (48_000 * 5 + 44_100 * 2) * 4
        );
    }

    #[test]
    fn absurd_durations_do_not_overflow() {
        assert_eq!(
            required_bytes(&[stem(44_100, 2, u64::MAX)], 48_000),
            u64::MAX
        );
    }

    #[test]
    fn keeps_a_reserve_for_the_system() {
        assert!(check_budget(1000, RESERVE_BYTES + 1000).is_ok());
        assert!(matches!(
            check_budget(1001, RESERVE_BYTES + 1000),
            Err(LoadError::NotEnoughMemory {
                required: 1001,
                usable: 1000
            })
        ));
        assert!(check_budget(1, 0).is_err());
    }

    #[test]
    fn reads_the_available_memory_of_this_machine() {
        assert!(available_bytes().expect("RAM disponível") > 0);
    }
}
