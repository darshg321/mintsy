//! From the one-bit stream of a microphone to samples, as the PDM converter of I2S0 does (TRM 28.10.1.2). Owner: espio.
use std::sync::LazyLock;

/// Bytes the filter looks back: 190 bits, rounded up.
pub(crate) const WINDOW: usize = 24;

/// A third-order comb filter over 64 bits: three moving averages after one another. The weights are summed up in advance
/// for every byte at every place in the window, so a sample is a sum of 24 table entries. All ones give full scale.
static TABLE: LazyLock<Vec<[i32; 256]>> = LazyLock::new(|| {
    let mut weights = vec![1.0_f64];
    for _ in 0..3 {
        let mut next = vec![0.0; weights.len() + 63];
        for (at, weight) in weights.iter().enumerate() {
            next[at..at + 64].iter_mut().for_each(|sum| *sum += weight / 64.0);
        }
        weights = next;
    }
    weights.resize(WINDOW * 8, 0.0);
    let entry = |byte: &[f64; 8], value: usize| -> i32 {
        let signed = byte.iter().enumerate().map(|(bit, weight)| if value >> (7 - bit) & 1 != 0 { *weight } else { -weight });
        (signed.sum::<f64>() * f64::from(i32::MAX)) as i32
    };
    weights.as_chunks::<8>().0.iter().map(|byte| std::array::from_fn(|value| entry(byte, value))).collect()
});

/// The next sample from 64 or 128 new bits, most significant first. `window` keeps the bits before them.
pub(crate) fn sample(window: &mut [u8; WINDOW], bits: &[u8]) -> i32 {
    let mut sum = 0_i64;
    for piece in bits.as_chunks::<8>().0 {
        window.copy_within(8.., 0);
        window[WINDOW - 8..].copy_from_slice(piece);
        sum += TABLE.iter().zip(window.iter()).map(|(table, byte)| i64::from(table[usize::from(*byte)])).sum::<i64>();
    }
    (sum / (bits.len() as i64 / 8).max(1)) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sine of 1 kHz, half of full scale, through a second-order modulator and back at 16 kHz.
    #[test]
    fn a_tone_survives_the_conversion() {
        let (rate, tone, level) = (16_000.0, 1_000.0, 0.5);
        let (mut first, mut second, mut window) = (0.0, 0.0, [0x55; WINDOW]);
        let mut samples = Vec::new();
        for n in 0..320 {
            let mut bits = [0_u8; 8];
            for bit in 0..64 {
                let time = (f64::from(n) + f64::from(bit) / 64.0) / rate;
                let input = level * (std::f64::consts::TAU * tone * time).sin();
                let out = if second >= 0.0 { 1.0 } else { -1.0 };
                first += input - out;
                second += first - out;
                bits[bit as usize / 8] |= u8::from(out > 0.0) << (7 - bit % 8);
            }
            samples.push(f64::from(sample(&mut window, &bits)) / f64::from(i32::MAX));
        }
        // amplitude and what is left without the tone, over whole periods
        let samples = &samples[160..];
        let turn = |n: usize| std::f64::consts::TAU * tone * n as f64 / rate;
        let part = |f: fn(f64) -> f64| samples.iter().enumerate().map(|(n, s)| s * f(turn(n))).sum::<f64>() / 80.0;
        let (sine, cosine) = (part(f64::sin), part(f64::cos));
        let amplitude = sine.hypot(cosine);
        assert!((amplitude - level).abs() < 0.03, "{amplitude}");
        let rest = samples.iter().enumerate().map(|(n, s)| s - sine * turn(n).sin() - cosine * turn(n).cos());
        let noise = (rest.map(|r| r * r).sum::<f64>() / samples.len() as f64).sqrt();
        assert!(noise < 0.003, "{noise}");
    }

    #[test]
    fn full_scale_and_silence() {
        let mut window = [0xFF; WINDOW];
        assert!(sample(&mut window, &[0xFF; 16]) > i32::MAX - 1000);
        let mut window = [0x55; WINDOW];
        assert!(sample(&mut window, &[0x55; 8]).abs() < i32::MAX / 1000);
    }
}
