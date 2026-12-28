//! Packs the text files of Project `IceStorm` into `data/chipdb.bin`. Needed only when `IceStorm` learns something new:
//!
//!     cargo run --release -p ice40 --example pack_chipdb -- /usr/share/fpga-icestorm/chipdb library/models/ice40/data/chipdb.bin
//!
//! Tiles with the same wires and the same switches become one kind. For every tile there is a list with one link per
//! wire: "a new net", or "the same net as wire w of the tile at this offset", which comes earlier in the row by row order.
//! These lists repeat all over the chip, so only a few dozen are stored. `tests/chipdb.rs` compares the result with the
//! text files wire by wire and switch by switch.
#![allow(clippy::needless_for_each)] // shorter for lists of bytes
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Debug;

const DEVICES: [&str; 6] = ["384", "1k", "lm4k", "8k", "5k", "u4k"];
const MAGIC: &[u8] = b"ice40db1";
const LINK_WIRE_BITS: u32 = 9;

type Place = (u8, u8);
type Failure = Box<dyn std::error::Error>;

/// Collects equal things once.
struct Table<T>(Vec<T>, HashMap<T, usize>);

impl<T: Clone + Eq + std::hash::Hash> Table<T> {
    fn new() -> Self {
        Self(Vec::new(), HashMap::new())
    }
    fn index(&mut self, item: &T) -> usize {
        if let Some(index) = self.1.get(item) {
            return *index;
        }
        self.0.push(item.clone());
        self.1.insert(item.clone(), self.0.len() - 1);
        self.0.len() - 1
    }
}

#[derive(Default)]
struct Out(Vec<u8>);

impl Out {
    fn number(&mut self, mut value: usize) {
        while value >= 0x80 {
            self.0.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }
}

/// A switch as in the text: bits, destination net, options with their source nets.
struct RawSwitch {
    bits: Vec<usize>,
    dst: u32,
    options: Vec<(u8, u32)>,
}

#[derive(Default)]
struct Chip {
    width: u8,
    height: u8,
    classes: BTreeMap<Place, String>,
    /// Wire names and nets of each tile, by name.
    wires: HashMap<Place, BTreeMap<String, u32>>,
    switches: HashMap<Place, Vec<RawSwitch>>,
    /// Function bits per class of tile.
    functions: HashMap<String, Vec<(String, Vec<usize>)>>,
    /// The other sections: header fields and lines.
    sections: Vec<(Vec<String>, Vec<Vec<String>>)>,
}

/// `B3[17]` is row 3, column 17.
fn bit(text: &str) -> Result<usize, Failure> {
    let (row, column) = text.trim_start_matches('B').trim_end_matches(']').split_once('[').ok_or("bad bit")?;
    Ok(row.parse::<usize>()? * 64 + column.parse::<usize>()?)
}

fn parse(text: &str) -> Result<Chip, Failure> {
    let mut chip = Chip::default();
    let mut header: Vec<&str> = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let Some(first) = fields.first() else { continue };
        if first.starts_with('#') {
            continue;
        }
        if let Some(section) = first.strip_prefix('.') {
            header = fields;
            header[0] = section;
            match section {
                "device" => (chip.width, chip.height) = (header[2].parse()?, header[3].parse()?),
                "net" => {}
                "buffer" | "routing" => {
                    let place = (header[1].parse()?, header[2].parse()?);
                    let bits = header[4..].iter().map(|b| bit(b)).collect::<Result<_, _>>()?;
                    let switch = RawSwitch { bits, dst: header[3].parse()?, options: Vec::new() };
                    chip.switches.entry(place).or_default().push(switch);
                }
                _ if section.ends_with("_tile_bits") => {
                    chip.functions.insert(section.trim_end_matches("_tile_bits").to_string(), Vec::new());
                }
                _ if section.ends_with("_tile") => {
                    chip.classes.insert((header[1].parse()?, header[2].parse()?), section.trim_end_matches("_tile").to_string());
                }
                _ => chip.sections.push((header.iter().map(ToString::to_string).collect(), Vec::new())),
            }
            continue;
        }
        match header[0] {
            "net" => {
                let place = (fields[0].parse()?, fields[1].parse()?);
                chip.wires.entry(place).or_default().insert(fields[2].to_string(), header[1].parse()?);
            }
            "buffer" | "routing" => {
                let place = (header[1].parse()?, header[2].parse()?);
                let switch = chip.switches.get_mut(&place).and_then(|s| s.last_mut()).ok_or("option without a switch")?;
                switch.options.push((u8::from_str_radix(fields[0], 2)?, fields[1].parse()?));
            }
            section if section.ends_with("_tile_bits") => {
                let bits = fields[1..].iter().map(|b| bit(b)).collect::<Result<_, _>>()?;
                let class = chip.functions.get_mut(section.trim_end_matches("_tile_bits")).ok_or("bits without a class")?;
                class.push((fields[0].to_string(), bits));
            }
            _ => {
                let section = chip.sections.last_mut().ok_or("line without a section")?;
                section.1.push(fields.iter().map(ToString::to_string).collect());
            }
        }
    }
    Ok(chip)
}

struct Packer {
    strings: Table<String>,
    kinds: Table<Vec<u8>>,
    offsets: Table<(i8, i8)>,
    links: Table<Vec<u16>>,
    devices: Vec<u8>,
}

impl Packer {
    fn string(&mut self, out: &mut Out, text: &str) {
        let index = self.strings.index(&text.to_string());
        out.number(index);
    }

    /// The kinds of all tiles: tiles with the same wires and the same bit patterns, if one naming fits them all.
    fn kinds(&mut self, chip: &Chip) -> Result<HashMap<Place, usize>, Failure> {
        let mut groups: BTreeMap<_, Vec<Place>> = BTreeMap::new();
        for (place, class) in &chip.classes {
            let wires: Vec<&String> = chip.wires[place].keys().collect();
            let shape: Vec<_> =
                chip.switches[place].iter().map(|s| (&s.bits, s.options.iter().map(|o| o.0).collect::<Vec<_>>())).collect();
            groups.entry((class, wires, shape)).or_default().push(*place);
        }
        let mut result = HashMap::new();
        for ((class, wires, shape), places) in &groups {
            let mut out = Out::default();
            self.string(&mut out, class);
            out.number(wires.len());
            for wire in wires {
                self.string(&mut out, wire);
            }
            // Several wires of a tile may be one net; the right name is one that fits in every tile of the kind.
            let name = |net_in: &dyn Fn(&Place) -> u32| -> Result<usize, Failure> {
                let mut fitting: Option<BTreeSet<usize>> = None;
                for place in places {
                    let net = net_in(place);
                    let here: BTreeSet<usize> =
                        chip.wires[place].values().enumerate().filter(|(_, n)| **n == net).map(|(i, _)| i).collect();
                    fitting = Some(fitting.map_or_else(|| here.clone(), |f| f.intersection(&here).copied().collect()));
                }
                fitting.and_then(|f| f.first().copied()).ok_or_else(|| format!("no common name in {class}").into())
            };
            out.number(shape.len());
            for (index, (bits, patterns)) in shape.iter().enumerate() {
                out.number(name(&|p| chip.switches[p][index].dst)?);
                out.number(bits.len());
                bits.iter().for_each(|b| out.number(*b));
                out.number(patterns.len());
                for (option, pattern) in patterns.iter().enumerate() {
                    out.0.push(*pattern);
                    out.number(name(&|p| chip.switches[p][index].options[option].1)?);
                }
            }
            let functions = &chip.functions[*class];
            out.number(functions.len());
            for (name, bits) in functions {
                self.string(&mut out, name);
                out.number(bits.len());
                bits.iter().for_each(|b| out.number(*b));
            }
            let kind = self.kinds.index(&out.0);
            result.extend(places.iter().map(|p| (*p, kind)));
        }
        Ok(result)
    }

    /// One link per wire of a tile, see the top of this file.
    fn links_of(&mut self, chip: &Chip, seen: &mut HashMap<u32, Vec<Place>>, place: Place) -> Result<usize, Failure> {
        let wires = &chip.wires[&place];
        let mut own: HashMap<u32, usize> = HashMap::new();
        let mut list = Vec::new();
        for (index, net) in wires.values().enumerate() {
            let earlier = own.get(net).map(|wire| ((0, 0), *wire)).or_else(|| {
                let distance = |p: &Place| (p.0.abs_diff(place.0) + p.1.abs_diff(place.1), *p);
                let from = seen.get(net)?.iter().min_by_key(|p| distance(p))?;
                let wire = chip.wires[from].values().position(|n| n == net)?;
                Some(((from.0 as i8 - place.0 as i8, from.1 as i8 - place.1 as i8), wire))
            });
            own.entry(*net).or_insert(index);
            let link = earlier.map_or(0, |(offset, wire)| (self.offsets.index(&offset) + 1) << LINK_WIRE_BITS | wire);
            list.push(u16::try_from(link)?);
        }
        for net in own.keys() {
            seen.entry(*net).or_default().push(place);
        }
        Ok(self.links.index(&list))
    }

    fn device(&mut self, name: &str, chip: &Chip) -> Result<(), Failure> {
        let kinds = self.kinds(chip)?;
        let mut out = Out::default();
        self.string(&mut out, name);
        out.0.extend([chip.width, chip.height]);
        let mut seen = HashMap::new();
        for y in 0..chip.height {
            for x in 0..chip.width {
                let Some(kind) = kinds.get(&(x, y)) else {
                    out.number(0);
                    continue;
                };
                out.number(kind + 1);
                let links = self.links_of(chip, &mut seen, (x, y))?;
                out.number(links);
            }
        }
        let sections = |name: &str| chip.sections.iter().filter(move |s| s.0[0] == name).collect::<Vec<_>>();
        let packages = sections("pins");
        out.number(packages.len());
        for (header, pins) in packages {
            self.string(&mut out, &header[1]);
            out.number(pins.len());
            for pin in pins {
                self.string(&mut out, &pin[0]);
                out.0.extend(numbers(&pin[1..])?);
            }
        }
        for name in ["gbufin", "gbufpin", "ieren", "colbuf"] {
            let lines: Vec<_> = sections(name).into_iter().flat_map(|s| &s.1).collect();
            out.number(lines.len());
            for line in lines {
                out.0.extend(numbers(line)?);
            }
        }
        let bits: Vec<_> = sections("extra_bits").into_iter().flat_map(|s| &s.1).collect();
        out.number(bits.len());
        for line in bits {
            self.string(&mut out, &line[0]);
            out.0.push(line[1].parse()?);
            out.number(line[2].parse()?);
            out.number(line[3].parse()?);
        }
        let cells = sections("extra_cell");
        out.number(cells.len());
        for (header, lines) in cells {
            // `.extra_cell X Y Z TYPE`, some without Z
            self.string(&mut out, header.last().ok_or("cell without a type")?);
            out.0.extend(numbers(&header[1..3])?);
            let lines: Vec<_> = lines.iter().filter(|l| l[0] != "LOCKED").collect();
            out.number(lines.len());
            for line in lines {
                self.string(&mut out, &line[0]);
                out.0.extend(numbers(&line[1..3])?);
                self.string(&mut out, &line[3]);
            }
        }
        self.devices.extend(out.0);
        Ok(())
    }

    fn finish(self, count: usize) -> Vec<u8> {
        let mut out = Out(MAGIC.to_vec());
        out.number(self.strings.0.len());
        for text in &self.strings.0 {
            out.number(text.len());
            out.0.extend(text.bytes());
        }
        out.number(self.kinds.0.len());
        self.kinds.0.iter().for_each(|k| out.0.extend(k));
        out.number(self.offsets.0.len());
        self.offsets.0.iter().for_each(|(dx, dy)| out.0.extend([*dx as u8, *dy as u8]));
        out.number(self.links.0.len());
        for list in &self.links.0 {
            out.number(list.len());
            list.iter().for_each(|link| out.0.extend(link.to_le_bytes()));
        }
        eprintln!("{} names, {} kinds of tile, {} link lists", self.strings.0.len(), self.kinds.0.len(), self.links.0.len());
        out.number(count);
        out.0.extend(self.devices);
        out.0
    }
}

fn numbers<S: AsRef<str> + Debug>(fields: &[S]) -> Result<Vec<u8>, Failure> {
    fields.iter().map(|f| f.as_ref().parse().map_err(|e| format!("{fields:?}: {e}").into())).collect()
}

fn main() -> Result<(), Failure> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [from, to] = &arguments[..] else { return Err("usage: pack_chipdb CHIPDB_FOLDER OUTPUT_FILE".into()) };
    let mut packer =
        Packer { strings: Table::new(), kinds: Table::new(), offsets: Table::new(), links: Table::new(), devices: Vec::new() };
    for name in DEVICES {
        let chip = parse(&std::fs::read_to_string(format!("{from}/chipdb-{name}.txt"))?)?;
        packer.device(name, &chip)?;
    }
    let data = packer.finish(DEVICES.len());
    eprintln!("{} bytes", data.len());
    std::fs::write(to, data)?;
    Ok(())
}
