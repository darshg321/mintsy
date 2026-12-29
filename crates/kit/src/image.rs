//! Program files go into a memory. Those that say themselves where their bytes belong are read by `corekit::program`. Anything else is
//! taken byte by byte from its start.
//!
//! A memory chip does not know at which address the processor shows it. But it is shown at a round one, so the low bits of an
//! address are the place in the chip.
use std::path::Path;

/// Memories up to this size appear in a window of this size.
const WINDOW: usize = 1 << 24;

/// Puts a program file into a memory. `offset` is where a plain file begins; the others know better.
pub fn place(file: &Path, memory: &mut [u8], offset: usize) -> Result<(), String> {
    let name = file.display();
    let data = board::host::fs::read(file).map_err(|error| format!("cannot read {name}: {error}"))?;
    let extension = file.extension().map_or_default(|extension| extension.to_string_lossy().to_ascii_lowercase());
    let Some(segments) = corekit::program::segments(&data, &extension) else {
        let (end, memory_size) = (offset + data.len(), memory.len());
        let place = memory.get_mut(offset..end);
        place.ok_or_else(|| format!("{name} ends at byte {end}, but the memory has only {memory_size}"))?.copy_from_slice(&data);
        return Ok(());
    };
    let segments = segments.map_err(|why| format!("{name}: {why}"))?;
    let window = memory.len().next_power_of_two().max(WINDOW);
    // what is meant for RAM lies in another window; the lowest one is the memory's
    let lowest = segments.iter().map(|(address, _)| *address as usize).min().ok_or_else(|| format!("{name} is empty"))?;
    let base = lowest & !(window - 1);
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

    /// As the SDK of the RP2040 writes it beside the others.
    #[test]
    fn hex_files_go_to_their_addresses() {
        let path = file("c.hex", b":020000041000EA\n:0400100001020304E2\n:020000042000DA\n:0100000007F8\n:00000001FF\n");
        let mut memory = [0; 0x20];
        place(&path, &mut memory, 0).unwrap();
        assert_eq!(memory[0xE..0x16], [0, 0, 1, 2, 3, 4, 0, 0]);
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
