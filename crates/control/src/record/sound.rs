//! What a speaker plays, as a WAV file.
use board::Fabric;
use serde_json::{Value, json};
use std::path::Path;

pub struct Microphone {
    part: String,
    rate: u32,
    samples: Vec<f32>,
}

impl Microphone {
    pub fn new(part: &str) -> Self {
        Self { part: part.to_owned(), rate: 0, samples: Vec::new() }
    }
    pub fn look(&mut self, board: &mut Fabric) {
        for sound in board.take_sound(&self.part) {
            self.rate = sound.rate;
            self.samples.extend(sound.volts.iter());
        }
    }

    /// What was heard in figures, and the recording as a WAV file.
    pub fn finish(self, file: Option<&Path>) -> Result<(Value, Vec<u8>), String> {
        let count = self.samples.len().max(1) as f32;
        let mean = self.samples.iter().sum::<f32>() / count;
        let peak = self.samples.iter().map(|v| (v - mean).abs()).fold(0.0, f32::max);
        let effective = (self.samples.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / count).sqrt();
        // crossings of the middle from below, for a tone
        let rises = self.samples.windows(2).filter(|pair| pair[0] < mean && pair[1] >= mean).count();
        let seconds = f64::from(count) / f64::from(self.rate.max(1));
        let hertz = (effective > 1e-4 && self.rate > 0).then(|| (rises as f64 / seconds).round());
        let mut result = json!({
            "part": self.part, "samples_per_second": self.rate, "samples": self.samples.len(), "peak_volts": peak,
            "effective_volts": effective, "rises_per_second": hertz,
        });
        let recording = wav(self.rate.max(1), &self.samples, mean, peak);
        if let Some(path) = file {
            host::fs::write(path, &recording).map_err(|e| format!("{}: {e}", path.display()))?;
            result["file"] = json!(path);
        }
        Ok((result, recording))
    }
}

/// 16 bits, one channel, as loud as possible. RIFF, "Multimedia Programming Interface and Data Specifications 1.0".
fn wav(rate: u32, samples: &[f32], mean: f32, peak: f32) -> Vec<u8> {
    let length = samples.len() as u32 * 2;
    let mut file = Vec::with_capacity(44 + length as usize);
    file.extend(b"RIFF");
    file.extend((36 + length).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16_u32.to_le_bytes());
    for word in [1_u16, 1] {
        file.extend(word.to_le_bytes()); // PCM, one channel
    }
    file.extend(rate.to_le_bytes());
    file.extend((rate * 2).to_le_bytes());
    for word in [2_u16, 16] {
        file.extend(word.to_le_bytes()); // bytes per sample, bits
    }
    file.extend(b"data");
    file.extend(length.to_le_bytes());
    let scale = if peak > 0.0 { 32_000.0 / peak } else { 0.0 };
    file.extend(samples.iter().flat_map(|v| (((v - mean) * scale) as i16).to_le_bytes()));
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_is_measured_and_written() {
        let samples = (0..8000).map(|n| 1.5 + 0.2 * (std::f32::consts::TAU * 440.0 * n as f32 / 8000.0).sin()).collect();
        let path = std::env::temp_dir().join(format!("boardsim-tone-{}.wav", std::process::id()));
        let (result, recording) = Microphone { part: "LS1".into(), rate: 8000, samples }.finish(Some(&path)).unwrap();
        let file = std::fs::read(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(recording, file);
        assert!((439.0..=441.0).contains(&result["rises_per_second"].as_f64().unwrap()), "{result}");
        assert!((result["effective_volts"].as_f64().unwrap() - 0.2 / 2_f64.sqrt()).abs() < 1e-3, "{result}");
        assert_eq!((&file[..4], file.len()), (&b"RIFF"[..], 44 + 16_000));
        assert_eq!(u32::from_le_bytes(file[24..28].try_into().unwrap()), 8000);
    }
}
