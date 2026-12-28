//! Pictures in a schematic: a logo, a photo of a graph.
use super::ink::point;
use super::short;
use crate::sexpr::Node;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// Points per inch of a picture that does not say it.
const USUAL: f64 = 300.0;
/// The first format that knew what a picture says about its own size.
const KNOWS_SIZE: u32 = 20_230_121;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Picture {
    /// Its middle.
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// The file itself, mostly PNG, in base64.
    pub data: String,
}

impl Picture {
    pub(super) fn of(node: Node, version: u32) -> Result<Self> {
        let at = node.child("at").and_then(point).context("it has no place")?;
        let scale = node.child("scale").and_then(|scale| scale.number(0)).filter(|scale| *scale > 0.0).unwrap_or(1.0);
        let data: String = node.child("data").into_iter().flat_map(Node::args).filter_map(Node::as_atom).collect();
        let (width, height, density) = size(&decode(&data)?)?;
        let density = if version <= KNOWS_SIZE { USUAL } else { density.unwrap_or(USUAL) };
        let step = 25.4 / density * scale;
        Ok(Self {
            x: short(at.x),
            y: short(at.y),
            width: short(f64::from(width) * step),
            height: short(f64::from(height) * step),
            data,
        })
    }

    /// The file.
    pub fn bytes(&self) -> Vec<u8> {
        decode(&self.data).unwrap_or_default()
    }
}

fn decode(text: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut count) = (0_u32, 0);
    for letter in text.bytes() {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            _ if letter.is_ascii_whitespace() => continue,
            _ => bail!("its data is damaged"),
        };
        bits = bits << 6 | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    Ok(bytes)
}

/// Width and height in points, and how many of them make an inch.
fn size(file: &[u8]) -> Result<(u32, u32, Option<f64>)> {
    let long = |at: usize| Some(u32::from_be_bytes(file.get(at..at + 4)?.try_into().ok()?));
    let word = |at: usize| Some(u32::from(u16::from_be_bytes(file.get(at..at + 2)?.try_into().ok()?)));
    let cut = "its data is cut off";
    if file.starts_with(b"\x89PNG") {
        let (width, height) = long(16).zip(long(20)).context(cut)?;
        let mut at = 8;
        while let Some(length) = long(at) {
            match file.get(at + 4..at + 8) {
                Some(b"pHYs") if file.get(at + 16) == Some(&1) => {
                    // per metre; KiCad counts whole points per inch
                    let density = long(at + 8).map(|per_metre| (f64::from(per_metre) * 0.0254).round());
                    return Ok((width, height, density.filter(|density| *density > 0.0)));
                }
                Some(b"IDAT") | None => break,
                _ => at = at.saturating_add(length as usize).saturating_add(12),
            }
        }
        return Ok((width, height, None));
    }
    if file.starts_with(&[0xFF, 0xD8]) {
        let (mut at, mut density) = (2, None);
        while let Some((marker, length)) = word(at).zip(word(at + 2)) {
            match marker {
                0xFFE0 if file.get(at + 4..at + 8) == Some(b"JFIF") => {
                    let unit = file.get(at + 11).copied().unwrap_or(0);
                    let per_inch = if unit == 2 { 2.54 } else { 1.0 };
                    density =
                        word(at + 12).filter(|density| unit > 0 && *density > 0).map(|density| f64::from(density) * per_inch);
                }
                0xFFC0..=0xFFC2 => {
                    let (height, width) = word(at + 5).zip(word(at + 7)).context(cut)?;
                    return Ok((width, height, density));
                }
                _ => {}
            }
            at += 2 + length as usize;
        }
        bail!("{cut}");
    }
    if file.starts_with(b"BM") {
        let small = |at: usize| Some(u32::from_le_bytes(file.get(at..at + 4)?.try_into().ok()?));
        let (width, height) = small(18).zip(small(22)).context(cut)?;
        return Ok((width, height.cast_signed().unsigned_abs(), None));
    }
    bail!("its kind is not known (it is neither PNG nor JPEG nor BMP)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_says_how_large_it_is() {
        assert_eq!(decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode("aGVs\nbG8h").unwrap(), b"hello!");
        assert!(decode("a*b").is_err());
        let chunk = |name: &[u8; 4], data: &[u8]| {
            let length = u32::try_from(data.len()).unwrap().to_be_bytes();
            [&length[..], name, data, &[0; 4]].concat()
        };
        let header = [&640_u32.to_be_bytes()[..], &480_u32.to_be_bytes(), &[8, 2, 0, 0, 0]].concat();
        let density = [&3780_u32.to_be_bytes()[..], &3780_u32.to_be_bytes(), &[1]].concat();
        let png = [&b"\x89PNG\r\n\x1a\n"[..], &chunk(b"IHDR", &header), &chunk(b"pHYs", &density), &chunk(b"IDAT", &[])].concat();
        assert_eq!(size(&png).unwrap(), (640, 480, Some(96.0)));
        assert!(size(&png[..18]).is_err() && size(b"GIF89a").is_err() && size(&[]).is_err());
    }
}
