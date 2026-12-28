//! Firmware images: Intel HEX, raw binary, ELF, and Prusa's signed container around a raw binary.
use crate::machine::FLASH_BASE;
use std::path::Path;

/// Bytes to put into flash, and function names when the file has them.
#[derive(Debug, Clone, Default)]
pub struct Firmware {
    pub name: String,
    /// (address, bytes) in file order.
    pub segments: Vec<(u32, Vec<u8>)>,
    /// (address, size, name) of every function, sorted by address. Empty except for ELF files.
    pub symbols: Vec<(u32, u32, String)>,
    /// The vector table of an application that a bootloader starts, when the file does not hold the start of the flash.
    pub table: Option<u32>,
}

/// Prusa's BBF: 64 bytes of signature, SHA-256, length and kind of printer, then the application. Its bootloader puts everything
/// behind the signature into the flash (`utils/pack_fw.py` of Prusa-Firmware-Buddy).
const BBF_SIGNATURE: usize = 64;
const BBF_HEAD: usize = 96;

impl Firmware {
    pub fn load(path: &Path) -> Result<Self, String> {
        let name = path.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
        let bytes = board::host::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let extension = path.extension().map_or_default(|e| e.to_string_lossy().to_ascii_lowercase());
        let mut firmware = match extension.as_str() {
            _ if bytes.starts_with(b"\x7FELF") => Self::from_elf(&bytes),
            "hex" | "ihx" | "ihex" => Self::from_hex(&bytes),
            "bin" => Ok(Self::from_image(&bytes)),
            "bbf" => Self::from_bbf(&bytes),
            _ => Err("unknown firmware format; use .hex, .bin, .elf or .bbf".to_owned()),
        }
        .map_err(|e| format!("{name}: {e}"))?;
        firmware.name = name;
        if firmware.segments.iter().all(|(_, data)| data.is_empty()) {
            return Err(format!("{}: no data in it", firmware.name));
        }
        firmware.table = firmware.find_table();
        Ok(firmware)
    }

    /// The function that contains an address, and the offset into it.
    pub fn symbol(&self, address: u32) -> Option<(&str, u32)> {
        let after = self.symbols.partition_point(|(at, ..)| *at <= address);
        let (at, size, name) = self.symbols.get(after.checked_sub(1)?)?;
        let offset = address - at;
        (offset < (*size).max(2)).then_some((name.as_str(), offset))
    }

    fn from_bbf(file: &[u8]) -> Result<Self, String> {
        let length = file.get(BBF_HEAD..BBF_HEAD + 4).ok_or("cut off")?;
        let length = u32::from_le_bytes([length[0], length[1], length[2], length[3]]) as usize;
        let image = BBF_SIGNATURE..(BBF_HEAD + BBF_SIGNATURE).saturating_add(length);
        Ok(Self::from_image(file.get(image).ok_or("cut off")?))
    }

    /// Bytes that do not say where they belong. The handlers in the vector table do.
    fn from_image(image: &[u8]) -> Self {
        Self { segments: vec![(link_address(image), image.to_vec())], ..Self::default() }
    }

    /// Where the application starts if nothing lies at the start of the flash.
    fn find_table(&self) -> Option<u32> {
        let at_start =
            |(address, data): &(u32, Vec<u8>)| matches!(*address, 0 | FLASH_BASE) && data.iter().take(8).any(|b| *b != 0xFF);
        if self.segments.iter().any(at_start) {
            return None;
        }
        let (address, data) = self.segments.iter().find(|(address, _)| *address >= FLASH_BASE)?;
        // the flash of such a chip, saved and loaded again, begins with the blank space of the bootloader
        let blank = data.iter().position(|byte| *byte != 0xFF)? & !0xFF;
        table_offset(&data[blank..]).map(|offset| address + (blank + offset) as u32)
    }

    /// Copy the image over an erased flash.
    pub(crate) fn place(&self, flash: &mut [u8]) -> Result<(), String> {
        let kib = flash.len() / 1024;
        for (address, data) in &self.segments {
            // an image may be linked at 0, where the flash also appears
            let offset = if *address >= FLASH_BASE { address - FLASH_BASE } else { *address } as usize;
            let target = flash
                .get_mut(offset..offset + data.len())
                .ok_or_else(|| format!("{}: 0x{address:08X} is outside the {kib} KiB flash", self.name))?;
            target.copy_from_slice(data);
        }
        Ok(())
    }

    fn from_hex(text: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(text).map_err(|_| "not a text file".to_owned())?;
        let mut segments: Vec<(u32, Vec<u8>)> = Vec::new();
        let mut base = 0_u32;
        for (number, line) in text.lines().enumerate().map(|(n, l)| (n + 1, l.trim())).filter(|(_, l)| !l.is_empty()) {
            let bad = |what: &str| format!("line {number}: {what}");
            let digits = line.strip_prefix(':').ok_or_else(|| bad("does not start with a colon"))?;
            let record: Vec<u8> = (0..digits.len() / 2)
                .map(|i| digits.get(i * 2..i * 2 + 2).and_then(|pair| u8::from_str_radix(pair, 16).ok()))
                .collect::<Option<_>>()
                .ok_or_else(|| bad("not hexadecimal"))?;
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
                3 | 5 => {} // start address: a Cortex-M takes it from the vector table
                _ => return Err(bad("unknown record type")),
            }
        }
        Ok(Self { segments, ..Self::default() })
    }

    fn from_elf(file: &[u8]) -> Result<Self, String> {
        let broken = || "damaged ELF file".to_owned();
        let half = |at: usize| file.get(at..at + 2).map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])));
        let word = |at: usize| file.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        if file.get(4..6) != Some(&[1, 1]) || half(18) != Some(40) {
            return Err("not a 32-bit little-endian ARM file".to_owned());
        }
        let mut firmware = Self::default();
        let (headers, header_size, count) =
            (word(28).ok_or_else(broken)? as usize, half(42).ok_or_else(broken)?, half(44).ok_or_else(broken)?);
        for at in (0..count).map(|n| headers + n * header_size) {
            let field = |n: usize| word(at + n * 4).ok_or_else(broken);
            let (kind, offset, load_address, size) = (field(0)?, field(1)? as usize, field(3)?, field(4)? as usize);
            if kind == 1 && size > 0 {
                let data = file.get(offset..offset + size).ok_or_else(broken)?;
                firmware.segments.push((load_address, data.to_vec()));
            }
        }
        let (sections, section_size, count) =
            (word(32).ok_or_else(broken)? as usize, half(46).ok_or_else(broken)?, half(48).ok_or_else(broken)?);
        let section = |n: usize, field: usize| word(sections + n * section_size + field * 4).map(|v| v as usize);
        for n in (0..count).filter(|n| section(*n, 1) == Some(2)) {
            let (Some(table), Some(size), Some(strings)) = (section(n, 4), section(n, 5), section(n, 6)) else { continue };
            let Some(names) = section(strings, 4) else { continue };
            for at in (table..table + size).step_by(16) {
                let (Some(name), Some(address), Some(size), Some(info)) =
                    (word(at), word(at + 4), word(at + 8), file.get(at + 12))
                else {
                    break;
                };
                if info & 15 == 2 {
                    let text = file.get(names + name as usize..).unwrap_or_default();
                    let end = text.iter().position(|b| *b == 0).unwrap_or(0);
                    firmware.symbols.push((address & !1, size, String::from_utf8_lossy(&text[..end]).into_owned()));
                }
            }
        }
        firmware.symbols.sort();
        Ok(firmware)
    }
}

fn word_at(image: &[u8], offset: usize) -> Option<u32> {
    image.get(offset..offset + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Where the vector table begins: a stack in RAM and a handler in flash. Some programs have a header in front of it.
fn table_offset(image: &[u8]) -> Option<usize> {
    (0..=0x1000).step_by(0x100).find(|offset| {
        let (stack, reset) = (word_at(image, *offset), word_at(image, offset + 4));
        stack.is_some_and(|sp| matches!(sp >> 24, 0x10 | 0x20) && sp % 4 == 0) && reset.is_some_and(is_handler)
    })
}

fn is_handler(address: u32) -> bool {
    address >> 24 == FLASH_BASE >> 24 && address & 1 != 0
}

/// The address an image was made for. All handlers must lie inside it, and the one that most interrupts share is an endless loop
/// in nearly every program. An image that says nothing belongs to the start of the flash.
fn link_address(image: &[u8]) -> u32 {
    const LOOP: [u8; 2] = [0xFE, 0xE7]; // b .
    let Some(table) = table_offset(image) else { return FLASH_BASE };
    let handlers: Vec<u32> = (1..64)
        .map_while(|n| word_at(image, table + n * 4))
        .take_while(|h| *h == 0 || is_handler(*h))
        .filter(|h| *h != 0)
        .collect();
    let (Some(first), Some(last)) = (handlers.iter().min(), handlers.iter().max()) else { return FLASH_BASE };
    let shared = handlers.iter().max_by_key(|h| handlers.iter().filter(|other| other == h).count());
    let holds = |base: &u32| *base <= *first && last - base < image.len() as u32;
    let loops = |base: &u32| {
        let place = shared.map_or(0, |h| (h - 1).wrapping_sub(*base) as usize);
        image.get(place..place + 2) == Some(&LOOP)
    };
    let mut places = (FLASH_BASE..=*first).step_by(1024).filter(holds);
    places.clone().find(loops).or_else(|| places.next()).unwrap_or(FLASH_BASE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_records_join_into_segments() {
        let text = ":020000040800F2\n:0400000000000220DA\n:04000400AABBCCDDEA\n:0201000011A24A\n:00000001FF\n";
        let firmware = Firmware::from_hex(text.as_bytes()).expect("valid");
        assert_eq!(firmware.segments.len(), 2);
        assert_eq!(firmware.segments[0], (0x0800_0000, vec![0, 0, 2, 0x20, 0xAA, 0xBB, 0xCC, 0xDD]));
        assert_eq!(firmware.segments[1], (0x0800_0100, vec![0x11, 0xA2]));
        assert!(Firmware::from_hex(b":0201000011A200\n").is_err_and(|e| e.contains("checksum")));
    }

    /// An application for this address: a header, the vector table, a reset handler and the loop of all other interrupts.
    fn application(base: u32, header: usize) -> Vec<u8> {
        let mut image = vec![0; header];
        let code = base + header as u32 + 0x100;
        let handlers = [0x2002_0000, code | 1].into_iter().chain([(code + 8) | 1; 60]);
        image.extend(handlers.flat_map(u32::to_le_bytes));
        image.resize(header + 0x100, 0);
        image.extend([0x00, 0xBF, 0x00, 0xBF, 0x00, 0xBF, 0x00, 0xBF, 0xFE, 0xE7]);
        image.resize(0x2_8000, 0x55);
        image
    }

    #[test]
    fn a_raw_image_goes_where_it_was_linked() {
        for (base, header) in [(FLASH_BASE, 0), (0x0800_8000, 0), (0x0802_0000, 0x200)] {
            let mut firmware = Firmware::from_image(&application(base, header));
            assert_eq!(firmware.segments[0].0, base);
            firmware.table = firmware.find_table();
            assert_eq!(firmware.table, (base != FLASH_BASE).then_some(base + header as u32));
        }
        assert_eq!(Firmware::from_image(&[0x55; 64]).segments[0].0, FLASH_BASE, "no vector table");
    }

    /// A project keeps what is in the flash and gives it to the chip as its program the next time.
    #[test]
    fn a_saved_flash_starts_like_the_program_it_came_from() {
        for (base, header) in [(FLASH_BASE, 0), (0x0800_8000, 0), (0x0802_0000, 0x200)] {
            let mut flash = vec![0xFF; 0x8_0000];
            Firmware::from_image(&application(base, header)).place(&mut flash).expect("fits");
            let saved = Firmware::from_image(&flash);
            assert_eq!(saved.segments[0].0, FLASH_BASE);
            assert_eq!(saved.find_table(), (base != FLASH_BASE).then_some(base + header as u32));
        }
    }

    #[test]
    fn a_signed_container_loses_its_signature_only() {
        let image = application(0x0802_0000, 0x200);
        let mut file = vec![0xAA; BBF_SIGNATURE];
        file.extend(&image);
        let length = image.len() - BBF_HEAD;
        file[BBF_HEAD..BBF_HEAD + 4].copy_from_slice(&(length as u32).to_le_bytes());
        file.extend([1, 2, 3]); // resources follow
        let firmware = Firmware::from_bbf(&file).expect("complete");
        assert_eq!((firmware.segments[0].0, firmware.segments[0].1.len()), (0x0802_0000, image.len()));
        assert!(Firmware::from_bbf(&file[..1000]).is_err());
    }

    #[test]
    fn images_must_fit_the_flash() {
        let mut flash = vec![0xFF; 0x10_0000];
        let image = |address| Firmware { segments: vec![(address, vec![1, 2])], ..Firmware::default() };
        assert!(image(FLASH_BASE + 4).place(&mut flash).is_ok());
        assert_eq!(flash[3..7], [0xFF, 1, 2, 0xFF]);
        assert!(image(FLASH_BASE + 0x10_0000 - 1).place(&mut flash).is_err());
    }
}
