//! Programs as avr-gcc and the Arduino tools write them: Intel HEX, ELF, raw binary.
use crate::chip::Chip;
use std::path::Path;

/// Where avr-gcc puts what does not belong to the flash (avr-libc, "Memory Sections").
const EEPROM: u32 = 0x81_0000;
const FUSES: u32 = 0x82_0000;
const LOCK: u32 = 0x83_0000;
const SIGNATURE: u32 = 0x84_0000;
const DATA: u32 = 0x80_0000;
const MACHINE_AVR: u16 = 83;

#[derive(Debug, Clone, Default)]
pub struct Firmware {
    pub name: String,
    /// (address, bytes) in file order.
    segments: Vec<(u32, Vec<u8>)>,
}

impl Firmware {
    pub fn load(path: &Path) -> Result<Self, String> {
        let name = path.file_name().map_or_default(|name| name.to_string_lossy().into_owned());
        let bytes = board::host::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let segments = if bytes.starts_with(b"\x7FELF") {
            elf(&bytes)
        } else if bytes.first() == Some(&b':') {
            hex(&bytes)
        } else if path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("bin")) {
            Ok(vec![(0, bytes)])
        } else {
            Err("unknown program format; use .hex, .elf or .bin".to_owned())
        };
        let segments = segments.map_err(|error| format!("{name}: {error}"))?;
        if segments.iter().all(|(_, data)| data.is_empty()) {
            return Err(format!("{name}: no data in it"));
        }
        Ok(Self { name, segments })
    }

    #[cfg(test)]
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self { name: "test".into(), segments: vec![(0, bytes)] }
    }
    fn part(&self, start: u32, bytes: usize) -> impl Iterator<Item = (usize, u8)> {
        let own = self.segments.iter().filter(move |(address, _)| *address >= start && ((*address - start) as usize) < bytes);
        own.flat_map(move |(address, data)| {
            data.iter().enumerate().map(move |(n, byte)| ((*address - start) as usize + n, *byte))
        })
    }
    /// The words of the flash that the program fills, all others erased.
    pub fn flash(&self, chip: &Chip) -> Result<Vec<u16>, String> {
        let bytes = chip.shape.flash_words as usize * 2;
        if let Some((address, data)) =
            self.segments.iter().find(|(address, data)| *address < DATA && *address as usize + data.len() > bytes)
        {
            let end = *address as usize + data.len();
            return Err(format!("{}: it ends at 0x{end:X}, but the {} has {} KB of flash", self.name, chip.name, bytes / 1024));
        }
        let mut flash = vec![0xFF; bytes];
        self.part(0, bytes).for_each(|(at, byte)| flash[at] = byte);
        Ok(flash.chunks(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect())
    }
    pub fn eeprom(&self, eeprom: &mut [u8]) {
        let bytes = eeprom.len();
        self.part(EEPROM, bytes).filter(|(at, _)| *at < bytes).for_each(|(at, byte)| eeprom[at] = byte);
    }
    /// Low, high and extended fuses, if the program states them with FUSES.
    pub fn fuses(&self) -> Option<Vec<u8>> {
        let fuses: Vec<u8> = self.part(FUSES, 3).map(|(_, byte)| byte).collect();
        (!fuses.is_empty()).then_some(fuses)
    }
    pub fn lock(&self) -> Option<u8> {
        self.part(LOCK, 1).next().map(|(_, byte)| byte)
    }
    /// The chip that the program was built for, if it says so with SIGNATURE.
    pub fn signature(&self) -> Option<[u8; 3]> {
        let mut bytes: Vec<u8> = self.part(SIGNATURE, 3).map(|(_, byte)| byte).collect();
        bytes.reverse(); // the last one comes first in the file
        bytes.try_into().ok()
    }
}

fn hex(text: &[u8]) -> Result<Vec<(u32, Vec<u8>)>, String> {
    let text = std::str::from_utf8(text).map_err(|_| "not a text file".to_owned())?;
    let mut segments: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut base = 0_u32;
    for (number, line) in text.lines().enumerate().map(|(n, line)| (n + 1, line.trim())).filter(|(_, line)| !line.is_empty()) {
        let bad = |what: &str| format!("line {number}: {what}");
        let digits = line.strip_prefix(':').ok_or_else(|| bad("does not start with a colon"))?;
        let byte = |n: usize| digits.get(n * 2..n * 2 + 2).and_then(|pair| u8::from_str_radix(pair, 16).ok());
        let record: Vec<u8> = (0..digits.len() / 2).map(byte).collect::<Option<_>>().ok_or_else(|| bad("not hexadecimal"))?;
        let [length, high, low, kind, ref rest @ ..] = record[..] else { return Err(bad("too short")) };
        if rest.len() != usize::from(length) + 1 {
            return Err(bad("wrong length"));
        }
        if record.iter().fold(0_u8, |sum, byte| sum.wrapping_add(*byte)) != 0 {
            return Err(bad("checksum error"));
        }
        let data = &rest[..usize::from(length)];
        let word = || data.iter().fold(0_u32, |value, byte| value << 8 | u32::from(*byte));
        match kind {
            0 => {
                let address = base.wrapping_add(u32::from(high) << 8 | u32::from(low));
                match segments.last_mut() {
                    Some((start, bytes)) if start.wrapping_add(bytes.len() as u32) == address => bytes.extend(data),
                    _ => segments.push((address, data.to_vec())),
                }
            }
            1 => break,
            2 => base = word() << 4,
            4 => base = word() << 16,
            3 | 5 => {} // where to start: an AVR starts at its reset vector
            _ => return Err(bad("unknown record type")),
        }
    }
    Ok(segments)
}

fn elf(file: &[u8]) -> Result<Vec<(u32, Vec<u8>)>, String> {
    const LOAD: u32 = 1;
    let broken = || "damaged ELF file".to_owned();
    let half = |at: usize| file.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let word = |at: usize| file.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if file.get(4..6) != Some(&[1, 1]) || half(18) != Some(MACHINE_AVR) {
        return Err("not a program for an AVR".to_owned());
    }
    let headers = word(28).ok_or_else(broken)? as usize;
    let (size, count) = (half(42).ok_or_else(broken)?, half(44).ok_or_else(broken)?);
    let mut segments = Vec::new();
    for at in (0..usize::from(count)).map(|n| headers + n * usize::from(size)) {
        let field = |n: usize| word(at + n * 4).ok_or_else(broken);
        let (kind, offset, load, bytes) = (field(0)?, field(1)? as usize, field(3)?, field(4)? as usize);
        if kind == LOAD && bytes > 0 {
            let data = file.get(offset..offset.saturating_add(bytes)).ok_or_else(broken)?;
            segments.push((load, data.to_vec()));
        }
    }
    Ok(segments)
}

/// All that a chip keeps without a supply, as an ELF file with the addresses of avr-gcc: `Firmware::load` and the usual tools read it.
pub fn image(flash: &[u16], eeprom: &[u8], fuses: [u8; 3], lock: u8) -> Vec<u8> {
    let flash: Vec<u8> = flash.iter().flat_map(|word| word.to_le_bytes()).collect();
    let parts: [(u32, &[u8]); 4] = [(0, &flash), (EEPROM, eeprom), (FUSES, &fuses), (LOCK, &[lock])];
    let (header, entry) = (52_u32, 32_u32);
    let mut file = b"\x7FELF\x01\x01\x01".to_vec();
    file.resize(16, 0);
    for half in [2, MACHINE_AVR] {
        file.extend(half.to_le_bytes());
    }
    // version, start, program headers, sections, flags
    for word in [1, 0, header, 0, 0] {
        file.extend(word.to_le_bytes());
    }
    for half in [header as u16, entry as u16, parts.len() as u16, 40, 0, 0] {
        file.extend(half.to_le_bytes());
    }
    let mut offset = header + entry * parts.len() as u32;
    for (address, data) in parts {
        let bytes = data.len() as u32;
        for word in [1, offset, address, address, bytes, bytes, 7, 1] {
            file.extend(word.to_le_bytes());
        }
        offset += bytes;
    }
    for (_, data) in parts {
        file.extend(data);
    }
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_of_a_chip_can_be_loaded_again() {
        let chip = Chip::find("ATmega328P").unwrap();
        let mut words = vec![0xFFFF; 0x4000];
        (words[0], words[0x3FFF]) = (0x940C, 0x1234);
        let mut eeprom = vec![0xFF; 1024];
        eeprom[1023] = 7;
        let segments = elf(&image(&words, &eeprom, [0xFF, 0xDE, 0xFD], 0xCF)).unwrap();
        let firmware = Firmware { name: "image".into(), segments };
        let mut other = vec![0; 1024];
        firmware.eeprom(&mut other);
        assert!(firmware.flash(&chip).unwrap() == words && other == eeprom);
        assert_eq!((firmware.fuses(), firmware.lock()), (Some(vec![0xFF, 0xDE, 0xFD]), Some(0xCF)));
    }

    #[test]
    fn reads_hex_files_and_says_what_is_wrong_with_them() {
        let chip = Chip::find("ATmega328P").unwrap();
        let load = |text: &str| hex(text.as_bytes()).map(|segments| Firmware { name: "a.hex".into(), segments });
        let wrong = |text: &str| load(text).unwrap_err();
        assert!(wrong(":020000000C945E\r\n:020002000C945F\n").contains("line 2: checksum error"));
        assert!(wrong(":020000000C94\n").contains("line 1: wrong length"));
        let flash = load(":020000000C945E\n:00000001FF\n").unwrap().flash(&chip).unwrap();
        assert_eq!((flash.len(), flash[0], flash[1]), (16384, 0x940C, 0xFFFF));
        // a program for a larger chip
        let large = load(":020000021000EC\n:020000000C945E\n").unwrap().flash(&chip);
        assert!(large.unwrap_err().contains("32 KB"));
        assert!(wrong("hello").contains("colon"));
    }
}
