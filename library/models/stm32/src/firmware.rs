//! Firmware images: Intel HEX, raw binary, ELF, and Prusa's signed container around a raw binary.
use crate::machine::FLASH_BASE;
use corekit::program::{self, Segments, half, word};
use std::path::Path;

/// Bytes to put into flash, and function names when the file has them.
#[derive(Debug, Clone, Default)]
pub struct Firmware {
    pub name: String,
    pub segments: Segments,
    /// (address, size, name) of every function, sorted by address. Empty except for ELF files.
    pub symbols: Vec<(u32, u32, String)>,
    /// The vector table of an application that a bootloader starts, when the file does not hold the start of the flash.
    pub table: Option<u32>,
}

/// Prusa's BBF: 64 bytes of signature, SHA-256, length and kind of printer, then the application. Its bootloader puts everything
/// behind the signature into the flash (`utils/pack_fw.py` of Prusa-Firmware-Buddy).
const BBF_SIGNATURE: usize = 64;
const BBF_HEAD: usize = 96;
/// `e_machine` of an ELF file
const MACHINE_ARM: u16 = 40;

impl Firmware {
    pub fn load(path: &Path) -> Result<Self, String> {
        let name = path.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
        let bytes = board::host::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let extension = path.extension().map_or_default(|e| e.to_string_lossy().to_ascii_lowercase());
        let mut firmware = match (program::segments(&bytes, &extension), extension.as_str()) {
            _ if bytes.starts_with(program::ELF) && program::elf_machine(&bytes) != Some(MACHINE_ARM) => {
                Err("not a 32-bit little-endian ARM file".to_owned())
            }
            (Some(segments), _) => segments.map(|segments| Self { segments, symbols: functions(&bytes), ..Self::default() }),
            (None, "bin") => Ok(Self::from_image(&bytes)),
            (None, "bbf") => Self::from_bbf(&bytes),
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
        let length = word(file, BBF_HEAD).ok_or("cut off")? as usize;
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
}

/// The functions of an ELF file, sorted by address. Other files name none.
fn functions(file: &[u8]) -> Vec<(u32, u32, String)> {
    const SYMBOLS: usize = 2;
    let mut functions = Vec::new();
    if !file.starts_with(program::ELF) {
        return functions;
    }
    let (Some(sections), Some(section_size), Some(count)) = (word(file, 32), half(file, 46), half(file, 48)) else {
        return functions;
    };
    let section = |n: usize, field: usize| {
        word(file, sections as usize + n * usize::from(section_size) + field * 4).map(|value| value as usize)
    };
    for n in (0..usize::from(count)).filter(|n| section(*n, 1) == Some(SYMBOLS)) {
        let (Some(table), Some(size), Some(strings)) = (section(n, 4), section(n, 5), section(n, 6)) else { continue };
        let Some(names) = section(strings, 4) else { continue };
        for at in (table..table.saturating_add(size)).step_by(16) {
            let (Some(name), Some(address), Some(size), Some(info)) =
                (word(file, at), word(file, at + 4), word(file, at + 8), file.get(at + 12))
            else {
                break;
            };
            if info & 15 == 2 {
                let text = file.get(names + name as usize..).unwrap_or_default();
                let end = text.iter().position(|b| *b == 0).unwrap_or(0);
                functions.push((address & !1, size, String::from_utf8_lossy(&text[..end]).into_owned()));
            }
        }
    }
    functions.sort();
    functions
}

/// Where the vector table begins: a stack in RAM and a handler in flash. Some programs have a header in front of it.
fn table_offset(image: &[u8]) -> Option<usize> {
    (0..=0x1000).step_by(0x100).find(|offset| {
        let (stack, reset) = (word(image, *offset), word(image, offset + 4));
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
    let handlers: Vec<u32> =
        (1..64).map_while(|n| word(image, table + n * 4)).take_while(|h| *h == 0 || is_handler(*h)).filter(|h| *h != 0).collect();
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
