//! Mapa de andamento de uma música e a posição de cada batida, em frames.
//!
//! Calculados fora da callback, que só consulta a tabela pronta.

use serde::{Deserialize, Serialize};

const BPM: std::ops::RangeInclusive<f64> = 20.0..=400.0;
const MAX_BEATS: u32 = 32;
const UNITS: [u32; 5] = [1, 2, 4, 8, 16];

/// Andamento da música. Os stems nunca são esticados: é o click que se ajusta a eles.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TempoMap {
    /// Frame do primeiro tempo do compasso 0. Antes dele, silêncio ou anacruse, não há click.
    pub first_beat: u64,
    /// Em ordem. A primeira fica no início do compasso 0.
    pub changes: Vec<TempoChange>,
}

/// Andamento e fórmula que valem a partir de um pulso.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TempoChange {
    /// Contado a partir de 0.
    pub bar: u32,
    /// Pulso do compasso, contado a partir de 0. Fora do primeiro, a fórmula não pode mudar.
    #[serde(default)]
    pub beat: u32,
    /// Semínimas por minuto, qualquer que seja a fórmula.
    pub bpm: f64,
    /// Numerador da fórmula: batidas por compasso.
    pub beats: u32,
    /// Denominador da fórmula: a figura de cada batida.
    pub unit: u32,
    /// O andamento muda aos poucos até o da mudança seguinte, à mesma razão a cada segundo.
    #[serde(default)]
    pub gradual: bool,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum TempoError {
    #[error("o mapa de andamento precisa começar no primeiro compasso")]
    Start,
    #[error("as mudanças de andamento estão fora de ordem")]
    Order,
    #[error("o andamento precisa estar entre {} e {} BPM", BPM.start(), BPM.end())]
    Bpm,
    #[error("a fórmula de compasso não é válida")]
    Signature,
    #[error("a fórmula de compasso só pode mudar no início de um compasso")]
    SignatureInsideBar,
    #[error("há uma mudança de andamento em um pulso que o compasso não tem")]
    NoBeat,
    #[error("falta o andamento final de uma mudança gradual")]
    OpenRamp,
    #[error("o primeiro tempo está fora da música")]
    OutOfSong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Beat {
    pub frame: u64,
    /// Primeiro tempo do compasso.
    pub strong: bool,
}

/// Batidas e compassos de uma música, em ordem.
#[derive(Debug)]
pub struct BeatGrid {
    beats: Box<[Beat]>,
    /// Início de cada compasso. O último pode ser o próprio fim da música.
    bars: Box<[u64]>,
}

/// Trecho entre duas mudanças.
struct Section {
    change: TempoChange,
    /// Segundos desde o primeiro tempo.
    start: f64,
    /// Variação do andamento, em BPM por segundo.
    slope: f64,
}

impl Section {
    fn new(change: TempoChange, next: Option<&TempoChange>, start: f64) -> Self {
        let mut section = Self {
            change,
            start,
            slope: 0.0,
        };
        if let Some(next) = next.filter(|_| change.gradual) {
            let duration = 120.0 * section.quarters(next.bar, next.beat) / (change.bpm + next.bpm);
            section.slope = (next.bpm - change.bpm) / duration;
        }
        section
    }

    /// Semínimas do início do trecho até uma batida.
    fn quarters(&self, bar: u32, beat: u32) -> f64 {
        let change = &self.change;
        let bars = f64::from(bar) - f64::from(change.bar);
        let beats = bars * f64::from(change.beats) + f64::from(beat) - f64::from(change.beat);
        beats * 4.0 / f64::from(change.unit)
    }

    /// Instante de uma batida. Parte sempre do início do trecho, para não acumular erro.
    fn time(&self, bar: u32, beat: u32) -> f64 {
        let quarters = self.quarters(bar, beat);
        let bpm = self.change.bpm;
        // Raiz de slope/2·t² + bpm·t = 60·quarters, na forma que também vale com slope zero.
        let root = (bpm * bpm + 120.0 * self.slope * quarters).max(0.0).sqrt();
        self.start + 120.0 * quarters / (bpm + root)
    }
}

impl TempoChange {
    fn at(&self) -> (u32, u32) {
        (self.bar, self.beat)
    }
}

impl TempoMap {
    fn check(&self) -> Result<(), TempoError> {
        if self
            .changes
            .first()
            .is_none_or(|change| change.at() != (0, 0))
        {
            return Err(TempoError::Start);
        }
        if self
            .changes
            .windows(2)
            .any(|pair| pair[0].at() >= pair[1].at())
        {
            return Err(TempoError::Order);
        }
        for change in &self.changes {
            // NaN também fica fora do intervalo.
            if !BPM.contains(&change.bpm) {
                return Err(TempoError::Bpm);
            }
            if !(1..=MAX_BEATS).contains(&change.beats) || !UNITS.contains(&change.unit) {
                return Err(TempoError::Signature);
            }
        }
        for pair in self.changes.windows(2) {
            let (previous, change) = (&pair[0], &pair[1]);
            if change.beat == 0 {
                continue;
            }
            if (change.beats, change.unit) != (previous.beats, previous.unit) {
                return Err(TempoError::SignatureInsideBar);
            }
            if change.beat >= change.beats {
                return Err(TempoError::NoBeat);
            }
        }
        if self.changes.last().is_some_and(|change| change.gradual) {
            return Err(TempoError::OpenRamp);
        }
        Ok(())
    }
}

impl BeatGrid {
    /// `map_rate` é a taxa em que o primeiro tempo foi contado; zero se for a da música.
    pub fn new(
        map: &TempoMap,
        map_rate: u32,
        song_frames: u64,
        sample_rate: u32,
    ) -> Result<Self, TempoError> {
        map.check()?;
        let rate = f64::from(sample_rate);
        let map_rate = if map_rate == 0 { sample_rate } else { map_rate };
        let first = map.first_beat as f64 * rate / f64::from(map_rate);
        // O único arredondamento.
        let frame = |time: f64| (first + time * rate).round() as u64;
        if frame(0.0) >= song_frames {
            return Err(TempoError::OutOfSong);
        }

        let mut beats = Vec::new();
        let mut bars = Vec::new();
        let mut start = 0.0;
        let mut changes = map.changes.iter().peekable();
        'song: while let Some(&change) = changes.next() {
            let next = changes.peek().copied();
            let section = Section::new(change, next, start);
            let (mut bar, mut beat) = change.at();
            while next.is_none_or(|next| (bar, beat) < next.at()) {
                let frame = frame(section.time(bar, beat));
                if beat == 0 && frame <= song_frames {
                    bars.push(frame);
                }
                if frame >= song_frames {
                    break 'song;
                }
                beats.push(Beat {
                    frame,
                    strong: beat == 0,
                });
                beat += 1;
                if beat == change.beats {
                    (bar, beat) = (bar + 1, 0);
                }
            }
            if let Some(next) = next {
                start = section.time(next.bar, next.beat);
            }
        }
        Ok(Self {
            beats: beats.into(),
            bars: bars.into(),
        })
    }

    /// Batida que soa em `position` e a anterior a ela.
    pub fn beats_at(&self, position: u64) -> (Option<Beat>, Option<Beat>) {
        let count = self.beats.partition_point(|beat| beat.frame <= position);
        let back = |n: usize| {
            let index = count.checked_sub(n)?;
            self.beats.get(index).copied()
        };
        (back(1), back(2))
    }

    /// Primeiro compasso que começa depois de `position`.
    pub fn next_bar(&self, position: u64) -> Option<usize> {
        let index = self.bars.partition_point(|&start| start <= position);
        (index < self.bars.len()).then_some(index)
    }

    pub fn bar_start(&self, bar: usize) -> Option<u64> {
        self.bars.get(bar).copied()
    }

    /// Início do compasso a que uma marcação se refere. Uma marcação feita à mão, pouco antes do
    /// tempo forte, pertence ao compasso que começa nele.
    pub fn bar_of(&self, marker: u64) -> Option<u64> {
        let index = self.beats.partition_point(|beat| beat.frame <= marker);
        let after = self.beats.get(index);
        let before = index.checked_sub(1).and_then(|index| self.beats.get(index));
        let nearest = match (before, after) {
            (Some(before), Some(after)) if after.frame - marker < marker - before.frame => after,
            (Some(before), _) => before,
            (None, after) => after?,
        };
        let bar = self.bars.partition_point(|&start| start <= nearest.frame);
        self.bar_start(bar.checked_sub(1)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(bar: u32, bpm: f64, beats: u32, unit: u32) -> TempoChange {
        TempoChange {
            bar,
            beat: 0,
            bpm,
            beats,
            unit,
            gradual: false,
        }
    }

    fn map(first_beat: u64, changes: &[TempoChange]) -> TempoMap {
        TempoMap {
            first_beat,
            changes: changes.to_vec(),
        }
    }

    fn grid(map: &TempoMap, frames: u64, rate: u32) -> BeatGrid {
        BeatGrid::new(map, 0, frames, rate).expect("mapa válido")
    }

    #[test]
    fn beats_stay_exact_after_hours() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            let song = u64::from(rate) * 3600 * 10;
            let grid = grid(&map(777, &[change(0, 127.3, 4, 4)]), song, rate);
            assert!(grid.beats.len() > 76_000);
            for (index, beat) in grid.beats.iter().enumerate() {
                // 127,3 BPM em inteiros: cada batida dura 600/1273 s.
                let exact = index as u128 * 600 * u128::from(rate);
                let error = (u128::from(beat.frame) - 777) * 1273;
                assert!(error.abs_diff(exact) * 2 <= 1273 + 1, "batida {index}");
                assert_eq!(beat.strong, index % 4 == 0);
            }
        }
    }

    #[test]
    fn signatures_and_tempos_change_at_the_bar() {
        // 2 compassos de 4/4 a 120, 1 de 6/8 a 120 e o resto em 3/4 a 60.
        let changes = [
            change(0, 120.0, 4, 4),
            change(2, 120.0, 6, 8),
            change(3, 60.0, 3, 4),
        ];
        let grid = grid(&map(1000, &changes), 48_000 * 12, 48_000);
        let bars = [0, 96_000, 192_000, 264_000, 408_000, 552_000];
        assert_eq!(*grid.bars, bars.map(|frame| frame + 1000));
        let spacing: Vec<_> = grid
            .beats
            .windows(2)
            .map(|pair| pair[1].frame - pair[0].frame)
            .collect();
        assert_eq!(spacing[..8], [24_000; 8]);
        assert_eq!(spacing[8..14], [12_000; 6]);
        assert!(spacing[14..].iter().all(|&frames| frames == 48_000));
    }

    #[test]
    fn a_gradual_change_moves_evenly_and_arrives_on_the_bar() {
        for (from, to) in [(60.0, 180.0), (180.0, 60.0)] {
            let ramp = TempoChange {
                gradual: true,
                ..change(0, from, 4, 4)
            };
            let grid = grid(&map(0, &[ramp, change(5, to, 4, 4)]), 48_000 * 60, 48_000);
            // 20 batidas à média de 120 BPM levam 10 s.
            assert_eq!(grid.bars[5], 480_000);
            for (index, beat) in grid.beats[..=20].iter().enumerate() {
                let t = beat.frame as f64 / 48_000.0;
                let slope = (to - from) / 10.0;
                let beats = (from * t + slope * t * t / 2.0) / 60.0;
                assert!(
                    (beats - index as f64).abs() < 1e-4,
                    "batida {index}: {beats}"
                );
            }
            let after = grid.beats[21].frame - grid.beats[20].frame;
            assert_eq!(after, (48_000.0 * 60.0 / to) as u64);
        }
    }

    #[test]
    fn the_tempo_can_change_on_any_beat() {
        // 120 BPM até o terceiro pulso do compasso 1; dali, 60.
        let slower = TempoChange {
            beat: 2,
            ..change(1, 60.0, 4, 4)
        };
        let changes = [change(0, 120.0, 4, 4), slower];
        let grid = grid(&map(0, &changes), 48_000 * 10, 48_000);
        assert_eq!(*grid.bars, [0, 96_000, 240_000, 432_000]);
        let frames: Vec<_> = grid.beats.iter().map(|beat| beat.frame).collect();
        assert_eq!(frames[4..9], [96_000, 120_000, 144_000, 192_000, 240_000]);
        let strong = grid.beats.iter().map(|beat| beat.strong);
        assert!(strong.enumerate().all(|(i, strong)| strong == (i % 4 == 0)));
    }

    /// Instantes calculados pelo REAPER 7.86 com `reaper_tempo.lua`, na mesma pasta.
    #[test]
    fn gradual_changes_match_reaper() {
        let reference = include_str!("../../../tests/fixtures/reaper_tempo.txt");
        let ramp = |change| TempoChange {
            gradual: true,
            ..change
        };
        let changes = [
            change(0, 100.0, 4, 4),
            ramp(change(2, 100.0, 4, 4)),
            change(10, 140.0, 4, 4),
            TempoChange {
                beat: 2,
                ..ramp(change(12, 140.0, 4, 4))
            },
            change(14, 60.0, 4, 4),
            ramp(change(15, 90.0, 6, 8)),
            change(19, 150.0, 6, 8),
        ];
        let grid = grid(&map(0, &changes), 48_000 * 60, 48_000);
        assert_eq!(reference.lines().count(), 96);
        for (line, beat) in reference.lines().zip(&grid.beats) {
            let fields: Vec<f64> = line
                .split(' ')
                .map(|field| field.parse().expect("número"))
                .collect();
            assert_eq!(beat.strong, fields[1] == 0.0, "{line}");
            let error = beat.frame as f64 - fields[2] * 48_000.0;
            assert!(error.abs() < 0.51, "{line}: {error} frames");
        }
    }

    #[test]
    fn the_first_beat_follows_the_sample_rate() {
        let map = map(44_100, &[change(0, 120.0, 4, 4)]);
        let grid = BeatGrid::new(&map, 44_100, 480_000, 48_000).expect("mapa");
        assert_eq!(grid.beats[0].frame, 48_000);
        assert_eq!(grid.beats[1].frame, 72_000);
    }

    #[test]
    fn refuses_maps_that_make_no_sense() {
        let ramp = TempoChange {
            gradual: true,
            ..change(0, 120.0, 4, 4)
        };
        let ok = change(0, 120.0, 4, 4);
        for (changes, error) in [
            (vec![], TempoError::Start),
            (vec![change(1, 120.0, 4, 4)], TempoError::Start),
            (vec![ok, change(0, 90.0, 4, 4)], TempoError::Order),
            (vec![change(0, f64::NAN, 4, 4)], TempoError::Bpm),
            (vec![change(0, 0.0, 4, 4)], TempoError::Bpm),
            (vec![change(0, 120.0, 0, 4)], TempoError::Signature),
            (vec![change(0, 120.0, 4, 3)], TempoError::Signature),
            (vec![ramp], TempoError::OpenRamp),
            (vec![TempoChange { beat: 1, ..ok }], TempoError::Start),
            (vec![ok, TempoChange { beat: 4, ..ok }], TempoError::NoBeat),
            (
                vec![
                    ok,
                    TempoChange {
                        beat: 1,
                        ..change(3, 90.0, 3, 4)
                    },
                ],
                TempoError::SignatureInsideBar,
            ),
        ] {
            let result = BeatGrid::new(&map(0, &changes), 0, 1000, 48_000);
            assert_eq!(result.err(), Some(error), "{changes:?}");
        }
        let late = BeatGrid::new(&map(1000, &[ok]), 0, 1000, 48_000);
        assert_eq!(late.err(), Some(TempoError::OutOfSong));
    }

    #[test]
    fn finds_bars_around_a_position() {
        // Compassos em 1000, 97 000 e 193 000.
        let grid = grid(&map(1000, &[change(0, 120.0, 4, 4)]), 200_000, 48_000);
        assert_eq!(grid.next_bar(0), Some(0));
        assert_eq!(grid.next_bar(1000), Some(1));
        assert_eq!(grid.next_bar(193_000), None);
        for (marker, bar) in [
            (0, 1000),
            (50_000, 1000),
            (84_900, 1000),
            (85_100, 97_000),
            (97_000, 97_000),
            (97_500, 97_000),
            (199_999, 193_000),
        ] {
            assert_eq!(grid.bar_of(marker), Some(bar), "marcação em {marker}");
        }
    }
}
