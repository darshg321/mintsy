//! What every bit of an ECP5 bitstream means, and how its wires are called: the database of Project Trellis, packed by
//! `examples/pack_database.rs`.
//!
//! A chip is a grid of tiles, several to a place. The kind of a tile says which of its bits choose the source of a wire
//! (`Mux`), hold a number (`Word`) or select a mode (`Choice`), and which wires are joined for good. A wire is called after
//! the place it belongs to: `N1_V01S0100` in a tile at row 10 is `V01S0100` of row 9.
use std::collections::BTreeMap;
use std::sync::OnceLock;

static PACKED: &[u8] = include_bytes!("../data/ecp5.bin");

/// Number of a name.
pub type Name = u16;

/// The bits that select something: `inverted << 15 | bit << 8 | frame`, places within the tile.
pub type Bits = Box<[u16]>;

pub struct Mux {
    pub sink: Name,
    /// Source and what selects it. One without bits is the source when nothing is selected.
    pub arcs: Vec<(Name, Bits)>,
}
pub struct Word {
    pub name: Name,
    /// For each bit of the number, lowest first.
    pub bits: Vec<Bits>,
}
pub struct Choice {
    pub name: Name,
    pub options: Vec<(Name, Bits)>,
}
pub struct TileKind {
    pub name: Name,
    pub muxes: Vec<Mux>,
    pub words: Vec<Word>,
    pub choices: Vec<Choice>,
}

/// Where a name from the database points to, seen from a tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Way {
    /// Rows down and columns to the right.
    pub rows: i8,
    pub columns: i8,
    pub name: Name,
    /// It belongs to the whole chip and not to a place.
    pub is_global: bool,
    /// Only on chips of this size: the first two digits of 25K, 45K and 85K. 0 for all.
    pub size: u8,
}

/// Something that can drive a wire, found by the name of the wire: the kind of tile that has it, and where the wire lies as
/// seen from there.
#[derive(Debug, Clone, Copy)]
pub enum Driver {
    /// A mux by its number in the kind of tile.
    Mux(u16),
    /// A wire that is joined to it.
    Fixed(Name),
}

pub struct Tile {
    pub kind: u16,
    pub row: u8,
    pub column: u8,
    pub frame: u16,
    pub bit: u16,
}

/// The clock network: which tap serves a column, and where the spine of a tap lies.
pub struct Tap {
    pub column: u8,
    /// Columns that its left and its right side serve.
    pub left: [u8; 2],
    pub right: [u8; 2],
}
#[derive(Debug, Clone, Copy)]
pub struct Quadrant {
    pub columns: [u8; 2],
    pub rows: [u8; 2],
}
pub struct Spine {
    pub quadrant: u8,
    pub tap: u8,
    pub column: u8,
    pub row: u8,
}
pub const QUADRANTS: [&str; 4] = ["UL", "UR", "LL", "LR"];

/// An IO pad: `PIOA` to `PIOD` of a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pio {
    pub row: u8,
    pub column: u8,
    /// 0 to 3 for A to D.
    pub letter: u8,
}
pub struct Pad {
    pub pio: Pio,
    pub bank: u8,
    /// Its second use, as in the pin list of the maker.
    pub function: Name,
}

pub struct Device {
    pub name: &'static str,
    pub idcode: u32,
    pub frames: usize,
    pub bits: usize,
    pub pad_before: usize,
    pub pad_after: usize,
    pub rows: u8,
    pub columns: u8,
    pub tiles: Vec<Tile>,
    /// The tiles of each place, `row * columns + column`.
    at: Vec<Vec<u16>>,
    pub quadrants: [Quadrant; 4],
    pub taps: Vec<Tap>,
    pub spines: Vec<Spine>,
    pub pads: Vec<Pad>,
    /// Pads by package and pin.
    pub packages: Vec<(&'static str, BTreeMap<&'static str, Pio>)>,
    pub size: u8,
}

pub struct Database {
    names: Vec<&'static str>,
    numbers: BTreeMap<&'static str, Name>,
    pub ways: Vec<Way>,
    pub kinds: Vec<TileKind>,
    /// By the name of the driven wire.
    drivers: Vec<Vec<(u16, Way, Driver)>>,
    pub devices: Vec<Device>,
}

/// Reads the packed numbers. The file belongs to the program, so an end that comes too early is not looked for: it reads as 0.
struct Reader {
    at: usize,
}

impl Reader {
    fn u8(&mut self) -> u8 {
        self.at += 1;
        PACKED.get(self.at - 1).copied().unwrap_or(0)
    }
    fn u16(&mut self) -> u16 {
        u16::from(self.u8()) | u16::from(self.u8()) << 8
    }
    fn u32(&mut self) -> u32 {
        u32::from(self.u16()) | u32::from(self.u16()) << 16
    }
    fn text(&mut self) -> &'static str {
        let length = usize::from(self.u8());
        let text = PACKED.get(self.at..self.at + length).unwrap_or_default();
        self.at += length;
        std::str::from_utf8(text).unwrap_or_default()
    }
    fn bits(&mut self) -> Bits {
        (0..self.u8()).map(|_| self.u16()).collect()
    }
    fn many<T>(&mut self, count: u16, mut one: impl FnMut(&mut Self) -> T) -> Vec<T> {
        (0..count).map(|_| one(self)).collect()
    }
}

pub fn database() -> &'static Database {
    static DATABASE: OnceLock<Database> = OnceLock::new();
    DATABASE.get_or_init(Database::read)
}

impl Database {
    fn read() -> Self {
        let mut reader = Reader { at: 8 };
        let count = reader.u16();
        let mut names = reader.many(count, Reader::text);
        let mut numbers: BTreeMap<&'static str, Name> = names.iter().enumerate().map(|(i, name)| (*name, i as Name)).collect();
        let ways: Vec<Way> = (0..names.len())
            .map(|index| {
                let (mut way, rest) = way(names[index]);
                way.name = *numbers.entry(rest).or_insert_with(|| {
                    names.push(rest);
                    names.len() as Name - 1
                });
                way
            })
            .collect();
        let mut drivers: Vec<Vec<(u16, Way, Driver)>> = vec![Vec::new(); names.len()];
        let count = reader.u16();
        let kinds = (0..count).map(|kind| read_kind(&mut reader, &names, kind, &ways, &mut drivers)).collect();
        let count = u16::from(reader.u8());
        let devices = reader.many(count, |reader| read_device(reader, &names));
        Self { names, numbers, ways, kinds, drivers, devices }
    }

    pub fn name(&self, name: Name) -> &'static str {
        self.names.get(usize::from(name)).copied().unwrap_or_default()
    }
    pub fn number(&self, name: &str) -> Option<Name> {
        self.numbers.get(name).copied()
    }
    /// What can drive a wire of this name.
    pub fn drivers(&self, name: Name) -> &[(u16, Way, Driver)] {
        self.drivers.get(usize::from(name)).map_or(&[], Vec::as_slice)
    }
    /// The way that a name of the database stands for. Names that were only made by cutting off a way lead nowhere.
    pub fn way(&self, name: Name) -> Way {
        self.ways.get(usize::from(name)).copied().unwrap_or(Way { rows: 0, columns: 0, name, is_global: false, size: 0 })
    }
    pub fn by_idcode(&self, idcode: u32) -> Option<&Device> {
        self.devices.iter().find(|device| device.idcode == idcode)
    }
    pub fn by_name(&self, name: &str) -> Option<&Device> {
        self.devices.iter().find(|device| device.name == name)
    }
}

impl Device {
    /// The tiles at a place.
    pub fn at(&self, row: u8, column: u8) -> impl Iterator<Item = &Tile> {
        let index = usize::from(row) * usize::from(self.columns) + usize::from(column);
        self.at.get(index).into_iter().flatten().filter_map(|tile| self.tiles.get(usize::from(*tile)))
    }
    pub fn package(&self, name: &str) -> Option<&BTreeMap<&'static str, Pio>> {
        self.packages.iter().find(|package| package.0.eq_ignore_ascii_case(name)).map(|package| &package.1)
    }
    pub fn pad(&self, pio: Pio) -> Option<&Pad> {
        self.pads.iter().find(|pad| pad.pio == pio)
    }
    pub fn quadrant(&self, row: u8, column: u8) -> Option<u8> {
        let has = |range: [u8; 2], at: u8| (range[0]..=range[1]).contains(&at);
        self.quadrants.iter().position(|q| has(q.rows, row) && has(q.columns, column)).map(|index| index as u8)
    }
}

/// `N1E2_NAME`, `G_NAME`, `25K_NAME` and the rest of the name (`RoutingGraph::globalise_net_ecp5` of Project Trellis).
fn way(name: &'static str) -> (Way, &'static str) {
    let mut way = Way { rows: 0, columns: 0, name: 0, is_global: false, size: 0 };
    let mut rest = name;
    for (prefix, size) in [("25K_", 25), ("45K_", 45), ("85K_", 85)] {
        if let Some(cut) = rest.strip_prefix(prefix) {
            (rest, way.size) = (cut, size);
        }
    }
    if rest.starts_with("G_") {
        // these are drawn once in every column or row that they pass
        way.is_global = !["VPTX", "HPBX", "HPRX"].iter().any(|part| rest.contains(part));
        return (way, rest);
    }
    let Some((prefix, wire)) = rest.split_once('_') else { return (way, rest) };
    let mut left = prefix;
    let (mut rows, mut columns) = (0, 0);
    while let Some(direction) = left.chars().next() {
        let digits = left[1..].bytes().take_while(u8::is_ascii_digit).count();
        let Ok(steps) = left.get(1..1 + digits).unwrap_or_default().parse::<i8>() else { return (way, rest) };
        match direction {
            'N' => rows = -steps,
            'S' => rows = steps,
            'W' => columns = -steps,
            'E' => columns = steps,
            _ => return (way, rest),
        }
        left = &left[1 + digits..];
    }
    (way.rows, way.columns) = (rows, columns);
    (way, wire)
}

fn read_kind(
    reader: &mut Reader,
    names: &[&'static str],
    kind: u16,
    ways: &[Way],
    drivers: &mut [Vec<(u16, Way, Driver)>],
) -> TileKind {
    let mut drive = |sink: Name, driver: Driver| {
        if let Some(way) = ways.get(usize::from(sink))
            && let Some(list) = drivers.get_mut(usize::from(way.name))
        {
            list.push((kind, *way, driver));
        }
    };
    let name = reader.u16();
    let count = reader.u16();
    let muxes = reader.many(count, |reader| {
        let (sink, count) = (reader.u16(), reader.u16());
        Mux { sink, arcs: reader.many(count, |reader| (reader.u16(), reader.bits())) }
    });
    muxes.iter().enumerate().for_each(|(index, mux)| drive(mux.sink, Driver::Mux(index as u16)));
    let count = reader.u16();
    let words = reader.many(count, |reader| {
        let (name, count) = (reader.u16(), reader.u16());
        let bits = reader.many(count, |reader| {
            // the value of an erased chip, which the bits themselves give as well
            reader.u8();
            reader.bits()
        });
        Word { name, bits }
    });
    let count = reader.u16();
    let choices = reader.many(count, |reader| {
        let name = reader.u16();
        // the default, which is the option without bits or the one that all zeros give
        reader.u16();
        let count = reader.u16();
        Choice { name, options: reader.many(count, |reader| (reader.u16(), reader.bits())) }
    });
    for _ in 0..reader.u16() {
        let (sink, source) = (reader.u16(), reader.u16());
        // the test cell that sits at every place drives nothing in use
        if !names.get(usize::from(source)).is_some_and(|name| name.ends_with("_CIBTEST")) {
            drive(sink, Driver::Fixed(source));
        }
    }
    TileKind { name, muxes, words, choices }
}

fn read_device(reader: &mut Reader, names: &[&'static str]) -> Device {
    let text = |name: Name| names.get(usize::from(name)).copied().unwrap_or_default();
    let name = text(reader.u16());
    let idcode = reader.u32();
    let [frames, bits, pad_before, pad_after, last_row, last_column] = std::array::from_fn(|_| usize::from(reader.u16()));
    let (rows, columns) = (last_row + 1, last_column + 1);
    let count = reader.u16();
    let tiles = reader.many(count, |reader| {
        let (kind, row, column, frame, bit) = (reader.u16(), reader.u8(), reader.u8(), reader.u16(), reader.u16());
        // its size, which nobody needs
        reader.u32();
        Tile { kind, row, column, frame, bit }
    });
    let mut at = vec![Vec::new(); rows * columns];
    for (index, tile) in tiles.iter().enumerate() {
        if let Some(place) = at.get_mut(usize::from(tile.row) * columns + usize::from(tile.column)) {
            place.push(index as u16);
        }
    }
    let quadrants = std::array::from_fn(|_| Quadrant { columns: [reader.u8(), reader.u8()], rows: [reader.u8(), reader.u8()] });
    let count = u16::from(reader.u8());
    let taps = reader.many(count, |reader| Tap {
        column: reader.u8(),
        left: [reader.u8(), reader.u8()],
        right: [reader.u8(), reader.u8()],
    });
    let count = u16::from(reader.u8());
    let spines =
        reader.many(count, |reader| Spine { quadrant: reader.u8(), tap: reader.u8(), column: reader.u8(), row: reader.u8() });
    let pio = |reader: &mut Reader| Pio { row: reader.u8(), column: reader.u8(), letter: reader.u8() };
    let count = reader.u16();
    let pads = reader.many(count, |reader| Pad { pio: pio(reader), bank: reader.u8(), function: reader.u16() });
    let count = u16::from(reader.u8());
    let packages = reader.many(count, |reader| {
        let (name, count) = (text(reader.u16()), reader.u16());
        (name, reader.many(count, |reader| (text(reader.u16()), pio(reader))).into_iter().collect())
    });
    // the smallest one has the die of the next
    let size = match name {
        "LFE5U-45F" => 45,
        "LFE5U-85F" => 85,
        _ => 25,
    };
    let (rows, columns) = (rows as u8, columns as u8);
    Device {
        name,
        idcode,
        frames,
        bits,
        pad_before,
        pad_after,
        rows,
        columns,
        tiles,
        at,
        quadrants,
        taps,
        spines,
        pads,
        packages,
        size,
    }
}
