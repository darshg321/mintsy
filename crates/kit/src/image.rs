//! Program files that say themselves where their bytes belong: UF2, ELF. Anything else is taken byte by byte from its start.
//!
//! A memory chip does not know at which address the processor shows it. But it is shown at a round one, so the low bits of an
//! address are the place in the chip.
use std::path::Path;

/// Memories up to this size appear in a window of this size.
const WINDOW: usize = 1 << 24;

/// Bytes and where they go, as an address of the processor.
type Segments = Vec<(u32, Vec<u8>)>;

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}
fn half(bytes: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?)))
}

/// UF2: blocks of 512 bytes with their address and up to 476 bytes each (github.com/microsoft/uf2).
fn uf2(file: &[u8]) -> Result<Segments, String> {
    const NOT_MAIN_FLASH: u32 = 1;
    const HAS_FAMILY: u32 = 0x2000;
    /// Blocks for a workaround of the RP2350, which lie outside of the program.
    const ABSOLUTE: u32 = 0xE48B_FF57;
    let mut segments: Segments = Vec::new();
    for (number, block) in file.chunks(512).enumerate() {
        let field = |at: usize| word(block, at).unwrap_or(0);
        if block.len() != 512 || field(0) != 0x0A32_4655 || field(4) != 0x9E5D_5157 || field(508) != 0x0AB1_6F30 {
            return Err(format!("block {number} of the UF2 file is damaged"));
        }
        let (flags, address, length) = (field(8), field(12), field(16) as usize);
        if flags & NOT_MAIN_FLASH != 0 || flags & HAS_FAMILY != 0 && field(28) == ABSOLUTE {
            continue;
        }
        let data = block
            .get(32..32 + length)
            .filter(|_| length <= 476)
            .ok_or_else(|| format!("block {number} of the UF2 file is too long"))?;
        match segments.last_mut() {
            Some((start, bytes)) if *start as usize + bytes.len() == address as usize => bytes.extend_from_slice(data),
            _ => segments.push((address, data.to_vec())),
        }
    }
    Ok(segments)
}

/// ELF, 32 bits, little endian: the parts to load, at their place before the program copies them (`p_paddr`).
fn elf(file: &[u8]) -> Option<Segments> {
    let (first, size, count) = (word(file, 28)? as usize, half(file, 42)?, half(file, 44)?);
    let mut segments = Vec::new();
    for index in 0..count {
        let at = first + index * size;
        let (kind, offset, address, length) =
            (word(file, at)?, word(file, at + 4)? as usize, word(file, at + 12)?, word(file, at + 16)? as usize);
        if kind == 1 && length > 0 {
            segments.push((address, file.get(offset..offset + length)?.to_vec()));
        }
    }
    segments.sort_by_key(|(address, _)| *address);
    Some(segments)
}

/// Puts a program file into a memory. `offset` is where a plain file begins; the others know better.
pub fn place(file: &Path, memory: &mut [u8], offset: usize) -> Result<(), String> {
    let name = file.display();
    let data = board::host::fs::read(file).map_err(|error| format!("cannot read {name}: {error}"))?;
    let segments = if data.starts_with(b"UF2\n") {
        uf2(&data).map_err(|why| format!("{name}: {why}"))?
    } else if data.starts_with(b"\x7FELF") {
        elf(&data).ok_or_else(|| format!("{name} is a damaged ELF file"))?
    } else {
        let (end, memory_size) = (offset + data.len(), memory.len());
        let place = memory.get_mut(offset..end);
        place.ok_or_else(|| format!("{name} ends at byte {end}, but the memory has only {memory_size}"))?.copy_from_slice(&data);
        return Ok(());
    };
    let window = memory.len().next_power_of_two().max(WINDOW);
    // what is meant for RAM lies in another window; the lowest one is the memory's
    let base =
        segments.first().map(|(address, _)| *address as usize & !(window - 1)).ok_or_else(|| format!("{name} is empty"))?;
    for (address, bytes) in segments.iter().filter(|(address, _)| *address as usize & !(window - 1) == base) {
        let at = *address as usize - base;
        let place = memory
            .get_mut(at..at + bytes.len())
            .ok_or_else(|| format!("{name} puts something at {address:#010x}, behind the end of the memory"))?;
        place.copy_from_slice(bytes);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("boardsim-image-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn block(flags: u32, address: u32, family: u32, data: &[u8]) -> Vec<u8> {
        let words = [0x0A32_4655, 0x9E5D_5157, flags, address, data.len() as u32, 0, 1, family];
        let mut block: Vec<u8> = words.iter().flat_map(|word: &u32| word.to_le_bytes()).collect();
        block.extend_from_slice(data);
        block.resize(508, 0);
        block.extend_from_slice(&0x0AB1_6F30_u32.to_le_bytes());
        block
    }

    #[test]
    fn uf2_blocks_go_to_their_addresses() {
        let mut bytes = block(0x2000, 0x1000_0000, 0xE48B_FF56, &[1; 256]);
        bytes.extend(block(0x2000, 0x1000_0200, 0xE48B_FF56, &[2; 256]));
        bytes.extend(block(0x2000, 0x10FF_FF00, 0xE48B_FF57, &[3; 256]));
        let path = file("a.uf2", &bytes);
        let mut memory = vec![0xFF; 0x400];
        place(&path, &mut memory, 0).unwrap();
        assert_eq!(
            (memory[0], memory[0xFF], memory[0x100], memory[0x200], memory[0x2FF], memory[0x300]),
            (1, 1, 0xFF, 2, 2, 0xFF)
        );
        assert!(place(&path, &mut [0; 0x100], 0).is_err_and(|why| why.contains("behind the end")));
        bytes[0x300] = 7;
        bytes[0x200] = 0;
        assert!(place(&file("a.uf2", &bytes), &mut memory, 0).is_err_and(|why| why.contains("damaged")));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn plain_files_begin_where_they_are_told_to() {
        let path = file("b.bin", &[1, 2, 3]);
        let mut memory = [0; 6];
        place(&path, &mut memory, 2).unwrap();
        assert_eq!(memory, [0, 0, 1, 2, 3, 0]);
        assert!(place(&path, &mut memory, 4).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
