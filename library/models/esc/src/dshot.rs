//! `DShot` on the wire, as an ESC sees it: frames in, eRPM telemetry out.
//!
//! Frame: 16 pulses, one bit each, a long pulse is a one: 11 bit value, telemetry request, 4 bit checksum.
//! Bidirectional `DShot` inverts the line (idle high) and the checksum, and the ESC answers on the same wire
//! 30 us later at 5/4 of the bit rate: 12 bit value + checksum, GCR coded to 20 bits, a one being an edge.
use board::{Ns, Wave};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Frame {
    /// 0 = stop, 1..=47 = command, 48..=2047 = throttle.
    pub value: u16,
    pub telemetry: bool,
    pub kbaud: u32,
    pub bidirectional: bool,
    /// When the last bit is over.
    pub end: Ns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameError {
    /// Not 16 pulses at a `DShot` rate.
    Shape,
    Checksum,
}

/// ESCs measure the bit time and accept a fair amount of deviation.
const RATES_KBAUD: [u32; 4] = [150, 300, 600, 1200];

pub(crate) fn decode(wave: &Wave) -> Result<Frame, FrameError> {
    let mut pulses = [(0_u32, 0_u32); 16];
    let mut count = 0;
    let mut active = false;
    let end = u32::try_from(wave.length).unwrap_or(u32::MAX);
    for (at, level) in wave.edges.iter().copied().chain([(end, wave.idle_high)]) {
        let now_active = level != wave.idle_high;
        if now_active && !active {
            *pulses.get_mut(count).ok_or(FrameError::Shape)? = (at, 0);
        } else if active && !now_active {
            pulses[count].1 = at - pulses[count].0;
            count += 1;
        }
        active = now_active;
    }
    if count != 16 {
        return Err(FrameError::Shape);
    }
    let period = f64::from(pulses[15].0 - pulses[0].0) / 15.0;
    let kbaud = 1e6 / period.max(1.0);
    let rate = RATES_KBAUD.into_iter().find(|r| (kbaud / f64::from(*r) - 1.0).abs() < 0.15).ok_or(FrameError::Shape)?;
    let bits = pulses.iter().fold(0_u16, |bits, (_, width)| bits << 1 | u16::from(f64::from(*width) > period / 2.0));
    let bidirectional = wave.idle_high;
    let sum = checksum(bits >> 4) ^ if bidirectional { 0xF } else { 0 };
    if bits & 0xF != sum {
        return Err(FrameError::Checksum);
    }
    Ok(Frame {
        value: bits >> 5,
        telemetry: bits >> 4 & 1 == 1,
        kbaud: rate,
        bidirectional,
        end: wave.start + Ns::from(pulses[0].0) + (period * 16.0) as Ns,
    })
}

/// Exclusive or of the three nibbles.
fn checksum(value: u16) -> u16 {
    (value ^ value >> 4 ^ value >> 8) & 0xF
}

/// Telemetry value for a commutation period: 3 bit exponent, 9 bit mantissa, normalised so that nothing is lost.
pub(crate) fn encode_period(period_us: f64) -> u16 {
    if period_us >= 65408.0 {
        return 0xFFF; // too slow to express: standing still
    }
    let (mut mantissa, mut exponent) = (period_us.max(1.0) as u32, 0);
    while mantissa > 0x1FF {
        mantissa >>= 1;
        exponent += 1;
    }
    (exponent << 9 | mantissa) as u16
}

/// Extended telemetry: a type whose lowest bit is zero cannot be a normalised period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Extended {
    Celsius = 0x2,
    QuarterVolts = 0x4,
    Amps = 0x6,
    State = 0xE,
}
pub(crate) fn encode_extended(kind: Extended, value: u8) -> u16 {
    (kind as u16) << 8 | u16::from(value)
}

/// 4 bits to 5 with at most two zeros in a row, so that the receiver never loses the clock.
const GCR: [u32; 16] = [0x19, 0x1B, 0x12, 0x13, 0x1D, 0x15, 0x16, 0x17, 0x1A, 0x09, 0x0A, 0x0B, 0x1E, 0x0D, 0x0E, 0x0F];

/// The reply to a bidirectional frame.
pub(crate) fn telemetry_wave(value: u16, start: Ns, frame_kbaud: u32) -> Wave {
    let word = value << 4 | (checksum(value) ^ 0xF);
    let gcr = (0..4).fold(0, |gcr, n| gcr << 5 | GCR[usize::from(word >> (12 - 4 * n) & 0xF)]);
    let bit_ns = 1e6 / (f64::from(frame_kbaud) * 1.25);
    // the start bit pulls the idle-high line low, then every one is an edge
    let mut edges = vec![(0, false)];
    let mut level = false;
    for bit in 0..20 {
        if gcr >> (19 - bit) & 1 == 1 {
            level = !level;
            edges.push(((f64::from(bit + 1) * bit_ns).round() as u32, level));
        }
    }
    Wave { start, length: (21.0 * bit_ns).round() as Ns, idle_high: true, edges }
}

#[cfg(test)]
#[path = "../../../../crates/parts/tests/common/betaflight.rs"]
mod betaflight;

#[cfg(test)]
mod tests {
    use super::betaflight::{frame_wave, receive};
    use super::*;

    #[test]
    fn frames_survive_the_wire() {
        for kbaud in [150, 300, 600] {
            for bidirectional in [false, true] {
                for value in [0, 1, 47, 48, 1000, 1046, 2047] {
                    let wave = frame_wave(5_000, value, value % 2 == 1, kbaud, bidirectional);
                    let frame = decode(&wave).expect("valid frame");
                    assert_eq!((frame.value, frame.telemetry), (value, value % 2 == 1));
                    assert_eq!((frame.kbaud, frame.bidirectional), (kbaud, bidirectional));
                }
            }
        }
    }

    #[test]
    fn broken_frames_are_refused() {
        let mut wave = frame_wave(0, 1046, false, 600, true);
        wave.idle_high = false; // a normal ESC input on an inverted signal
        for edge in &mut wave.edges {
            edge.1 = !edge.1;
        }
        assert_eq!(decode(&wave), Err(FrameError::Checksum));
        let mut wave = frame_wave(0, 1046, false, 600, false);
        wave.edges.truncate(20);
        assert_eq!(decode(&wave), Err(FrameError::Shape));
        assert_eq!(decode(&frame_wave(0, 1046, false, 450, false)), Err(FrameError::Shape));
    }

    #[test]
    fn telemetry_reads_back_in_the_flight_controller() {
        for kbaud in [300, 600] {
            for value in [encode_period(100_000.0), encode_period(1234.0), encode_period(61.0), encode_period(20000.0)] {
                let wave = telemetry_wave(value, 30_000, kbaud);
                assert_eq!(receive(&wave, 24_000, kbaud), Some(value), "{value:03X} at {kbaud}");
            }
        }
        for value in 0..0xFFF {
            assert_eq!(receive(&telemetry_wave(value, 30_000, 600), 24_000, 600), Some(value));
        }
    }

    #[test]
    fn periods_keep_nine_bits() {
        assert_eq!(encode_period(1e9), 0xFFF);
        for period in [1.0, 300.0, 511.0, 512.0, 5000.0, 60000.0_f64] {
            let value = encode_period(period);
            let back = f64::from(u32::from(value & 0x1FF) << (value >> 9));
            assert!((back - period).abs() / period < 0.004, "{period} became {back}");
            assert!(value >> 9 == 0 || value & 0x100 != 0);
        }
    }
}
