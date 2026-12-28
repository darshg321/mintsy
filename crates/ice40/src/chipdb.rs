//! The chip database: which configuration bit closes which routing switch, and which wires are the same piece of metal.
//!
//! The facts come from Project `IceStorm` (<https://github.com/YosysHQ/icestorm>, ISC licence, Claire Xenia Wolf and
//! contributors), packed by `examples/pack_chipdb.rs` into `data/chipdb.bin`. The chips are very regular, so the file
//! holds each kind of tile once, and per tile only which of its wires go on in which neighbour.
use std::sync::OnceLock;

static DATA: &[u8] = include_bytes!("../data/chipdb.bin");
pub const MAGIC: &[u8] = b"ice40db1";
/// Bits of a link that name the wire; the rest is the offset to the neighbour.
pub const LINK_WIRE_BITS: u32 = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Io,
    Logic,
    /// Lower and upper half of a block RAM.
    RamB,
    RamT,
    /// The four tiles of a multiplier.
    Dsp(u8),
    /// Entry to SPRAM, oscillators, LED driver, SPI and I2C.
    IpCon,
}

/// A buffer or routing switch: its bits choose what drives the wire `dst`.
#[derive(Debug)]
pub struct Switch {
    pub dst: u16,
    /// Positions as `row * 64 + column`, the first is the most significant bit of an option's pattern.
    pub bits: Vec<u16>,
    /// Pattern of the bits, wire that is connected.
    pub options: Vec<(u8, u16)>,
}

/// A configuration bit (or group of bits) with a meaning of its own, e.g. `NegClk`.
#[derive(Debug)]
pub struct Function {
    pub name: &'static str,
    pub bits: Vec<u16>,
}

/// One kind of tile.
#[derive(Debug)]
pub struct Kind {
    pub class: Class,
    /// Sorted by name.
    pub wires: Vec<&'static str>,
    pub switches: Vec<Switch>,
    pub functions: Vec<Function>,
}

impl Kind {
    pub fn wire(&self, name: &str) -> Option<usize> {
        self.wires.binary_search(&name).ok()
    }
    pub fn function(&self, name: &str) -> Option<&Function> {
        self.functions.iter().find(|f| f.name == name)
    }
}

/// Where a port of a special cell is: a wire of a tile, or a configuration bit of it.
#[derive(Debug, Clone, Copy)]
pub struct Port {
    pub name: &'static str,
    pub x: u8,
    pub y: u8,
    pub at: &'static str,
}

/// PLL, multiplier, oscillator and the like.
#[derive(Debug)]
pub struct Cell {
    pub kind: &'static str,
    pub x: u8,
    pub y: u8,
    pub ports: Vec<Port>,
}

impl Cell {
    pub fn port(&self, name: &str) -> Option<&Port> {
        self.ports.iter().find(|p| p.name == name)
    }
}

/// An IO block: tile and which of its two.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Pio {
    pub x: u8,
    pub y: u8,
    pub z: u8,
}

#[derive(Debug, Clone, Copy)]
pub struct ExtraBit {
    pub name: &'static str,
    pub bank: u8,
    pub x: u16,
    pub y: u16,
}

#[derive(Debug, Clone, Copy)]
struct Tile {
    kind: u16,
    /// Of its first wire in `Device::nets`.
    base: u32,
}

/// One chip. The die decides, not the package: an HX4K is an 8k die.
#[derive(Debug)]
pub struct Device {
    /// `384`, `1k`, `lm4k`, `8k`, `5k` or `u4k`.
    pub name: &'static str,
    pub width: u8,
    pub height: u8,
    tiles: Vec<Option<Tile>>,
    /// The net of every wire of every tile.
    nets: Vec<u32>,
    pub net_count: u32,
    pub packages: Vec<(&'static str, Vec<(&'static str, Pio)>)>,
    /// Tiles whose `fabout` drives a global net: x, y, net.
    pub gbufin: Vec<[u8; 3]>,
    /// Pads that can drive a global net.
    pub gbufpin: Vec<(Pio, u8)>,
    /// The tile that holds the input enable and pull-up bits of a pad.
    pub ieren: Vec<(Pio, Pio)>,
    /// Column buffers: x and y of the buffer, x and y of a tile it serves.
    pub colbuf: Vec<[u8; 4]>,
    pub extra_bits: Vec<ExtraBit>,
    pub cells: Vec<Cell>,
}

impl Device {
    fn tile(&self, x: u8, y: u8) -> Option<Tile> {
        if x >= self.width {
            return None;
        }
        *self.tiles.get(usize::from(y) * usize::from(self.width) + usize::from(x))?
    }
    pub fn kind(&self, x: u8, y: u8) -> Option<&'static Kind> {
        kinds().get(usize::from(self.tile(x, y)?.kind))
    }
    /// The nets of the wires of a tile, in the order of `Kind::wires`.
    pub fn tile_nets(&self, x: u8, y: u8) -> &[u32] {
        let Some(tile) = self.tile(x, y) else { return &[] };
        let count = kinds()[usize::from(tile.kind)].wires.len();
        &self.nets[tile.base as usize..tile.base as usize + count]
    }
    pub fn net(&self, x: u8, y: u8, wire: &str) -> Option<u32> {
        let wire = self.kind(x, y)?.wire(wire)?;
        self.tile_nets(x, y).get(wire).copied()
    }
    pub fn package(&self, name: &str) -> Option<&[(&'static str, Pio)]> {
        self.packages.iter().find(|p| p.0 == name).map(|p| p.1.as_slice())
    }
    /// All tiles there are, row by row.
    pub fn coordinates(&self) -> impl Iterator<Item = (u8, u8)> + '_ {
        (0..self.height).flat_map(|y| (0..self.width).map(move |x| (x, y))).filter(|(x, y)| self.tile(*x, *y).is_some())
    }
}

/// The die with this name, or `None`.
pub fn device(name: &str) -> Option<&'static Device> {
    devices().iter().find(|d| d.name == name)
}

pub fn devices() -> &'static [Device] {
    &database().devices
}

fn kinds() -> &'static [Kind] {
    &database().kinds
}

struct Database {
    kinds: Vec<Kind>,
    devices: Vec<Device>,
}

fn database() -> &'static Database {
    static LOADED: OnceLock<Database> = OnceLock::new();
    LOADED.get_or_init(|| read(DATA).unwrap_or(Database { kinds: Vec::new(), devices: Vec::new() }))
}

/// Little endian base 128 numbers and strings with their length in front.
struct Reader {
    data: &'static [u8],
    at: usize,
    strings: Vec<&'static str>,
}

impl Reader {
    fn bytes(&mut self, count: usize) -> Option<&'static [u8]> {
        let bytes = self.data.get(self.at..self.at + count)?;
        self.at += count;
        Some(bytes)
    }
    fn byte(&mut self) -> Option<u8> {
        self.bytes(1).map(|b| b[0])
    }
    fn number(&mut self) -> Option<usize> {
        let (mut value, mut shift) = (0, 0);
        loop {
            let byte = self.byte()?;
            value |= usize::from(byte & 0x7F) << shift;
            shift += 7;
            if byte < 0x80 {
                return Some(value);
            }
        }
    }
    fn name(&mut self) -> Option<&'static str> {
        let index = self.number()?;
        self.strings.get(index).copied()
    }
    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let count = self.number()?;
        (0..count).map(|_| item(self)).collect()
    }
    fn pio(&mut self) -> Option<Pio> {
        Some(Pio { x: self.byte()?, y: self.byte()?, z: self.byte()? })
    }
}

/// `None` when the file is damaged, which the tests rule out.
fn read(data: &'static [u8]) -> Option<Database> {
    let mut r = Reader { data, at: 0, strings: Vec::new() };
    if r.bytes(MAGIC.len())? != MAGIC {
        return None;
    }
    r.strings = r.list(|r| {
        let length = r.number()?;
        std::str::from_utf8(r.bytes(length)?).ok()
    })?;
    let kinds = r.list(read_kind)?;
    let offsets = r.list(|r| Some([r.byte()? as i8, r.byte()? as i8]))?;
    let links = r.list(|r| r.list(|r| Some(u16::from_le_bytes([r.byte()?, r.byte()?]))))?;
    let devices = r.list(|r| read_device(r, &kinds, &offsets, &links))?;
    Some(Database { kinds, devices })
}

fn read_kind(r: &mut Reader) -> Option<Kind> {
    let class = match r.name()? {
        "io" => Class::Io,
        "logic" => Class::Logic,
        "ramb" => Class::RamB,
        "ramt" => Class::RamT,
        "ipcon" => Class::IpCon,
        dsp => Class::Dsp(dsp.strip_prefix("dsp")?.parse().ok()?),
    };
    let wires = r.list(Reader::name)?;
    let bits = |r: &mut Reader| r.list(|r| Some(r.number()? as u16));
    let switches = r.list(|r| {
        let (dst, bits) = (r.number()? as u16, bits(r)?);
        Some(Switch { dst, bits, options: r.list(|r| Some((r.byte()?, r.number()? as u16)))? })
    })?;
    let functions = r.list(|r| Some(Function { name: r.name()?, bits: bits(r)? }))?;
    Some(Kind { class, wires, switches, functions })
}

fn read_device(r: &mut Reader, kinds: &[Kind], offsets: &[[i8; 2]], links: &[Vec<u16>]) -> Option<Device> {
    let (name, width, height) = (r.name()?, r.byte()?, r.byte()?);
    let mut tiles: Vec<Option<Tile>> = Vec::new();
    let mut nets: Vec<u32> = Vec::new();
    let mut net_count = 0;
    for y in 0..height {
        for x in 0..width {
            let kind = r.number()?;
            if kind == 0 {
                tiles.push(None);
                continue;
            }
            let base = nets.len() as u32;
            for link in links.get(r.number()?)? {
                let (offset, wire) = (usize::from(link >> LINK_WIRE_BITS), u32::from(link & ((1 << LINK_WIRE_BITS) - 1)));
                let net = if offset == 0 {
                    net_count += 1;
                    net_count - 1
                } else {
                    let [dx, dy] = *offsets.get(offset - 1)?;
                    let from = if (dx, dy) == (0, 0) {
                        base
                    } else {
                        let (x, y) = (x.checked_add_signed(dx)?, y.checked_add_signed(dy)?);
                        tiles.get(usize::from(y) * usize::from(width) + usize::from(x))?.as_ref()?.base
                    };
                    *nets.get((from + wire) as usize)?
                };
                nets.push(net);
            }
            if nets.len() - base as usize != kinds.get(kind - 1)?.wires.len() {
                return None;
            }
            tiles.push(Some(Tile { kind: (kind - 1) as u16, base }));
        }
    }
    Some(Device {
        name,
        width,
        height,
        tiles,
        nets,
        net_count,
        packages: r.list(|r| Some((r.name()?, r.list(|r| Some((r.name()?, r.pio()?)))?)))?,
        gbufin: r.list(|r| Some([r.byte()?, r.byte()?, r.byte()?]))?,
        gbufpin: r.list(|r| Some((r.pio()?, r.byte()?)))?,
        ieren: r.list(|r| Some((r.pio()?, r.pio()?)))?,
        colbuf: r.list(|r| Some([r.byte()?, r.byte()?, r.byte()?, r.byte()?]))?,
        extra_bits: r
            .list(|r| Some(ExtraBit { name: r.name()?, bank: r.byte()?, x: r.number()? as u16, y: r.number()? as u16 }))?,
        cells: r.list(|r| {
            let (kind, x, y) = (r.name()?, r.byte()?, r.byte()?);
            let ports = r.list(|r| Some(Port { name: r.name()?, x: r.byte()?, y: r.byte()?, at: r.name()? }))?;
            Some(Cell { kind, x, y, ports })
        })?,
    })
}
