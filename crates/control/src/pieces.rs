//! A program that comes in several files, each for its place in the flash: boot loader, partition table, application. They are put
//! together into one image, as a flashing tool would write them.
//!
//! Where a file goes is said with it (`0x8000=FILE`), or it is found out: from a list beside it, as the build tools and the web
//! flashers have one, from an address in its name, or from what it holds.
use host::fs;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    /// Bytes from the start of the flash.
    pub at: usize,
    pub file: PathBuf,
    bytes: Vec<u8>,
}

/// More than this is no program.
const LARGEST: usize = 128 << 20;
/// Memory that begins above this is mapped: a file at 0x08004000 is 0x4000 behind the start of the flash of an STM32.
const MAPPED: u64 = 1 << 27;
/// A sector: nothing begins elsewhere.
const SECTOR: u64 = 0x1000;
/// First byte of an image for an ESP32 (`esp_image_header_t`), and the first bytes of an entry of its partition table.
const IMAGE: u8 = 0xE9;
const ENTRY: [u8; 2] = [0xAA, 0x50];
const TABLE: usize = 0x8000;
/// Lists of files with their addresses: ESP-IDF, ESP Web Tools.
const LISTS: [&str; 4] = ["flasher_args.json", "flash_args", "flash_project_args", "manifest.json"];

/// What a program can end in.
const PROGRAMS: [&str; 5] = ["bin", "hex", "elf", "uf2", "bit"];

/// Whether this is a program, a list of the files of one, or a folder of them that is no board.
pub fn is_program(path: &Path) -> bool {
    let is_one = |file: &Path| PROGRAMS.contains(&ending(file).as_str()) || LISTS.contains(&name_of(file).as_str());
    if !fs::is_dir(path) {
        return is_one(path);
    }
    let inside: Vec<PathBuf> = fs::read_dir(path).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
    let is_board = |file: &PathBuf| ending(file).starts_with("kicad_") || name_of(file) == "board.toml";
    inside.iter().any(|file| is_one(file)) && !inside.iter().any(is_board)
}

fn ending(file: &Path) -> String {
    file.extension().map_or_default(|ending| ending.to_string_lossy().to_lowercase())
}
fn name_of(file: &Path) -> String {
    file.file_name().map_or_default(|name| name.to_string_lossy().into_owned())
}
/// "0x8000", "32768"
fn number(text: &str) -> Option<u64> {
    let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"));
    digits.map_or_else(|| text.parse().ok(), |digits| u64::from_str_radix(digits, 16).ok())
}
/// "0x8000=FILE" as address and file.
pub fn split(text: &str) -> (Option<u64>, &str) {
    text.split_once('=').and_then(|(at, file)| Some((Some(number(at.trim())?), file))).unwrap_or((None, text))
}

/// What a list says, with files as it writes them. `None` if this is no list.
fn read_list(file: &Path) -> Option<Vec<(u64, String)>> {
    let is_json = file.extension().is_some_and(|ending| ending == "json");
    if !is_json && !LISTS.contains(&name_of(file).as_str()) {
        return None;
    }
    let text = fs::read_to_string(file).ok()?;
    let entries: Vec<(u64, String)> = if is_json {
        let json: Value = serde_json::from_str(&text).ok()?;
        let of_idf = json["flash_files"].as_object().into_iter().flatten();
        let of_idf = of_idf.filter_map(|(at, file)| Some((number(at)?, file.as_str()?.to_owned())));
        let parts = json["builds"].as_array().into_iter().flatten().filter_map(|build| build["parts"].as_array()).flatten();
        of_idf.chain(parts.filter_map(|part| Some((part["offset"].as_u64()?, part["path"].as_str()?.to_owned())))).collect()
    } else {
        // "--flash_mode dio --flash_size 2MB", then a line for each file
        text.lines()
            .filter_map(|line| line.split_once(' '))
            .filter_map(|(at, file)| Some((number(at)?, file.trim().to_owned())))
            .collect()
    };
    (!entries.is_empty()).then_some(entries)
}
/// The last part of a path or address on the web.
fn last(path: &str) -> &str {
    let path = path.split(['?', '#']).next().unwrap_or(path);
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// An address at the start of a name, `8000-partitions.bin`, or one that says so anywhere, `app_0x10000.bin`.
fn in_name(file: &Path) -> Option<u64> {
    let name = name_of(file).to_lowercase();
    let stem = name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem);
    let mut words = stem.split(['-', '_', '.', '@', ' ']);
    if let Some(at) = words.clone().filter(|word| word.starts_with("0x")).find_map(number) {
        return Some(at);
    }
    let first = words.next()?;
    let at = u64::from_str_radix(first, 16).ok()?;
    (words.next().is_some() && (at == 0 || first.len() >= 4) && at % SECTOR == 0).then_some(at)
}

fn is_table(bytes: &[u8]) -> bool {
    bytes.starts_with(&ENTRY)
}
/// An application begins with a header, a segment and its description (`esp_app_desc_t`), which a boot loader has not.
fn is_app(bytes: &[u8]) -> bool {
    bytes.first() == Some(&IMAGE) && bytes.get(0x20..0x24) == Some(&0xABCD_5432_u32.to_le_bytes())
}
/// Which application starts, as `boot_app0.bin` says it: a counter, and two sectors.
fn is_choice(bytes: &[u8]) -> bool {
    bytes.len() == 0x2000 && bytes.starts_with(&[1, 0, 0, 0])
}
/// Offset of the first partition of this type in a table: 0 with any application, or 1 and 0 with the choice between them.
fn partition(table: &[u8], kind: u8, sub: Option<u8>) -> Option<u64> {
    let entries = table.chunks(32).take_while(|entry| entry.starts_with(&ENTRY));
    let mut entries = entries.filter(|entry| entry.get(2) == Some(&kind) && sub.is_none_or(|sub| entry.get(3) == Some(&sub)));
    Some(u64::from(u32::from_le_bytes(entries.next()?.get(4..8)?.try_into().ok()?)))
}
/// What a file is by its contents, and where that goes.
fn by_contents(file: &Path, bytes: &[u8], table: Option<&[u8]>) -> Option<u64> {
    match () {
        () if is_table(bytes) => Some(TABLE as u64),
        () if is_choice(bytes) => Some(table.and_then(|table| partition(table, 1, Some(0))).unwrap_or(0xE000)),
        () if is_app(bytes) => Some(table.and_then(|table| partition(table, 0, None)).unwrap_or(0x1_0000)),
        // which chip it is for stands in its header. The ROM of the first two looks for it one sector later
        () if bytes.first() == Some(&IMAGE) && name_of(file).to_lowercase().contains("boot") => match bytes.get(12..14)? {
            [0 | 2, 0] => Some(0x1000),
            [18 | 23, 0] => Some(0x2000),
            _ => Some(0),
        },
        () => None,
    }
}

fn beside(list: &Path, file: &str) -> PathBuf {
    list.with_file_name("").join(file)
}
/// The `.bin` files of a folder. One that has everything in it stands for all.
fn programs_in(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = fs::read_dir(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    let mut files: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).filter(|file| ending(file) == "bin").collect();
    files.sort_unstable();
    if let Some(whole) = files.iter().find(|file| name_of(file).ends_with(MERGED)) {
        return Ok(vec![whole.clone()]);
    }
    if files.is_empty() { Err(format!("there is no program in {}", folder.display())) } else { Ok(files) }
}
const MERGED: &str = ".merged.bin";

fn read(file: &Path) -> Result<Vec<u8>, String> {
    fs::read(file).map_err(|error| format!("{}: {error}", file.display()))
}
fn piece(at: u64, file: PathBuf) -> Result<Piece, String> {
    let at = if at >= MAPPED { at % (1 << 24) } else { at };
    Ok(Piece { at: at as usize, bytes: read(&file)?, file })
}

/// The files that belong to a program, by their address, if there are several. Empty for a program in one file, which is loaded as it is.
/// `given` are files with or without an address, lists of files, and folders that have such a list.
pub fn gather(given: &[String]) -> Result<Vec<Piece>, String> {
    let mut files: Vec<(Option<u64>, PathBuf)> = Vec::new();
    let mut lists: Vec<(PathBuf, Vec<(u64, String)>)> = Vec::new();
    for text in given {
        let (at, file) = split(text);
        let file = PathBuf::from(file);
        if fs::is_dir(&file) {
            let own = LISTS.iter().filter_map(|name| Some((file.join(name), read_list(&file.join(name))?)));
            // a list may have come without its files, or with files that somebody has given other names
            let own: Vec<_> = own.filter(|(list, all)| all.iter().all(|(_, own)| fs::is_file(beside(list, own)))).collect();
            if own.is_empty() {
                files.extend(programs_in(&file)?.into_iter().map(|file| (None, file)));
            } else {
                lists.extend(own);
            }
        } else if let Some(list) = read_list(&file).filter(|_| at.is_none()) {
            lists.push((file, list));
        } else {
            files.push((at, file));
        }
    }
    if files.is_empty() {
        // the first that can be done is the one of the build tool
        let mut failed = String::new();
        for (list, entries) in &lists {
            let own: Result<Vec<Piece>, String> = entries.iter().map(|(at, file)| piece(*at, beside(list, file))).collect();
            match own {
                Ok(pieces) => return in_order(pieces),
                Err(why) => failed = format!("{} names a file that is not there: {why}", list.display()),
            }
        }
        return Err(if failed.is_empty() { "no file".into() } else { failed });
    }
    if let [(None, file)] = &files[..]
        && lists.is_empty()
    {
        let bytes = read(file)?;
        // a whole image has a table in it, and what is no application says itself where it goes
        let is_whole = !is_app(&bytes) || bytes.get(TABLE..).is_some_and(is_table);
        let others = if is_whole { Vec::new() } else { companions(file) };
        if others.is_empty() {
            let is_given = given.iter().any(|text| Path::new(text) == file);
            return if is_given { Ok(Vec::new()) } else { Ok(vec![piece(0, file.clone())?]) };
        }
        files.extend(others.into_iter().map(|file| (None, file)));
    }
    let folders: Vec<&Path> = files.iter().filter_map(|(_, file)| file.parent()).collect();
    for folder in folders {
        let own = LISTS.iter().map(|name| folder.join(name)).filter(|list| lists.iter().all(|(known, _)| known != list));
        let own: Vec<_> = own.filter_map(|list| Some((list.clone(), read_list(&list)?))).collect();
        lists.extend(own);
    }
    let contents: Vec<Vec<u8>> = files.iter().map(|(_, file)| read(file)).collect::<Result<_, _>>()?;
    let table = contents.iter().find(|bytes| is_table(bytes)).map(Vec::as_slice);
    let mut pieces = Vec::new();
    for ((at, file), bytes) in files.iter().zip(&contents) {
        if files.len() > 1 && ["hex", "elf", "uf2"].contains(&ending(file).as_str()) {
            return Err(format!("{} knows its own addresses, so nothing goes with it", file.display()));
        }
        let name = name_of(file);
        let entries = || lists.iter().flat_map(|(_, list)| list);
        let listed = || entries().find(|(_, own)| last(own).eq_ignore_ascii_case(&name)).map(|(at, _)| *at);
        let at = at.or_else(listed).or_else(|| in_name(file)).or_else(|| by_contents(file, bytes, table));
        let at = at.ok_or_else(|| format!("where in the flash does {name} go? Say it with the file: 0x10000={name}"))?;
        pieces.push(piece(at, file.clone())?);
    }
    in_order(pieces)
}

/// What the build tools leave beside an application: `x.ino.bootloader.bin` and `x.ino.partitions.bin` of Arduino, `bootloader.bin` and
/// `partitions.bin` of `PlatformIO`, and what a list names together with it.
fn companions(app: &Path) -> Vec<PathBuf> {
    let name = name_of(app);
    let folder = app.with_file_name("");
    for list in LISTS.map(|list| folder.join(list)) {
        let entries = read_list(&list).unwrap_or_default();
        if entries.iter().any(|(_, own)| last(own) == name) {
            let others = entries.iter().filter(|(_, own)| last(own) != name).map(|(_, own)| folder.join(own));
            let others: Vec<PathBuf> = others.collect();
            if others.iter().all(fs::is_file) {
                return others;
            }
        }
    }
    let stem = name.strip_suffix(".bin").unwrap_or(&name);
    let sets = [stem.to_owned() + ".", String::new()];
    let set = |start: &String| {
        let own = ["bootloader", "partitions", "boot_app0"].map(|kind| folder.join(format!("{start}{kind}.bin")));
        // the last one may be missing: then the first application starts
        own[..2].iter().all(fs::is_file).then(|| own.into_iter().filter(|file| fs::is_file(file)).collect())
    };
    sets.iter().find_map(set).unwrap_or_default()
}

fn in_order(mut pieces: Vec<Piece>) -> Result<Vec<Piece>, String> {
    pieces.sort_by_key(|piece| piece.at);
    for pair in pieces.windows(2) {
        let end = pair[0].at + pair[0].bytes.len();
        if end > pair[1].at {
            let [first, second] = [&pair[0], &pair[1]].map(|piece| format!("{} at {:#x}", name_of(&piece.file), piece.at));
            return Err(format!("{first} is {} bytes long and reaches into {second}", pair[0].bytes.len()));
        }
    }
    match pieces.last() {
        Some(last) if last.at + last.bytes.len() > LARGEST => {
            Err(format!("{} at {:#x} is behind the end of any flash", name_of(&last.file), last.at))
        }
        _ => Ok(pieces),
    }
}

/// The flash from its start on. What nothing was written to is erased.
pub fn image(pieces: &[Piece]) -> Vec<u8> {
    let mut image = vec![0xFF; pieces.iter().map(|piece| piece.at + piece.bytes.len()).max().unwrap_or(0)];
    for piece in pieces {
        image[piece.at..piece.at + piece.bytes.len()].copy_from_slice(&piece.bytes);
    }
    image
}
/// What the image is called: after the application, or the largest of them.
pub fn name(pieces: &[Piece]) -> String {
    let main = pieces.iter().max_by_key(|piece| (is_app(&piece.bytes), piece.bytes.len()));
    let stem = main.and_then(|piece| piece.file.file_stem()).map_or_default(|stem| stem.to_string_lossy().into_owned());
    format!("{}{MERGED}", stem.trim_end_matches(".merged"))
}
pub fn told(pieces: &[Piece]) -> Value {
    let one = |piece: &Piece| json!({ "at": format!("{:#x}", piece.at), "file": piece.file, "bytes": piece.bytes.len() });
    pieces.iter().map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let folder = host::temp_dir().join(format!("boardsim-pieces-{name}-{}", host::process_id()));
            std::fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }
        fn put(&self, name: &str, bytes: &[u8]) -> String {
            let file = self.0.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, bytes).unwrap();
            file.to_string_lossy().into_owned()
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn loader() -> Vec<u8> {
        let mut bytes = vec![0; 600];
        (bytes[0], bytes[12]) = (IMAGE, 5); // for an ESP32-C3
        bytes
    }
    fn app() -> Vec<u8> {
        let mut bytes = vec![7; 5000];
        bytes[0] = IMAGE;
        bytes[0x20..0x24].copy_from_slice(&0xABCD_5432_u32.to_le_bytes());
        bytes
    }
    /// nvs at 0x9000, otadata at 0xD000, the application at 0x20000.
    fn table() -> Vec<u8> {
        let entry = |kind: u8, sub: u8, at: u32| {
            let mut entry = vec![0xAA, 0x50, kind, sub];
            entry.extend(at.to_le_bytes());
            entry.resize(32, 0);
            entry
        };
        let mut table = [entry(1, 2, 0x9000), entry(1, 0, 0xD000), entry(0, 0x10, 0x2_0000)].concat();
        table.resize(0xC00, 0xFF);
        table
    }
    fn choice() -> Vec<u8> {
        let mut bytes = vec![0xFF; 0x2000];
        bytes[..4].copy_from_slice(&[1, 0, 0, 0]);
        bytes
    }
    fn places(given: &[String]) -> Vec<(usize, String)> {
        gather(given).unwrap().iter().map(|piece| (piece.at, name_of(&piece.file))).collect()
    }

    #[test]
    fn four_files_find_their_places_by_name() {
        let folder = Folder::new("name");
        // as somebody saves them who reads the addresses of a web flasher
        let given = [
            folder.put("10000-current.bin", &app()),
            folder.put("0-bootloader.bin", &loader()),
            folder.put("e000-boot.bin", &choice()),
            folder.put("8000-partitions.bin", &table()),
        ];
        let pieces = gather(&given).unwrap();
        assert_eq!(pieces.iter().map(|piece| piece.at).collect::<Vec<_>>(), [0, 0x8000, 0xE000, 0x1_0000]);
        let image = image(&pieces);
        assert_eq!((image.len(), image[0], image[600], image[0x8000]), (0x1_0000 + 5000, IMAGE, 0xFF, 0xAA));
        assert_eq!((name(&pieces).as_str(), image[0x1_0000 + 4999]), ("10000-current.merged.bin", 7));
        for (name, at) in
            [("app_0x210000.bin", Some(0x21_0000)), ("2024-firmware.bin", None), ("firmware.bin", None), ("ada.bin", None)]
        {
            assert_eq!(in_name(Path::new(name)), at, "{name}");
        }
    }

    #[test]
    fn what_is_said_counts_most_and_then_a_list() {
        let folder = Folder::new("list");
        let main = folder.put("current.bin", &app());
        let first = folder.put("bootloader.bin", &loader());
        let list = json!({ "builds": [{ "chipFamily": "ESP32-C3", "parts": [
            { "path": "bootloader.bin", "offset": 0 }, { "path": "https://x.org/fw/current.bin?v=3", "offset": 0x3_0000 }] }] });
        let manifest = folder.put("manifest.json", list.to_string().as_bytes());
        assert_eq!(places(&[main.clone(), first.clone()]), [(0, "bootloader.bin".into()), (0x3_0000, "current.bin".into())]);
        assert_eq!(places(&[main.clone(), manifest, first.clone()])[1].0, 0x3_0000);
        assert_eq!(places(&[format!("0x50000={main}"), first.clone()])[1].0, 0x5_0000);
        // an STM32 has its flash at 0x08000000
        assert_eq!(places(&[format!("0x08004000={main}"), format!("0x08000000={first}")])[1].0, 0x4000);
        let error = gather(&[format!("0x100={main}"), format!("0={first}")]).unwrap_err();
        assert!(error.contains("bootloader.bin at 0x0 is 600 bytes long and reaches into current.bin at 0x100"), "{error}");
        let other = folder.put("logo.bin", b"what is this");
        assert!(gather(&[main, other]).unwrap_err().contains("where in the flash does logo.bin go"));
    }

    #[test]
    fn a_build_folder_is_enough() {
        let folder = Folder::new("build");
        folder.put("bootloader/bootloader.bin", &loader());
        folder.put("partition_table/partition-table.bin", &table());
        let main = folder.put("main.bin", &app());
        let lines = "--flash_mode dio --flash_size 2MB\n0x0 bootloader/bootloader.bin\n0x20000 main.bin\n0x8000 partition_table/partition-table.bin\n";
        let list = folder.put("flash_args", lines.as_bytes());
        let all = [(0, "bootloader.bin".into()), (0x8000, "partition-table.bin".into()), (0x2_0000, "main.bin".into())];
        assert_eq!(places(&[folder.0.to_string_lossy().into_owned()]), all);
        assert_eq!(places(&[list]), all);
        assert_eq!(places(&[main]), all, "the application alone finds the others");
        let empty = Folder::new("nothing");
        let given = empty.0.to_string_lossy().into_owned();
        assert!(gather(std::slice::from_ref(&given)).unwrap_err().contains("no program"));
        // no list, but names that say it; and one that has all of it already
        empty.put("0-bootloader.bin", &loader());
        empty.put("10000-current.bin", &app());
        assert_eq!(
            places(std::slice::from_ref(&given)),
            [(0, "0-bootloader.bin".into()), (0x1_0000, "10000-current.bin".into())]
        );
        assert!(is_program(&empty.0) && is_program(&folder.0));
        empty.put("x.ino.merged.bin", &[1, 2, 3]);
        let whole = gather(&[given]).unwrap();
        assert_eq!((name(&whole).as_str(), image(&whole)), ("x.ino.merged.bin", vec![1, 2, 3]));
        empty.put("x.kicad_pro", b"{}");
        assert!(!is_program(&empty.0), "that is a board");
    }

    #[test]
    fn what_a_file_holds_says_where_it_goes() {
        let folder = Folder::new("holds");
        folder.put("blink.ino.bootloader.bin", &loader());
        folder.put("blink.ino.partitions.bin", &table());
        let main = folder.put("blink.ino.bin", &app());
        let found = places(std::slice::from_ref(&main));
        assert_eq!(found.iter().map(|(at, _)| *at).collect::<Vec<_>>(), [0, 0x8000, 0x2_0000], "the table knows the application");
        let choice = folder.put("boot_app0.bin", &choice());
        let table = folder.0.join("blink.ino.partitions.bin").to_string_lossy().into_owned();
        assert_eq!(places(&[main, choice, table])[1], (0xD000, "boot_app0.bin".into()));
        // the first ESP32 has its boot loader one sector later
        let mut old = loader();
        old[12] = 0;
        assert_eq!(by_contents(Path::new("bootloader.bin"), &old, None), Some(0x1000));
        // one file that is complete, or of another chip, is loaded as it is
        let mut whole = image(&gather(&[folder.0.join("blink.ino.bin").to_string_lossy().into_owned()]).unwrap());
        whole[0x20..0x24].copy_from_slice(&0xABCD_5432_u32.to_le_bytes());
        for (name, bytes) in [("whole.bin", whole), ("stm32.bin", vec![0, 0x50, 0, 0x20]), ("x.uf2", b"UF2\n".to_vec())] {
            assert_eq!(gather(&[folder.put(name, &bytes)]).unwrap(), [], "{name}");
        }
    }
}
