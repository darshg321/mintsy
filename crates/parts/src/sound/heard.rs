//! What a microphone hears: a tone or a sound file, at a loudness set from outside.
use super::wav;
use board::{Ns, Setting};
use serde_json::{Value, json};
use std::f64::consts::{SQRT_2, TAU};
use std::path::Path;

/// 0 dB SPL (IEC 61672-1).
const QUIET_PASCAL: f64 = 20e-6;
/// Loudness of a full scale sine in a file unless told otherwise: the 1 Pa that sensitivities are measured at.
const FILE_DECIBELS: f64 = 94.0;

pub(super) struct Heard {
    /// Loudness of the tone, or of a full scale sine in the file. 0 is silence.
    decibels: f64,
    tone_hz: f64,
    file: Option<Recording>,
    /// Sound pressure of the peaks.
    peak: f64,
}

struct Recording {
    name: String,
    rate: u32,
    samples: Vec<f32>,
    /// `None` until the microphone asks for the first sample.
    start: Option<Ns>,
}

impl Default for Heard {
    fn default() -> Self {
        Self { decibels: 0.0, tone_hz: 1_000.0, file: None, peak: 0.0 }
    }
}

impl Heard {
    /// Sound pressure in pascal at a time.
    pub fn pascal(&mut self, now: Ns) -> f64 {
        if self.peak == 0.0 {
            return 0.0;
        }
        let Some(file) = &mut self.file else {
            // whole seconds apart, so that the phase stays exact after hours
            let turns = (now / 1_000_000_000) as f64 * self.tone_hz % 1.0 + (now % 1_000_000_000) as f64 * 1e-9 * self.tone_hz;
            return self.peak * (turns * TAU).sin();
        };
        let start = *file.start.get_or_insert(now);
        let at = now.saturating_sub(start) as f64 * 1e-9 * f64::from(file.rate);
        let sample = |index: usize| f64::from(file.samples.get(index).copied().unwrap_or(0.0));
        let (index, share) = (at as usize, at.fract());
        self.peak * (sample(index) * (1.0 - share) + sample(index + 1) * share)
    }
    /// The settings `sound_db`, `tone_hz` and `sound_file`. `None` for any other key.
    pub fn set(&mut self, key: &str, value: &Value) -> Option<Result<(), String>> {
        let number = |low: f64, high: f64| {
            let number = value.as_f64().filter(|n| (low..=high).contains(n));
            number.ok_or_else(|| format!("{key} must be a number from {low} to {high}"))
        };
        let result = match key {
            "sound_db" => number(0.0, 160.0).map(|db| self.decibels = db),
            "tone_hz" => number(1.0, 100_000.0).map(|hz| (self.tone_hz, self.file) = (hz, None)),
            "sound_file" => match value.as_str() {
                Some(name) if !name.is_empty() => self.open(name),
                Some(_) => {
                    self.file = None;
                    Ok(())
                }
                None => Err("sound_file must be the path of a WAV file, or empty for the tone".into()),
            },
            _ => return None,
        };
        self.peak = if self.decibels > 0.0 { QUIET_PASCAL * super::from_decibels(self.decibels) * SQRT_2 } else { 0.0 };
        Some(result)
    }
    fn open(&mut self, name: &str) -> Result<(), String> {
        let (rate, samples) = wav::read(Path::new(name))?;
        self.file = Some(Recording { name: name.into(), rate, samples, start: None });
        if self.decibels == 0.0 {
            self.decibels = FILE_DECIBELS;
        }
        Ok(())
    }
    pub fn settings() -> Vec<Setting> {
        vec![
            Setting::number("sound_db", "Loudness", [0.0, 130.0], 1.0, "dB"),
            Setting::number("tone_hz", "Tone", [20.0, 20_000.0], 1.0, "Hz"),
        ]
    }
    pub fn describe(&self) -> Value {
        let file = self.file.as_ref().map_or("", |file| file.name.as_str());
        json!({ "sound_db": self.decibels, "tone_hz": self.tone_hz, "sound_file": file })
    }
}

/// Noise with a nearly normal distribution and an rms value of 1, the same in every run.
pub(super) struct Noise(u64);

impl Noise {
    pub fn new(name: &str) -> Self {
        // FNV-1a, so that two microphones do not hiss alike
        Self(name.bytes().fold(0xCBF2_9CE4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3)) | 1)
    }
    /// The sum of four evenly distributed numbers, each with a variance of 1/12.
    pub fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        let sum: f64 = (0..4).map(|part| f64::from((self.0 >> (16 * part)) as u16) / 65_536.0 - 0.5).sum();
        sum * 3_f64.sqrt()
    }
}
