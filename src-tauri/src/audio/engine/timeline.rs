//! Linha do tempo de uma música: o que ocorre no fim e as ações presas a uma posição.
//!
//! Montada e validada fora da callback, que só a consulta.

use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

const FADE_MS: u32 = 5;
const MIN_REPEAT_MS: u32 = 100;

/// Duração dos fades do transporte e do crossfade dos saltos e repetições.
pub fn fade_frames(sample_rate: u32) -> u32 {
    (sample_rate * FADE_MS / 1000).max(1)
}

/// Frame mais próximo em outra taxa. Zero em `from` indica que já está na taxa certa.
pub fn convert_frame(frame: u64, from: u32, to: u32) -> u64 {
    if from == 0 || from == to {
        return frame;
    }
    let (from, to) = (u128::from(from), u128::from(to));
    let converted = (u128::from(frame) * to + from / 2) / from;
    u64::try_from(converted).unwrap_or(u64::MAX)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AtEnd {
    /// Prepara a próxima música, parada no início.
    #[default]
    Stop,
    /// Emenda a próxima no frame seguinte.
    Continue,
    /// Emenda a próxima depois de um silêncio, em frames.
    ContinueAfter(u64),
}

impl AtEnd {
    const TAG_BITS: u32 = 2;

    pub fn at_rate(self, from: u32, to: u32) -> Self {
        match self {
            Self::ContinueAfter(frames) => Self::ContinueAfter(convert_frame(frames, from, to)),
            other => other,
        }
    }

    fn pack(self) -> u64 {
        match self {
            Self::Stop => 0,
            Self::Continue | Self::ContinueAfter(0) => 1,
            Self::ContinueAfter(frames) => (frames << Self::TAG_BITS) | 2,
        }
    }

    fn unpack(packed: u64) -> Self {
        match packed & ((1 << Self::TAG_BITS) - 1) {
            1 => Self::Continue,
            2 => Self::ContinueAfter(packed >> Self::TAG_BITS),
            _ => Self::Stop,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    /// Pausa neste frame, já em silêncio. O Play continua dele.
    Stop {
        at: u64,
    },
    Repeat(Repeat),
}

impl Action {
    /// O arredondamento não pode levar o fim de um trecho para além do fim da música.
    pub fn at_rate(self, from: u32, to: u32, song_frames: u64) -> Self {
        let convert = |frame| match convert_frame(frame, from, to) {
            converted if converted == song_frames + 1 && from != to => song_frames,
            converted => converted,
        };
        match self {
            Self::Stop { at } => Self::Stop { at: convert(at) },
            Self::Repeat(repeat) => Self::Repeat(Repeat {
                start: convert(repeat.start),
                end: convert(repeat.end),
                ..repeat
            }),
        }
    }
}

/// Trecho repetido, de `start` até antes de `end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repeat {
    pub start: u64,
    pub end: u64,
    /// Total de vezes que o trecho toca. `None`: até o operador liberar.
    pub passes: Option<u32>,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum TimelineError {
    #[error("há uma ação fora da música")]
    OutOfSong,
    #[error("o trecho repetido precisa ter pelo menos {MIN_REPEAT_MS} ms")]
    ShortRepeat,
    #[error("um trecho precisa tocar pelo menos 2 vezes para ser repetido")]
    Passes,
    #[error("há trechos repetidos sobrepostos")]
    Overlap,
    #[error("há uma parada perto demais do início ou do fim de um trecho repetido")]
    StopNearRepeat,
}

#[derive(Debug, Default)]
pub struct Timeline {
    /// Em ordem, sem repetidos.
    stops: Box<[u64]>,
    /// Em ordem, sem sobreposição.
    repeats: Box<[Repeat]>,
    /// Pode mudar com a música tocando.
    at_end: AtomicU64,
}

impl Timeline {
    pub fn new(
        actions: &[Action],
        at_end: AtEnd,
        song_frames: u64,
        sample_rate: u32,
    ) -> Result<Self, TimelineError> {
        let mut stops = Vec::new();
        let mut repeats = Vec::new();
        for action in actions {
            match *action {
                Action::Stop { at } if at == 0 || at >= song_frames => {
                    return Err(TimelineError::OutOfSong);
                }
                Action::Stop { at } => stops.push(at),
                Action::Repeat(repeat) => {
                    check_repeat(&repeat, song_frames, sample_rate)?;
                    repeats.push(repeat);
                }
            }
        }
        stops.sort_unstable();
        stops.dedup();
        repeats.sort_unstable_by_key(|repeat| repeat.start);
        if repeats.windows(2).any(|pair| pair[1].start < pair[0].end) {
            return Err(TimelineError::Overlap);
        }
        // O fade da parada não pode atravessar um salto. Parar exatamente no início é possível.
        let fade = u64::from(fade_frames(sample_rate));
        let too_close = |stop: u64, repeat: &Repeat| {
            (stop > repeat.start && stop - repeat.start < fade) || stop.abs_diff(repeat.end) < fade
        };
        if stops
            .iter()
            .any(|&stop| repeats.iter().any(|repeat| too_close(stop, repeat)))
        {
            return Err(TimelineError::StopNearRepeat);
        }
        Ok(Self {
            stops: stops.into(),
            repeats: repeats.into(),
            at_end: AtomicU64::new(at_end.pack()),
        })
    }

    pub fn at_end(&self) -> AtEnd {
        AtEnd::unpack(self.at_end.load(Ordering::Relaxed))
    }

    pub fn set_at_end(&self, at_end: AtEnd) {
        self.at_end.store(at_end.pack(), Ordering::Relaxed);
    }

    /// Primeira parada depois de `position`. A do próprio frame já foi cumprida.
    pub fn next_stop(&self, position: u64) -> Option<u64> {
        let index = self.stops.partition_point(|&stop| stop <= position);
        self.stops.get(index).copied()
    }

    /// Trecho repetido que contém `position` ou, se nenhum contiver, o seguinte.
    pub fn next_repeat(&self, position: u64) -> Option<Repeat> {
        let index = self.repeats.partition_point(|r| r.end <= position);
        self.repeats.get(index).copied()
    }
}

/// Validação de um trecho, dentro ou fora da linha do tempo.
pub fn check_repeat(
    repeat: &Repeat,
    song_frames: u64,
    sample_rate: u32,
) -> Result<(), TimelineError> {
    if repeat.end > song_frames {
        return Err(TimelineError::OutOfSong);
    }
    let shortest = u64::from(sample_rate * MIN_REPEAT_MS / 1000);
    if repeat.end.saturating_sub(repeat.start) < shortest {
        return Err(TimelineError::ShortRepeat);
    }
    if repeat.passes.is_some_and(|passes| passes < 2) {
        return Err(TimelineError::Passes);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const FRAMES: u64 = 100_000;

    fn repeat(start: u64, end: u64) -> Action {
        Action::Repeat(Repeat {
            start,
            end,
            passes: None,
        })
    }

    fn build(actions: &[Action]) -> Result<Timeline, TimelineError> {
        Timeline::new(actions, AtEnd::Stop, FRAMES, RATE)
    }

    #[test]
    fn finds_actions_given_in_any_order() {
        let timeline = build(&[
            repeat(30_000, 40_000),
            Action::Stop { at: 26_000 },
            repeat(10_000, 20_000),
            Action::Stop { at: 5000 },
            repeat(20_000, 24_800),
        ])
        .expect("linha do tempo");

        assert_eq!(timeline.next_stop(0), Some(5000));
        assert_eq!(timeline.next_stop(5000), Some(26_000));
        assert_eq!(timeline.next_stop(26_000), None);
        let start = |position| timeline.next_repeat(position).map(|repeat| repeat.start);
        assert_eq!(start(0), Some(10_000));
        assert_eq!(start(10_000), Some(10_000));
        assert_eq!(start(19_999), Some(10_000));
        assert_eq!(start(20_000), Some(20_000));
        assert_eq!(start(40_000), None);
    }

    #[test]
    fn refuses_what_could_not_be_played_without_clicks() {
        use TimelineError::*;
        let once = Action::Repeat(Repeat {
            start: 0,
            end: 10_000,
            passes: Some(1),
        });
        for (actions, error) in [
            (vec![Action::Stop { at: 0 }], OutOfSong),
            (vec![Action::Stop { at: FRAMES }], OutOfSong),
            (vec![repeat(0, FRAMES + 1)], OutOfSong),
            (vec![repeat(1000, 1000 + 4799)], ShortRepeat),
            (vec![repeat(9000, 1000)], ShortRepeat),
            (vec![once], Passes),
            (vec![repeat(0, 10_000), repeat(9999, 20_000)], Overlap),
        ] {
            assert_eq!(build(&actions).err(), Some(error), "{actions:?}");
        }
        for (at, allowed) in [
            (10_000, true),
            (10_001, false),
            (10_239, false),
            (10_240, true),
            (19_760, true),
            (19_761, false),
            (20_000, false),
            (20_239, false),
            (20_240, true),
        ] {
            let result = build(&[repeat(10_000, 20_000), Action::Stop { at }]);
            assert_eq!(result.is_ok(), allowed, "parada em {at}");
        }
        assert!(build(&[repeat(0, FRAMES)]).is_ok());
    }

    #[test]
    fn the_end_behavior_can_change_at_any_time() {
        let timeline = Timeline::default();
        assert_eq!(timeline.at_end(), AtEnd::Stop);
        for at_end in [
            AtEnd::Continue,
            AtEnd::ContinueAfter(RATE.into()),
            AtEnd::Stop,
        ] {
            timeline.set_at_end(at_end);
            assert_eq!(timeline.at_end(), at_end);
        }
        timeline.set_at_end(AtEnd::ContinueAfter(0));
        assert_eq!(timeline.at_end(), AtEnd::Continue);
    }

    #[test]
    fn frames_are_converted_between_rates() {
        assert_eq!(convert_frame(44_100, 44_100, 48_000), 48_000);
        assert_eq!(convert_frame(1, 48_000, 44_100), 1);
        assert_eq!(convert_frame(77, 0, 48_000), 77);
        assert_eq!(convert_frame(u64::MAX, 1, 48_000), u64::MAX);
        let end = Action::Repeat(Repeat {
            start: 0,
            end: 48_001,
            passes: None,
        });
        assert_eq!(
            end.at_rate(96_000, 48_000, 24_000),
            Action::Repeat(Repeat {
                start: 0,
                end: 24_000,
                passes: None
            })
        );
    }

    #[test]
    fn uses_the_json_format_expected_from_the_ui() {
        let json = serde_json::json!([
            { "stop": { "at": 5 } },
            { "repeat": { "start": 1, "end": 2, "passes": null } }
        ]);
        let actions = [
            Action::Stop { at: 5 },
            Action::Repeat(Repeat {
                start: 1,
                end: 2,
                passes: None,
            }),
        ];
        assert_eq!(serde_json::to_value(actions).expect("JSON"), json);
        let after = serde_json::to_value(AtEnd::ContinueAfter(9)).expect("JSON");
        assert_eq!(after, serde_json::json!({ "continueAfter": 9 }));
    }
}
