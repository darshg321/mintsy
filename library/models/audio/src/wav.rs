//! Sound files, for microphones to hear and speakers to write.
use board::host::fs;
use std::path::Path;

/// Reads a WAV file into one channel, 1.0 = full scale. Returns the samples per second and the samples.
pub fn read(path: &Path) -> Result<(u32, Vec<f32>), String> {
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    parse(&bytes).map_err(|why| format!("{}: {why}", path.display()))
}

/// Plain numbers or floating point, any number of channels, which are averaged.
fn parse(bytes: &[u8]) -> Result<(u32, Vec<f32>), &'static str> {
    if bytes.get(..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WAVE") {
        return Err("not a WAV file");
    }
    let word = |at: usize| bytes.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    let long = |at: usize| u32::from(word(at)) | u32::from(word(at + 2)) << 16;
    let mut format = None;
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let (name, length, body) = (&bytes[at..at + 4], long(at + 4) as usize, at + 8);
        if name == b"fmt " {
            // the extensible format has the real one at the beginning of its GUID
            let tag = if word(body) == 0xFFFE { word(body + 24) } else { word(body) };
            format = Some((tag, usize::from(word(body + 2)), long(body + 4), word(body + 14)));
        } else if name == b"data" {
            let (tag, channels, rate, bits) = format.ok_or("no format before the data")?;
            let size = usize::from(bits / 8);
            let sample: fn(&[u8]) -> f32 = match (tag, bits) {
                (1, 8) => |b| f32::from(b[0]) / 128.0 - 1.0,
                (1, 16) => |b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0,
                (1, 24) => |b| (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
                (1, 32) => |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
                (3, 32) => |b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                _ => return Err("its samples are compressed or of an unusual size; 16 bit PCM works"),
            };
            if channels == 0 || rate == 0 {
                return Err("a file without channels or sample rate");
            }
            // a file that is still being written has an impossible length here
            let data = &bytes[body..body.saturating_add(length).min(bytes.len())];
            let mean = |frame: &[u8]| frame.chunks_exact(size).map(sample).sum::<f32>() / channels as f32;
            return Ok((rate, data.chunks_exact(size * channels).map(mean).collect()));
        }
        at = body.saturating_add(length).saturating_add(length & 1);
    }
    Err("no sound in it")
}

/// A WAV file with one channel of 16 bits. 1.0 = full scale; louder samples are clipped.
pub fn write(rate: u32, samples: &[f32]) -> Vec<u8> {
    let length = samples.len() as u32 * 2;
    let mut bytes = Vec::with_capacity(44 + samples.len() * 2);
    bytes.extend(b"RIFF");
    bytes.extend((36 + length).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16_u32.to_le_bytes());
    bytes.extend([1, 0, 1, 0]); // PCM, one channel
    bytes.extend(rate.to_le_bytes());
    bytes.extend((rate * 2).to_le_bytes());
    bytes.extend([2, 0, 16, 0]);
    bytes.extend(b"data");
    bytes.extend(length.to_le_bytes());
    bytes.extend(samples.iter().flat_map(|sample| ((sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16).to_le_bytes()));
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_written_is_read() {
        let samples: Vec<f32> = (0..100).map(|n| (n as f32 / 10.0).sin() * 0.7).collect();
        let (rate, back) = parse(&write(22_050, &samples)).expect("a file");
        assert_eq!((rate, back.len()), (22_050, 100));
        assert!(samples.iter().zip(&back).all(|(a, b)| (a - b).abs() < 1e-4));
    }

    #[test]
    fn channels_are_averaged_and_odd_files_refused() {
        // the header written by hand after the RIFF specification: 24 bit, stereo, with another chunk before the data
        let mut file =
            b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0\x80\xBB\0\0\0\x65\x04\0\x06\0\x18\0LIST\x03\0\0\0abc\0".to_vec();
        file.extend(b"data\x06\0\0\0\0\0\x40\0\0\xE0"); // +0.5 and -0.25
        assert_eq!(parse(&file), Ok((48_000, vec![0.125])));
        file[20] = 2; // ADPCM
        assert!(parse(&file).is_err());
        for cut in 0..file.len() {
            let _ = parse(&file[..cut]);
        }
    }
}
