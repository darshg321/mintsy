//! The flight controller's side of the plug-in protocols, written from the Betaflight sources named at each
//! item and sharing nothing with the models it tests.
#![allow(dead_code)] // every test file uses its own share
use board::{Ns, Wave};

// ---- DShot -------------------------------------------------------------------------------------------------
/// `prepareDshotPacket` plus the pulse widths of a timer-driven output.
pub fn frame_wave(start: Ns, value: u16, telemetry: bool, kbaud: u32, bidirectional: bool) -> Wave {
    let packet = value << 1 | u16::from(telemetry);
    let mut sum = 0;
    let mut rest = packet;
    for _ in 0..3 {
        sum ^= rest;
        rest >>= 4;
    }
    let sum = if bidirectional { !sum } else { sum } & 0xF;
    let word = packet << 4 | sum;
    let bit = 1e6 / f64::from(kbaud);
    let mut edges = Vec::new();
    for n in 0..16 {
        let begin = f64::from(n) * bit;
        let high = if word & 0x8000 >> n != 0 { 0.75 } else { 0.375 };
        edges.push((begin as u32, !bidirectional));
        edges.push(((begin + high * bit) as u32, bidirectional));
    }
    Wave { start, length: (16.0 * bit) as Ns, idle_high: bidirectional, edges }
}
/// `bbOutputDataSet`: three steps per bit, high for one or two of them, and an idle 17th symbol.
pub fn bitbang_wave(start: Ns, value: u16, kbaud: u32) -> Wave {
    let mut wave = frame_wave(start, value, value < 48 && value > 0, kbaud, true);
    let step = 1e6 / f64::from(kbaud) / 3.0;
    let bits: Vec<bool> = wave.edges.chunks(2).map(|c| f64::from(c[1].0 - c[0].0) > 1.5 * step).collect();
    let edge = |n: usize| (n as f64 * step).round() as u32;
    wave.edges = bits
        .iter()
        .enumerate()
        .flat_map(|(n, one)| [(edge(3 * n), false), (edge(3 * n + if *one { 2 } else { 1 }), true)])
        .collect();
    wave.length = Ns::from(edge(51));
    wave
}

const GCR: [Option<u32>; 32] = {
    let mut table = [None; 32];
    let codes = [0x19, 0x1B, 0x12, 0x13, 0x1D, 0x15, 0x16, 0x17, 0x1A, 0x09, 0x0A, 0x0B, 0x1E, 0x0D, 0x0E, 0x0F];
    let mut n = 0;
    while n < 16 {
        table[codes[n]] = Some(n as u32);
        n += 1;
    }
    table
};

/// `decode_bb` and `decode_bb_value` in `drivers/dshot_bitbang_decode.c`: 140 samples at three times the bit
/// rate, run lengths into bits, undo GCR, verify the checksum. Returns the 12 bit value.
pub fn decode_samples(level: impl Fn(usize) -> bool) -> Option<u16> {
    const SAMPLES: usize = 140;
    let start = (0..SAMPLES).find(|n| !level(*n))?;
    let (mut value, mut bits) = (0_u32, 0);
    let (mut run_start, mut current) = (start, false);
    for n in start..SAMPLES.min(start + 23 * 3) {
        if level(n) != current {
            let run = ((n - run_start + 1) / 3).max(1) as u32;
            value = value << run | 1 << (run - 1);
            bits += run;
            (run_start, current) = (n, !current);
        }
    }
    if bits < 18 {
        return None;
    }
    let missing = 21_u32.checked_sub(bits)?;
    if missing > 0 {
        value = value << missing | 1 << (missing - 1);
    }
    let mut word = 0;
    for n in 0..4 {
        word = word << 4 | GCR[(value >> (15 - 5 * n) & 0x1F) as usize]?;
    }
    let mut sum = word ^ word >> 8;
    sum ^= sum >> 4;
    (sum & 0xF == 0xF).then_some((word >> 4) as u16)
}
pub fn sample_step(frame_kbaud: u32) -> f64 {
    1e6 / (f64::from(frame_kbaud) * 1.25 * 3.0)
}
pub fn receive(wave: &Wave, from: Ns, frame_kbaud: u32) -> Option<u16> {
    decode_samples(|n| wave.level_at(from + (n as f64 * sample_step(frame_kbaud)) as Ns))
}
/// `dshot_decode_eRPM_telemetry_value`: electrical rpm.
pub fn erpm(value: u16) -> u32 {
    if value == 0x0FFF {
        return 0;
    }
    let period = u32::from(value & 0x1FF) << (value >> 9);
    (600_000 + period / 2) / period * 100
}

// ---- CRSF --------------------------------------------------------------------------------------------------
/// CRC-8 DVB-S2, bit by bit from the polynomial x^8 + x^7 + x^6 + x^4 + x^2 + 1.
pub fn crc8_dvb_s2(data: &[u8]) -> u8 {
    let mut crc = 0_u16;
    for byte in data {
        crc ^= u16::from(*byte);
        for _ in 0..8 {
            crc <<= 1;
            if crc & 0x100 != 0 {
                crc ^= 0x1D5;
            }
        }
    }
    crc as u8
}
pub fn crsf_frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let body: Vec<u8> = [&[kind], payload].concat();
    let mut frame = vec![0xC8, body.len() as u8 + 1];
    frame.extend(&body);
    frame.push(crc8_dvb_s2(&body));
    frame
}
/// Split a byte stream into (type, payload); panics on a bad checksum.
pub fn crsf_frames(mut bytes: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut frames = Vec::new();
    while let Some(start) = bytes.iter().position(|b| *b == 0xC8) {
        bytes = &bytes[start..];
        let Some(length) = bytes.get(1).map(|l| usize::from(*l)) else { break };
        if bytes.len() < length + 2 {
            break;
        }
        let (body, sum) = (&bytes[2..=length], bytes[length + 1]);
        assert_eq!(crc8_dvb_s2(body), sum, "CRC of {body:02X?}");
        frames.push((body[0], body[1..].to_vec()));
        bytes = &bytes[length + 2..];
    }
    frames
}
/// `crsfPayloadRcChannelsPacked_s` (little-endian bit field of 11 bit channels) and
/// `crsfReadRawRC`: ticks to microseconds.
pub fn crsf_channels(payload: &[u8]) -> Vec<f64> {
    let mut wide = [0; 32];
    wide[..22].copy_from_slice(payload);
    let low = u128::from_le_bytes(wide[..16].try_into().expect("16 bytes"));
    let high = u128::from_le_bytes(wide[16..].try_into().expect("16 bytes"));
    let bits = |at: u32| {
        let value = if at < 128 { low >> at | high.checked_shl(128 - at).unwrap_or(0) } else { high >> (at - 128) };
        (value & 0x7FF) as f64
    };
    (0..16).map(|n| 0.62477120195241 * bits(n * 11) + 880.53935).collect()
}

// ---- UBX ---------------------------------------------------------------------------------------------------
pub fn ubx(class: u8, id: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![0xB5, 0x62, class, id, payload.len() as u8, (payload.len() >> 8) as u8];
    frame.extend(payload);
    let (mut a, mut b) = (0_u32, 0_u32);
    for byte in &frame[2..] {
        a += u32::from(*byte);
        b += a;
    }
    frame.extend([a as u8, b as u8]);
    frame
}
/// UBX frames in a stream as (class, id, payload), anything else skipped; panics on a bad checksum.
pub fn ubx_frames(mut bytes: &[u8]) -> Vec<(u8, u8, Vec<u8>)> {
    let mut frames = Vec::new();
    while let Some(start) = bytes.windows(2).position(|w| w == [0xB5, 0x62]) {
        bytes = &bytes[start..];
        let Some(length) = bytes.get(4..6).map(|l| usize::from(l[0]) | usize::from(l[1]) << 8) else { break };
        let Some(frame) = bytes.get(..length + 8) else { break };
        assert_eq!(frame, ubx(frame[2], frame[3], &frame[6..length + 6]), "checksum");
        frames.push((frame[2], frame[3], frame[6..length + 6].to_vec()));
        bytes = &bytes[length + 8..];
    }
    frames
}
/// `ubloxValSet`: keys with their values in the RAM layer.
pub fn valset(values: &[(u32, &[u8])]) -> Vec<u8> {
    let mut payload = vec![0, 1, 0, 0];
    for (key, value) in values {
        payload.extend(key.to_le_bytes());
        payload.extend(*value);
    }
    ubx(0x06, 0x8A, &payload)
}

// ---- Tramp -------------------------------------------------------------------------------------------------
/// `trampSendU16`.
pub fn tramp(command: u8, parameter: u16) -> [u8; 16] {
    let mut frame = [0; 16];
    frame[0] = 0x0F;
    frame[1] = command;
    frame[2] = parameter as u8;
    frame[3] = (parameter >> 8) as u8;
    frame[14] = frame[1..14].iter().fold(0, |sum, b| sum.wrapping_add(*b));
    frame
}
