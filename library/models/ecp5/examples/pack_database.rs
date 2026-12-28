//! Packs the bit database of Project Trellis into `data/ecp5.bin`.
//!
//! `cargo run -p ecp5 --example pack_database -- <folder with devices.json and ECP5>`
//!
//! The database is under the licence of Project Trellis, see `data/README`. All numbers are little endian; `src/database.rs`
//! reads the result.
#![allow(clippy::unwrap_used)]
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

/// The package names as the maker's datasheet has them come from the part; these are Trellis' names.
const DEVICES: [&str; 4] = ["LFE5U-12F", "LFE5U-25F", "LFE5U-45F", "LFE5U-85F"];

#[derive(Default)]
struct Out {
    bytes: Vec<u8>,
    names: BTreeMap<String, u16>,
    list: Vec<String>,
}

impl Out {
    fn u8(&mut self, value: usize) {
        self.bytes.push(u8::try_from(value).unwrap());
    }
    fn u16(&mut self, value: usize) {
        self.bytes.extend(u16::try_from(value).unwrap().to_le_bytes());
    }
    fn u32(&mut self, value: u32) {
        self.bytes.extend(value.to_le_bytes());
    }
    fn name(&mut self, name: &str) {
        let next = u16::try_from(self.list.len()).unwrap();
        let number = *self.names.entry(name.to_string()).or_insert_with(|| {
            self.list.push(name.to_string());
            next
        });
        self.u16(usize::from(number));
    }
    /// `F12B3` or `!F12B3`, or `-` for none.
    fn bits(&mut self, words: &[&str]) {
        let bits: Vec<&str> = words.iter().copied().filter(|word| *word != "-").collect();
        self.u8(bits.len());
        for bit in bits {
            let (inverted, place) = bit.strip_prefix('!').map_or((0, bit), |rest| (1, rest));
            let (frame, bit) = place.strip_prefix('F').unwrap().split_once('B').unwrap();
            let (frame, bit): (usize, usize) = (frame.parse().unwrap(), bit.parse().unwrap());
            assert!(frame < 256 && bit < 64);
            self.u16(inverted << 15 | bit << 8 | frame);
        }
    }
}

fn json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}
fn number(value: &Value) -> usize {
    usize::try_from(value.as_u64().unwrap()).unwrap()
}

/// One `bits.db`: muxes, words, enums and fixed connections.
fn tile_type(out: &mut Out, name: &str, text: &str) {
    let mut kinds: BTreeMap<&str, Vec<Vec<Vec<&str>>>> = BTreeMap::new();
    let mut current: Option<&mut Vec<Vec<&str>>> = None;
    for line in text.lines() {
        let words: Vec<&str> = line.split('#').next().unwrap_or_default().split_whitespace().collect();
        let Some(first) = words.first() else { continue };
        if first.starts_with('.') {
            let list = kinds.entry(first).or_default();
            list.push(vec![words[1..].to_vec()]);
            current = list.last_mut();
        } else if let Some(entry) = &mut current {
            entry.push(words);
        }
    }
    out.name(name);
    let mut take = |kind: &str| kinds.remove(kind).unwrap_or_default();
    let (muxes, words, enums, fixed) = (take(".mux"), take(".config"), take(".config_enum"), take(".fixed_conn"));
    assert!(kinds.is_empty(), "{name} has {:?}", kinds.keys());
    out.u16(muxes.len());
    for mux in muxes {
        out.name(mux[0][0]);
        out.u16(mux.len() - 1);
        for arc in &mux[1..] {
            out.name(arc[0]);
            out.bits(&arc[1..]);
        }
    }
    out.u16(words.len());
    for word in words {
        out.name(word[0][0]);
        let default = word[0].get(1).copied().unwrap_or("");
        out.u16(word.len() - 1);
        for (index, bits) in word[1..].iter().enumerate() {
            // as in the database: the first line and the first digit belong to bit 0
            out.u8(usize::from(default.as_bytes().get(index) == Some(&b'1')));
            out.bits(bits);
        }
    }
    out.u16(enums.len());
    for list in enums {
        out.name(list[0][0]);
        out.name(list[0].get(1).copied().unwrap_or(""));
        out.u16(list.len() - 1);
        for option in &list[1..] {
            out.name(option[0]);
            out.bits(&option[1..]);
        }
    }
    out.u16(fixed.len());
    for connection in fixed {
        out.name(connection[0][0]);
        out.name(connection[0][1]);
    }
}

/// The R12C34 in the name of a tile.
fn place(name: &str) -> (usize, usize) {
    let digits = |text: &str| text.chars().take_while(char::is_ascii_digit).collect::<String>();
    for (at, _) in name.match_indices('R') {
        let row = digits(&name[at + 1..]);
        let rest = &name[at + 1 + row.len()..];
        if let (Ok(row), Some(rest)) = (row.parse(), rest.strip_prefix('C')) {
            if let Ok(column) = digits(rest).parse() {
                return (row, column);
            }
        }
    }
    panic!("no place in {name}");
}

fn device(out: &mut Out, folder: &Path, name: &str, info: &Value, types: &[String]) {
    let at = |key: &str| number(&info[key]);
    out.name(name);
    out.u32(u32::from_str_radix(info["idcode"].as_str().unwrap().trim_start_matches("0x"), 16).unwrap());
    for key in ["frames", "bits_per_frame", "pad_bits_before_frame", "pad_bits_after_frame", "max_row", "max_col"] {
        out.u16(at(key));
    }
    let folder = folder.join("ECP5").join(name);
    let grid = json(&folder.join("tilegrid.json"));
    let grid = grid.as_object().unwrap();
    out.u16(grid.len());
    for (tile, info) in grid {
        let (row, column) = place(tile);
        out.u16(types.iter().position(|t| info["type"] == **t).unwrap());
        out.u8(row);
        out.u8(column);
        for key in ["start_frame", "start_bit", "cols", "rows"] {
            out.u16(number(&info[key]));
        }
    }
    let globals = json(&folder.join("globals.json"));
    for quadrant in ["UL", "UR", "LL", "LR"] {
        for key in ["x0", "x1", "y0", "y1"] {
            out.u8(number(&globals["quadrants"][quadrant][key]));
        }
    }
    let taps = globals["taps"].as_object().unwrap();
    out.u8(taps.len());
    for (column, tap) in taps {
        out.u8(column[1..].parse().unwrap());
        for key in ["lx0", "lx1", "rx0", "rx1"] {
            out.u8(number(&tap[key]));
        }
    }
    let spines = globals["spines"].as_object().unwrap();
    out.u8(spines.len());
    for (place, spine) in spines {
        out.u8(["UL", "UR", "LL", "LR"].iter().position(|q| *q == &place[..2]).unwrap());
        out.u8(place[2..].parse().unwrap());
        out.u8(number(&spine["x"]));
        out.u8(number(&spine["y"]));
    }
    let pads = json(&folder.join("iodb.json"));
    let list = pads["pio_metadata"].as_array().unwrap();
    out.u16(list.len());
    for pad in list {
        out.u8(number(&pad["row"]));
        out.u8(number(&pad["col"]));
        out.u8(usize::from(pad["pio"].as_str().unwrap().as_bytes()[0] - b'A'));
        out.u8(number(&pad["bank"]));
        out.name(pad["function"].as_str().unwrap_or(""));
    }
    let packages = pads["packages"].as_object().unwrap();
    out.u8(packages.len());
    for (package, pins) in packages {
        out.name(package);
        let pins = pins.as_object().unwrap();
        out.u16(pins.len());
        for (pin, pad) in pins {
            out.name(pin);
            out.u8(number(&pad["row"]));
            out.u8(number(&pad["col"]));
            out.u8(usize::from(pad["pio"].as_str().unwrap().as_bytes()[0] - b'A'));
        }
    }
}

fn main() {
    let folder = std::env::args().nth(1).expect("the folder of the Trellis database");
    let folder = Path::new(&folder);
    let devices = json(&folder.join("devices.json"));
    let devices = &devices["families"]["ECP5"]["devices"];
    // only the types that these devices have; the others belong to the serial transceivers of the larger family
    let mut types: Vec<String> = Vec::new();
    for name in DEVICES {
        let grid = json(&folder.join("ECP5").join(name).join("tilegrid.json"));
        types.extend(grid.as_object().unwrap().values().map(|tile| tile["type"].as_str().unwrap().to_string()));
    }
    types.sort();
    types.dedup();
    let mut out = Out::default();
    out.u16(types.len());
    for name in &types {
        let file = folder.join("ECP5/tiledata").join(name).join("bits.db");
        tile_type(&mut out, name, &std::fs::read_to_string(file).unwrap_or_default());
    }
    out.u8(DEVICES.len());
    for name in DEVICES {
        device(&mut out, folder, name, &devices[name], &types);
    }
    let mut file = b"ECP5DB01".to_vec();
    file.extend(u16::try_from(out.list.len()).unwrap().to_le_bytes());
    for name in &out.list {
        file.push(u8::try_from(name.len()).unwrap());
        file.extend(name.as_bytes());
    }
    file.extend(&out.bytes);
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/ecp5.bin");
    std::fs::write(&target, &file).unwrap();
    println!("{}: {} bytes, {} names, {} kinds of tiles", target.display(), file.len(), out.list.len(), types.len());
}
