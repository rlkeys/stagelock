//! Life tone: a continuous 1 kHz tone on a dedicated output. Its silence triggers the switch to the
//! backup computer.
//!
//! It plays in any transport state, but only while the watchdog renews its permit. After a fault it
//! stays silent until rearmed: a tone that came back by itself could return the audience to a
//! stopped computer.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use super::timeline::fade_frames;

const FREQUENCY: u32 = 1000;
/// Audio that may be produced without the permit being renewed.
const PERMIT_MS: u32 = 1000;
pub const LEVEL_DB: std::ops::RangeInclusive<f32> = -60.0..=0.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LifeToneSettings {
    /// Physical output, counted from 0. Nothing else may use it.
    pub output: u16,
    /// Peak level, in dBFS.
    pub level_db: f32,
}

/// Why the tone was silenced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LifeToneFault {
    /// The watchdog stopped responding.
    Watchdog,
    /// The callback repeatedly missed its deadline.
    Overload,
    /// The engine stopped accepting commands.
    Commands,
    /// The audio output was lost.
    OutputLost,
}

impl LifeToneFault {
    fn from_code(code: u8) -> Option<Self> {
        let faults = [
            Self::Watchdog,
            Self::Overload,
            Self::Commands,
            Self::OutputLost,
        ];
        faults.into_iter().find(|fault| fault.code() == code)
    }

    fn code(self) -> u8 {
        self as u8 + 1
    }
}

/// State shared by the engine, the watchdog and the callback. It outlives any open output.
#[derive(Debug, Default)]
pub struct LifeTone {
    /// Gain (`f32`), output and whether it is on, in a single value.
    wanted: AtomicU64,
    /// Zero without a fault.
    fault: AtomicU8,
    /// Changes each time the watchdog renews it.
    permit: AtomicU64,
}

/// What the callback needs to know, read all at once.
#[derive(Clone, Copy, PartialEq)]
struct Wanted {
    gain: f32,
    output: u16,
}

impl LifeTone {
    const ENABLED: u64 = 1;

    pub fn set(&self, settings: Option<LifeToneSettings>) {
        let packed = settings.map_or(0, |settings| {
            let gain = 10_f32.powf(settings.level_db / 20.0);
            (u64::from(gain.to_bits()) << 32) | (u64::from(settings.output) << 16) | Self::ENABLED
        });
        if self.wanted().is_none() {
            // Just turned on: does not inherit an old fault.
            self.rearm();
        }
        self.wanted.store(packed, Ordering::Release);
    }

    fn wanted(&self) -> Option<Wanted> {
        let packed = self.wanted.load(Ordering::Acquire);
        (packed & Self::ENABLED != 0).then_some(Wanted {
            gain: f32::from_bits((packed >> 32) as u32),
            output: (packed >> 16) as u16,
        })
    }

    pub fn fault(&self) -> Option<LifeToneFault> {
        LifeToneFault::from_code(self.fault.load(Ordering::Acquire))
    }

    /// Silences the tone until `rearm`. Does nothing if it is off.
    pub fn trip(&self, fault: LifeToneFault) {
        if self.wanted().is_some() {
            // Keeps only the first cause.
            let _ =
                self.fault
                    .compare_exchange(0, fault.code(), Ordering::AcqRel, Ordering::Acquire);
        }
    }

    pub fn rearm(&self) {
        self.fault.store(0, Ordering::Release);
    }

    /// Called only by the watchdog, while everything is fine.
    pub fn renew(&self) {
        self.permit.fetch_add(1, Ordering::Release);
    }
}

/// Callback side. Create and drop it outside the callback.
pub struct ToneGenerator {
    tone: Arc<LifeTone>,
    /// The shortest stretch that loops seamlessly: the frequency is exact and never drifts.
    table: Box<[f32]>,
    index: usize,
    /// Output in use. Only changes in silence.
    output: u16,
    gain: f32,
    /// Largest gain change per frame.
    step: f32,
    permit: u64,
    /// Frames since the last renewal.
    permit_age: u64,
    permit_frames: u64,
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

impl ToneGenerator {
    pub fn new(tone: Arc<LifeTone>, sample_rate: u32) -> Self {
        let rate = u64::from(sample_rate.max(1));
        let period = sample_rate.max(1) / gcd(sample_rate.max(1), FREQUENCY);
        let table = (0..u64::from(period)).map(|frame| {
            let phase = frame * u64::from(FREQUENCY) % rate;
            (std::f64::consts::TAU * phase as f64 / rate as f64).sin() as f32
        });
        Self {
            table: table.collect(),
            index: 0,
            output: 0,
            gain: 0.0,
            step: 1.0 / fade_frames(sample_rate) as f32,
            permit: tone.permit.load(Ordering::Acquire),
            permit_age: 0,
            permit_frames: rate * u64::from(PERMIT_MS) / 1000,
            tone,
        }
    }

    /// Replaces the contents of the tone's output: nothing else may sound there.
    pub fn render(&mut self, out: &mut [f32], channels: usize) {
        let wanted = self.tone.wanted();
        if wanted.is_none() && self.gain == 0.0 {
            self.permit_age = 0;
            return;
        }
        self.check_permit((out.len() / channels.max(1)) as u64);
        let faulty = self.tone.fault().is_some();
        for frame in out.chunks_exact_mut(channels.max(1)) {
            if self.gain == 0.0
                && let Some(wanted) = wanted
            {
                self.output = wanted.output;
            }
            let goal = match wanted {
                Some(wanted) if !faulty && wanted.output == self.output => wanted.gain,
                _ => 0.0,
            };
            self.gain += (goal - self.gain).clamp(-self.step, self.step);
            let sample = self.table.get(self.index).copied().unwrap_or(0.0);
            self.index += 1;
            if self.index >= self.table.len() {
                self.index = 0;
            }
            // Until the output change finishes, the new one already accepts no other sound.
            if let Some(reserved) = wanted
                && let Some(out) = frame.get_mut(usize::from(reserved.output))
            {
                *out = 0.0;
            }
            if let Some(out) = frame.get_mut(usize::from(self.output)) {
                *out = sample * self.gain;
            }
        }
    }

    fn check_permit(&mut self, frames: u64) {
        let permit = self.tone.permit.load(Ordering::Acquire);
        if permit != self.permit || self.tone.fault().is_some() {
            self.permit = permit;
            self.permit_age = 0;
        }
        self.permit_age = self.permit_age.saturating_add(frames);
        if self.permit_age > self.permit_frames {
            self.tone.trip(LifeToneFault::Watchdog);
        }
    }
}

#[cfg(test)]
mod tests {
    use assert_no_alloc::assert_no_alloc;

    use super::*;

    const RATE: u32 = 48_000;
    const FADE: usize = 240;

    fn on(output: u16) -> Option<LifeToneSettings> {
        Some(LifeToneSettings {
            output,
            level_db: 0.0,
        })
    }

    fn generator(settings: Option<LifeToneSettings>, rate: u32) -> (Arc<LifeTone>, ToneGenerator) {
        let tone = Arc::new(LifeTone::default());
        tone.set(settings);
        (Arc::clone(&tone), ToneGenerator::new(tone, rate))
    }

    /// Two channels that start with sound from another source. Returns each of them.
    fn run(generator: &mut ToneGenerator, frames: usize) -> [Vec<f32>; 2] {
        let mut out = vec![0.25; frames * 2];
        assert_no_alloc(|| generator.render(&mut out, 2));
        [0, 1].map(|side| out.chunks(2).map(|frame| frame[side]).collect())
    }

    #[test]
    fn the_tone_is_exactly_1_khz_at_every_rate() {
        for rate in [44_100, 48_000, 88_200, 96_000, 176_400, 192_000] {
            let (tone, mut generator) = generator(on(0), rate);
            run(&mut generator, rate as usize / 2);
            let mut crossings = 0;
            let mut last = 0.0;
            let mut peak = 0.0_f32;
            // Irregular blocks, for 10 s.
            let mut left = rate as usize * 10;
            while left > 0 {
                tone.renew();
                let [samples, _] = run(&mut generator, left.min(997));
                left -= samples.len();
                for sample in samples {
                    crossings += u32::from(last < 0.0 && sample >= 0.0);
                    peak = peak.max(sample.abs());
                    last = sample;
                }
            }
            assert!(crossings.abs_diff(10_000) <= 1, "{rate} Hz: {crossings}");
            assert!((0.99..=1.0).contains(&peak));
            assert_eq!(tone.fault(), None);
        }
    }

    #[test]
    fn replaces_only_its_own_output_and_leaves_the_rest_alone() {
        let (tone, mut generator) = generator(on(1), RATE);
        let [other, tone_output] = run(&mut generator, 1000);
        assert_eq!(other, [0.25; 1000]);
        assert_eq!(tone_output[0], 0.0);
        assert!(tone_output[FADE..].iter().any(|sample| *sample > 0.99));

        tone.set(None);
        // One extra frame because of gain rounding.
        run(&mut generator, FADE + 1);
        let [_, released] = run(&mut generator, 100);
        assert_eq!(released, [0.25; 100]);
    }

    #[test]
    fn changes_are_smooth() {
        let (tone, mut generator) = generator(on(0), RATE);
        let mut sides = run(&mut generator, 1000);
        for settings in [on(1), None, on(0)] {
            tone.set(settings);
            for (side, more) in sides.iter_mut().zip(run(&mut generator, 1000)) {
                side.extend(more);
            }
        }
        // The tone's output, without the sound that was on it while it was free.
        let largest = sides[0][..1000 + FADE]
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        assert!(largest < 0.14, "step of {largest}");
    }

    #[test]
    fn goes_silent_without_the_watchdog_and_waits_to_be_rearmed() {
        let (tone, mut generator) = generator(on(0), RATE);
        for _ in 0..50 {
            tone.renew();
            run(&mut generator, 4800);
        }
        assert_eq!(tone.fault(), None);
        run(&mut generator, 48_000 - 4800);
        assert_eq!(tone.fault(), None);
        run(&mut generator, 4800);
        assert_eq!(tone.fault(), Some(LifeToneFault::Watchdog));
        // True silence, including no sound from other tracks.
        assert_eq!(run(&mut generator, 1000)[0], [0.0; 1000]);

        // The watchdog coming back is not enough.
        tone.renew();
        assert_eq!(run(&mut generator, 1000)[0], [0.0; 1000]);
        tone.rearm();
        assert_ne!(run(&mut generator, 1000)[0], [0.0; 1000]);
        assert_eq!(tone.fault(), None);
    }

    #[test]
    fn keeps_the_first_fault_and_forgets_it_when_turned_on_again() {
        let tone = LifeTone::default();
        tone.trip(LifeToneFault::Overload);
        assert_eq!(tone.fault(), None, "off");
        tone.set(on(0));
        tone.trip(LifeToneFault::Commands);
        tone.trip(LifeToneFault::OutputLost);
        assert_eq!(tone.fault(), Some(LifeToneFault::Commands));
        tone.set(on(1));
        assert_eq!(tone.fault(), Some(LifeToneFault::Commands));
        tone.set(None);
        tone.set(on(1));
        assert_eq!(tone.fault(), None);
    }
}
