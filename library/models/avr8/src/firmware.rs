//! Programs as avr-gcc and the Arduino tools write them: Intel HEX, ELF, raw binary.
use crate::chip::Chip;
use corekit::program::{self, Segments};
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
    segments: Segments,
}

impl Firmware {
    pub fn load(path: &Path) -> Result<Self, String> {
        let name = path.file_name().map_or_default(|name| name.to_string_lossy().into_owned());
        let bytes = board::host::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let extension = path.extension().map_or_default(|extension| extension.to_string_lossy().to_ascii_lowercase());
        let segments = if bytes.starts_with(program::ELF) && program::elf_machine(&bytes) != Some(MACHINE_AVR) {
            Err("not a program for an AVR".to_owned())
        } else if let Some(segments) = program::segments(&bytes, &extension) {
            segments
        } else if extension == "bin" {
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
        let segments = program::segments(&image(&words, &eeprom, [0xFF, 0xDE, 0xFD], 0xCF), "").unwrap().unwrap();
        let firmware = Firmware { name: "image".into(), segments };
        let mut other = vec![0; 1024];
        firmware.eeprom(&mut other);
        assert!(firmware.flash(&chip).unwrap() == words && other == eeprom);
        assert_eq!((firmware.fuses(), firmware.lock()), (Some(vec![0xFF, 0xDE, 0xFD]), Some(0xCF)));
    }

    #[test]
    fn a_program_has_to_fit_into_the_chip() {
        let chip = Chip::find("ATmega328P").unwrap();
        let flash = |address| Firmware { name: "a.hex".into(), segments: vec![(address, vec![0x0C, 0x94])] }.flash(&chip);
        let small = flash(0).unwrap();
        assert_eq!((small.len(), small[0], small[1]), (16384, 0x940C, 0xFFFF));
        assert!(flash(0x1_0000).unwrap_err().contains("32 KB"));
    }
}
