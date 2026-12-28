//! Relógio mestre e posição do transporte, publicados pela callback de áudio.

use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TransportState {
    Stopped,
    Playing,
    Paused,
}

const STATE_BITS: u32 = 2;

/// Só a callback escreve, exceto quando não há saída aberta.
#[derive(Debug, Default)]
pub struct EngineClock {
    /// Frames entregues ao dispositivo desde o início do app. Nunca volta, nem ao trocar de saída.
    device_frames: AtomicU64,
    /// Posição e estado no mesmo valor, para que nunca sejam lidos de momentos diferentes.
    transport: AtomicU64,
}

impl EngineClock {
    pub fn device_frames(&self) -> u64 {
        self.device_frames.load(Ordering::Acquire)
    }

    pub fn transport(&self) -> (TransportState, u64) {
        let packed = self.transport.load(Ordering::Acquire);
        let state = match packed & ((1 << STATE_BITS) - 1) {
            1 => TransportState::Playing,
            2 => TransportState::Paused,
            _ => TransportState::Stopped,
        };
        (state, packed >> STATE_BITS)
    }

    pub(super) fn advance_device(&self, frames: u64) {
        self.device_frames.fetch_add(frames, Ordering::Release);
    }

    pub(super) fn set_transport(&self, state: TransportState, position: u64) {
        let state = match state {
            TransportState::Stopped => 0,
            TransportState::Playing => 1,
            TransportState::Paused => 2,
        };
        self.transport
            .store((position << STATE_BITS) | state, Ordering::Release);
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
            TransportState::Stopped,
        ] {
            clock.set_transport(state, position);
            assert_eq!(clock.transport(), (state, position));
        }
    }
}
