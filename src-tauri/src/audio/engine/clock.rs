//! Relógio mestre e posição do transporte, publicados pela callback de áudio.

use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TransportState {
    Stopped,
    Playing,
    Paused,
    /// A música terminou e a próxima começa sozinha após um silêncio.
    Waiting,
}

const STATE_BITS: u32 = 2;
const SONG_BITS: u32 = 19;

/// Uma música colocada no motor. A mesma música colocada duas vezes recebe números diferentes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongId(u32);

impl SongId {
    pub const FIRST: Self = Self(1);

    /// Repete-se só depois de centenas de milhares de músicas.
    pub fn next(self) -> Self {
        Self(self.0 % ((1 << SONG_BITS) - 1) + 1)
    }
}

/// Situação do transporte em um único instante.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transport {
    pub state: TransportState,
    pub song: Option<SongId>,
    pub position: u64,
}

/// O que está prestes a mudar o curso da música, para a UI.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Activity {
    /// Silêncio que falta para a próxima música.
    pub wait: u64,
    /// Está em um trecho que vai se repetir.
    pub repeating: bool,
    pub jump_scheduled: bool,
}

/// Só a callback escreve, exceto quando não há saída aberta.
#[derive(Debug, Default)]
pub struct EngineClock {
    /// Frames entregues ao dispositivo desde o início do app. Nunca volta, nem ao trocar de saída.
    device_frames: AtomicU64,
    /// Posição, música e estado no mesmo valor, para que nunca sejam lidos de momentos diferentes.
    transport: AtomicU64,
    activity: AtomicU64,
    /// Início e fim do trecho em repetição, em 32 bits cada. Zero se não houver.
    repeating: AtomicU64,
}

impl TransportState {
    /// Se há som, ou ele voltará sem comando do operador.
    pub fn is_running(self) -> bool {
        matches!(self, Self::Playing | Self::Waiting)
    }
}

impl EngineClock {
    pub fn device_frames(&self) -> u64 {
        self.device_frames.load(Ordering::Acquire)
    }

    pub fn now(&self) -> Transport {
        let packed = self.transport.load(Ordering::Acquire);
        let state = match packed & ((1 << STATE_BITS) - 1) {
            1 => TransportState::Playing,
            2 => TransportState::Paused,
            3 => TransportState::Waiting,
            _ => TransportState::Stopped,
        };
        let song = (packed >> STATE_BITS) as u32 & ((1 << SONG_BITS) - 1);
        Transport {
            state,
            song: (song != 0).then_some(SongId(song)),
            position: packed >> (STATE_BITS + SONG_BITS),
        }
    }

    #[cfg(test)]
    pub fn transport(&self) -> (TransportState, u64) {
        let now = self.now();
        (now.state, now.position)
    }

    pub fn activity(&self) -> Activity {
        let packed = self.activity.load(Ordering::Relaxed);
        Activity {
            wait: packed >> 2,
            repeating: packed & 1 != 0,
            jump_scheduled: packed & 2 != 0,
        }
    }

    pub(super) fn set_activity(&self, activity: Activity) {
        let packed = (activity.wait << 2)
            | (u64::from(activity.jump_scheduled) << 1)
            | u64::from(activity.repeating);
        self.activity.store(packed, Ordering::Relaxed);
    }

    /// Trecho em que a posição está e do qual não sairá sozinha.
    pub fn repeating(&self) -> Option<(u64, u64)> {
        let packed = self.repeating.load(Ordering::Relaxed);
        (packed != 0).then_some((packed >> 32, packed & u64::from(u32::MAX)))
    }

    /// Uma música que coubesse na memória nunca passaria de 32 bits; se passar, nada é informado.
    pub(super) fn set_repeating(&self, section: Option<(u64, u64)>) {
        let packed = section
            .filter(|(_, end)| *end <= u64::from(u32::MAX))
            .map_or(0, |(start, end)| (start << 32) | end);
        self.repeating.store(packed, Ordering::Relaxed);
    }

    pub(super) fn advance_device(&self, frames: u64) {
        self.device_frames.fetch_add(frames, Ordering::Release);
    }

    pub(super) fn set_transport(&self, now: Transport) {
        let state = match now.state {
            TransportState::Stopped => 0,
            TransportState::Playing => 1,
            TransportState::Paused => 2,
            TransportState::Waiting => 3,
        };
        let song = now.song.map_or(0, |song| u64::from(song.0));
        self.transport.store(
            (now.position << (STATE_BITS + SONG_BITS)) | (song << STATE_BITS) | state,
            Ordering::Release,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_and_state_are_read_back_together() {
        let clock = EngineClock::default();
        assert_eq!(clock.transport(), (TransportState::Stopped, 0));

        // Um ano a 192 kHz.
        let position = 192_000 * 60 * 60 * 24 * 365;
        for state in [
            TransportState::Playing,
            TransportState::Paused,
            TransportState::Waiting,
            TransportState::Stopped,
        ] {
            for song in [
                None,
                Some(SongId::FIRST),
                Some(SongId((1 << SONG_BITS) - 1)),
            ] {
                let now = Transport {
                    state,
                    song,
                    position,
                };
                clock.set_transport(now);
                assert_eq!(clock.now(), now);
            }
        }
    }

    #[test]
    fn song_numbers_wrap_without_using_zero() {
        assert_eq!(SongId((1 << SONG_BITS) - 1).next(), SongId::FIRST);
    }

    #[test]
    fn activity_is_read_back() {
        let clock = EngineClock::default();
        for (repeating, jump_scheduled) in [(true, false), (false, true)] {
            let activity = Activity {
                wait: 1 << 40,
                repeating,
                jump_scheduled,
            };
            clock.set_activity(activity);
            assert_eq!(clock.activity(), activity);
        }
    }
}
