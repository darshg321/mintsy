//! Flash images: what `esptool` would write into the chip. Owner: espsoc.
use std::path::Path;

/// Where the first-stage loader of the ROM looks for the bootloader, and where the tools put the partition table.
const BOOTLOADER: usize = 0x0;
const PARTITIONS: usize = 0x8000;
const APP: usize = 0x1_0000;
/// First byte of a bootloader or program (`esp_image_header_t`).
const IMAGE: u8 = 0xE9;
/// First bytes of an entry of the partition table (`esp_partition_info_t`).
const ENTRY: [u8; 2] = [0xAA, 0x50];

/// The contents of the flash from address 0 on.
#[derive(Debug, Clone, Default)]
pub struct Firmware {
    pub name: String,
    pieces: Vec<(usize, Vec<u8>)>,
}

impl Firmware {
    /// Reads
    /// - a whole flash image (`sketch.ino.merged.bin`, or a dump of a chip);
    /// - a program (`sketch.ino.bin`) with `sketch.ino.bootloader.bin` and `sketch.ino.partitions.bin` next to it, as
    ///   arduino-cli leaves them;
    /// - `flasher_args.json` of an ESP-IDF build folder, or the folder itself.
    pub fn load(path: &Path) -> Result<Self, String> {
        let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let read = |path: &Path| board::host::fs::read(path).map_err(|error| format!("{}: {error}", path.display()));
        if board::host::fs::is_dir(path) {
            return Self::load(&path.join("flasher_args.json"));
        }
        if path.extension().is_some_and(|e| e == "json") {
            return Self::from_json(name, path, read);
        }
        let bytes = read(path)?;
        if bytes.starts_with(b"\x7fELF") {
            return Err(format!("{name} is an ELF file; the chip needs the flash image made from it (.merged.bin or .bin)"));
        }
        if bytes.first() != Some(&IMAGE) || bytes.get(PARTITIONS..PARTITIONS + 2) == Some(&ENTRY) {
            return Ok(Self { name, pieces: vec![(0, bytes)] }); // whatever a whole image holds, the ROM judges it
        }
        // a program on its own: find its companions
        let stem = path.with_extension(""); // cuts ".bin"
        let companion = |kind: &str| read(Path::new(&format!("{}.{kind}.bin", stem.display())));
        let missing = |error: String| {
            format!("{name} is only the program; its bootloader and partition table are needed too, or a .merged.bin ({error})")
        };
        let bootloader = companion("bootloader").map_err(missing)?;
        let partitions = companion("partitions").map_err(missing)?;
        let at = first_app(&partitions).unwrap_or(APP);
        Ok(Self { name, pieces: vec![(BOOTLOADER, bootloader), (PARTITIONS, partitions), (at, bytes)] })
    }

    fn from_json(name: String, path: &Path, read: impl Fn(&Path) -> Result<Vec<u8>, String>) -> Result<Self, String> {
        let text = read(path)?;
        let json: serde_json::Value = serde_json::from_slice(&text).map_err(|error| format!("{}: {error}", path.display()))?;
        let files = json["flash_files"].as_object().ok_or_else(|| format!("{}: no flash_files", path.display()))?;
        let mut pieces = Vec::new();
        for (address, file) in files {
            let at = usize::from_str_radix(address.trim_start_matches("0x"), 16)
                .map_err(|_| format!("{}: {address} is no address", path.display()))?;
            let file = file.as_str().unwrap_or_default();
            pieces.push((at, read(&path.with_file_name("").join(file))?));
        }
        Ok(Self { name, pieces })
    }

    /// The flash after programming.
    pub fn place(&self, size: usize) -> Result<Vec<u8>, String> {
        let mut flash = vec![0xFF; size];
        for (at, bytes) in &self.pieces {
            // tools fill whole images up to the size of the chip they were made for
            let filled = bytes.rchunks_exact(256).take_while(|piece| **piece == [0xFF; 256]).count() * 256;
            let used = bytes[..bytes.len() - filled].iter().rposition(|b| *b != 0xFF).map_or(0, |last| last + 1);
            let to = flash.get_mut(*at..at + used).ok_or_else(|| {
                format!("{} needs {} KB of flash, but the chip has {} KB", self.name, (at + used).div_ceil(1024), size / 1024)
            })?;
            to.copy_from_slice(&bytes[..used]);
        }
        Ok(flash)
    }
}

/// Offset of the first program partition (type 0).
fn first_app(table: &[u8]) -> Option<usize> {
    let entry = table.chunks(32).take_while(|e| e.starts_with(&ENTRY)).find(|e| e.get(2) == Some(&0))?;
    Some(u32::from_le_bytes(entry.get(4..8)?.try_into().ok()?) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_finds_its_companions() {
        let folder = std::env::temp_dir().join(format!("boardsim-esp-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let mut table = vec![0xAA, 0x50, 1, 2, 0, 0x90, 0, 0];
        table.resize(32, 0);
        table.extend([0xAA, 0x50, 0, 0x10, 0, 0, 2, 0]);
        table.resize(96, 0xFF);
        std::fs::write(folder.join("a.ino.bin"), [IMAGE, 7]).unwrap();
        let app = folder.join("a.ino.bin");
        assert!(Firmware::load(&app).unwrap_err().contains("only the program"));
        std::fs::write(folder.join("a.ino.bootloader.bin"), [IMAGE, 1]).unwrap();
        std::fs::write(folder.join("a.ino.partitions.bin"), &table).unwrap();
        let flash = Firmware::load(&app).unwrap().place(0x40_0000).unwrap();
        assert_eq!((flash[1], flash[0x8000], flash[0x2_0001], flash[0x2_0002]), (1, 0xAA, 7, 0xFF));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn an_image_that_is_too_long_is_refused() {
        let mut bytes = vec![0xFF; 0x20_0000];
        bytes[0x18_0000] = 1;
        let firmware = Firmware { name: "x.bin".to_owned(), pieces: vec![(0, bytes)] };
        assert!(firmware.place(0x10_0000).unwrap_err().contains("1537 KB"));
        assert!(firmware.place(0x20_0000).is_ok());
    }
}
