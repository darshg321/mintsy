//! Program files that say themselves where their bytes belong: ELF, Intel HEX, UF2.

/// Bytes and the address of the first, in file order.
pub type Segments = Vec<(u32, Vec<u8>)>;

/// How an ELF file begins.
pub const ELF: &[u8] = b"\x7FELF";

/// The parts of such a file. `None` for any other, which is no more than its bytes. `extension` is that of its name, in small letters.
pub fn segments(file: &[u8], extension: &str) -> Option<Result<Segments, String>> {
    // a colon, the length, the address and the kind of the first record
    let is_record = || file.first() == Some(&b':') && file.get(1..9).is_some_and(|head| head.iter().all(u8::is_ascii_hexdigit));
    if file.starts_with(ELF) {
        Some(elf(file).ok_or_else(|| "damaged ELF file".to_owned()))
    } else if file.starts_with(b"UF2\n") {
        Some(uf2(file))
    } else if matches!(extension, "hex" | "ihx" | "ihex") || is_record() {
        Some(hex(file))
    } else {
        None
    }
}

/// Add bytes, to the last segment if they go on where it ends.
fn append(segments: &mut Segments, address: u32, data: &[u8]) {
    match segments.last_mut() {
        Some((start, bytes)) if start.wrapping_add(bytes.len() as u32) == address => bytes.extend_from_slice(data),
        _ => segments.push((address, data.to_vec())),
    }
}

pub fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}
pub fn half(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

/// The processor that an ELF file is for (`e_machine`), if it is one of 32 bits and little endian, as all here are.
pub fn elf_machine(file: &[u8]) -> Option<u16> {
    half(file, 18).filter(|_| file.starts_with(ELF) && file.get(4..6) == Some(&[1, 1]))
}

/// The parts to load, at their place before the program copies them (`p_paddr`), the lowest first.
fn elf(file: &[u8]) -> Option<Segments> {
    const LOAD: u32 = 1;
    let (first, size, count) = (word(file, 28)? as usize, half(file, 42)?, half(file, 44)?);
    let mut segments = Vec::new();
    for index in 0..usize::from(count) {
        let field = |n: usize| word(file, first.checked_add(index * usize::from(size) + n * 4)?);
        let (kind, offset, address, length) = (field(0)?, field(1)? as usize, field(3)?, field(4)? as usize);
        if kind == LOAD && length > 0 {
            segments.push((address, file.get(offset..offset.checked_add(length)?)?.to_vec()));
        }
    }
    segments.sort_by_key(|(address, _)| *address);
    Some(segments)
}

/// Intel HEX (its "Hexadecimal Object File Format Specification", 1988).
fn hex(text: &[u8]) -> Result<Segments, String> {
    let text = std::str::from_utf8(text).map_err(|_| "not a text file".to_owned())?;
    let mut segments = Vec::new();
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
            0 => append(&mut segments, base.wrapping_add(u32::from(high) << 8 | u32::from(low)), data),
            1 => break,
            2 => base = word() << 4,
            4 => base = word() << 16,
            3 | 5 => {} // where to start: chips look into their vector table
            _ => return Err(bad("unknown record type")),
        }
    }
    Ok(segments)
}

/// UF2: blocks of 512 bytes with their address and up to 476 bytes each (github.com/microsoft/uf2).
fn uf2(file: &[u8]) -> Result<Segments, String> {
    const NOT_MAIN_FLASH: u32 = 1;
    const HAS_FAMILY: u32 = 0x2000;
    /// Blocks for a workaround of the RP2350, which lie outside of the program.
    const ABSOLUTE: u32 = 0xE48B_FF57;
    let mut segments = Vec::new();
    for (number, block) in file.chunks(512).enumerate() {
        let field = |at: usize| word(block, at).unwrap_or(0);
        if block.len() != 512 || field(0) != 0x0A32_4655 || field(4) != 0x9E5D_5157 || field(508) != 0x0AB1_6F30 {
            return Err(format!("block {number} of the UF2 file is damaged"));
        }
        let (flags, address, length) = (field(8), field(12), field(16) as usize);
        if flags & NOT_MAIN_FLASH != 0 || flags & HAS_FAMILY != 0 && field(28) == ABSOLUTE {
            continue;
        }
        let data = block.get(32..508).and_then(|data| data.get(..length));
        append(&mut segments, address, data.ok_or_else(|| format!("block {number} of the UF2 file is too long"))?);
    }
    Ok(segments)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(text: &str) -> Result<Segments, String> {
        segments(text.as_bytes(), "hex").unwrap()
    }

    #[test]
    fn hex_records_join_into_segments() {
        let text = ":020000040800F2\n:0400000000000220DA\n:04000400AABBCCDDEA\r\n:0201000011A24A\n:00000001FF\n";
        let expected = vec![(0x0800_0000, vec![0, 0, 2, 0x20, 0xAA, 0xBB, 0xCC, 0xDD]), (0x0800_0100, vec![0x11, 0xA2])];
        assert_eq!(of(text), Ok(expected.clone()));
        // whatever its name is
        assert_eq!(segments(text.as_bytes(), "txt"), Some(Ok(expected)));
        assert_eq!(of(":020000021000EC\n:020000000C945E\n"), Ok(vec![(0x1_0000, vec![0x0C, 0x94])]));
        // the first bytes of a ROM can be anything
        assert_eq!((segments(b":\0\x40", "bin"), segments(b"", "")), (None, None));
    }

    #[test]
    fn hex_files_say_what_is_wrong_with_them() {
        for (text, wrong) in [
            (":020000000C945E\r\n:020002000C945F\n", "line 2: checksum error"),
            (":020000000C94\n", "line 1: wrong length"),
            (":0200\n", "line 1: too short"),
            ("\nhello", "line 2: does not start with a colon"),
            (":0G", "line 1: not hexadecimal"),
        ] {
            assert_eq!(of(text), Err(wrong.to_owned()));
        }
    }

    #[test]
    fn a_damaged_elf_file_is_an_error() {
        let mut file = [ELF, &[1, 1, 1]].concat();
        file.resize(52, 0);
        (file[18], file[28], file[42], file[44]) = (40, 52, 32, 1);
        assert_eq!((elf_machine(&file), segments(&file, "")), (Some(40), Some(Err("damaged ELF file".to_owned()))));
        // one part to load, whose bytes would lie behind the end
        file.extend([1, 0xFFFF_FFFF, 0, 0, 0xFFFF_FFFF, 0, 0, 0].iter().flat_map(|word: &u32| word.to_le_bytes()));
        assert!(segments(&file, "").unwrap().is_err());
        file[56..60].copy_from_slice(&84_u32.to_le_bytes());
        file[68..72].copy_from_slice(&2_u32.to_le_bytes());
        file.extend([7, 8]);
        assert_eq!(segments(&file, ""), Some(Ok(vec![(0, vec![7, 8])])));
    }
}
