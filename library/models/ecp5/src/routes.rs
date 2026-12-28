//! Follows wires backwards, from who listens to who drives, through the muxes as the bitstream sets them.
use crate::cram::{Cram, Group, Settings};
use crate::database::{Database, Device, Driver, Name, QUADRANTS, Tile, Way};
use std::collections::BTreeMap;

/// A wire: its place and its name. Wires of the whole chip have the place 0, 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Net {
    pub row: u8,
    pub column: u8,
    pub name: Name,
}

/// More wires in a row than any chip has: something goes in circles.
const LONGEST: usize = 1_000;

pub struct Routes<'a> {
    pub database: &'a Database,
    pub device: &'a Device,
    pub cram: &'a Cram,
    /// Tiles by kind, to find muxes of wires of the whole chip.
    of_kind: BTreeMap<u16, Vec<&'a Tile>>,
    /// The outputs of the wide multiplexers of a slice, and which slice that is.
    wide: BTreeMap<Name, u8>,
}

impl<'a> Routes<'a> {
    pub fn new(database: &'a Database, device: &'a Device, cram: &'a Cram) -> Self {
        let mut of_kind: BTreeMap<u16, Vec<&Tile>> = BTreeMap::new();
        for tile in &device.tiles {
            of_kind.entry(tile.kind).or_default().push(tile);
        }
        let names = (0..4_u8).flat_map(|z| ["F5", "FX"].map(|kind| (format!("{kind}{}_SLICE", char::from(b'A' + z)), z)));
        let wide = names.filter_map(|(name, z)| Some((database.number(&name)?, z))).collect();
        Self { database, device, cram, of_kind, wide }
    }
    pub fn net(&self, row: u8, column: u8, name: &str) -> Option<Net> {
        Some(Net { row, column, name: self.database.number(name)? })
    }
    pub fn settings(&self, tile: &'a Tile) -> Option<Settings<'a>> {
        Settings::new(self.database, self.cram, tile)
    }
    /// The settings of all tiles at a place and at those to its right, `columns` in all.
    pub fn group(&self, row: u8, column: u8, columns: u8) -> Group<'a> {
        let places = (0..columns).filter_map(|more| column.checked_add(more));
        Group(places.flat_map(|column| self.device.at(row, column)).filter_map(|tile| self.settings(tile)).collect())
    }

    /// Where a name of the database points to from a tile.
    fn from(&self, tile: &Tile, way: Way) -> Option<Net> {
        if way.size != 0 && way.size != self.device.size {
            return None;
        }
        if way.is_global {
            return Some(Net { row: 0, column: 0, name: way.name });
        }
        let row = tile.row.checked_add_signed(way.rows).filter(|row| *row < self.device.rows)?;
        let column = tile.column.checked_add_signed(way.columns).filter(|column| *column < self.device.columns)?;
        Some(Net { row, column, name: way.name })
    }

    /// The wire that drives this one, if it is no output of a cell.
    pub fn source(&self, net: Net) -> Option<Net> {
        let source = self.selected(net)?;
        // In a slice that makes carries, the bits which would choose a wide multiplexer cut the carry instead, and the output is
        // that of the table (`ecp_vlog.py` of Project Trellis).
        let Some(z) = self.wide.get(&source.name) else { return Some(source) };
        let setting = format!("SLICE{}.MODE", char::from(b'A' + z));
        if !self.group(source.row, source.column, 1).is(self.database, &setting, "CCU2") {
            return Some(source);
        }
        self.net(source.row, source.column, &format!("{}_SLICE", self.database.name(net.name)))
    }
    fn selected(&self, net: Net) -> Option<Net> {
        let (mut joined, mut default) = (None, None);
        for (kind, way, driver) in self.database.drivers(net.name) {
            let mut look = |tile: &'a Tile| -> Option<Net> {
                if tile.kind != *kind || self.from(tile, *way) != Some(net) {
                    return None;
                }
                match driver {
                    Driver::Fixed(source) => {
                        joined = joined.or(self.from(tile, self.database.way(*source)));
                        None
                    }
                    Driver::Mux(index) => {
                        let settings = self.settings(tile)?;
                        let (source, is_chosen) = settings.source(settings.kind.muxes.get(usize::from(*index))?)?;
                        let source = self.from(tile, self.database.way(source));
                        if is_chosen {
                            return source;
                        }
                        default = default.or(source);
                        None
                    }
                }
            };
            let found = if way.is_global {
                self.of_kind.get(kind).into_iter().flatten().find_map(|tile| look(tile))
            } else {
                let row = net.row.checked_add_signed(way.rows.wrapping_neg());
                let column = net.column.checked_add_signed(way.columns.wrapping_neg());
                row.zip(column).and_then(|(row, column)| self.device.at(row, column).find_map(look))
            };
            if found.is_some() {
                return found;
            }
        }
        joined.or(default).or_else(|| self.clock_source(net))
    }

    /// The clock network between the middle of the chip and its columns has no switches and is not in the database: a tap
    /// drives the `HPBX` of the columns beside it, a spine the `VPTX` of its tap, and the middle the `HPRX` of a quadrant.
    fn clock_source(&self, net: Net) -> Option<Net> {
        let name = self.database.name(net.name);
        let named = |row, column, name: &str| self.net(row, column, name);
        if let Some(line) = name.strip_prefix("G_HPBX") {
            let has = |range: [u8; 2]| (range[0]..=range[1]).contains(&net.column);
            return self.device.taps.iter().find_map(|tap| {
                let side = if has(tap.left) {
                    "L"
                } else if has(tap.right) {
                    "R"
                } else {
                    return None;
                };
                named(net.row, tap.column, &format!("{side}_HPBX{line}"))
            });
        }
        let quadrant = self.device.quadrant(net.row, net.column)?;
        if name.starts_with("G_VPTX") {
            let spine = self.device.spines.iter().find(|spine| spine.quadrant == quadrant && spine.tap == net.column)?;
            return Some(Net { row: spine.row, column: spine.column, name: net.name }).filter(|source| *source != net);
        }
        let line: u8 = name.strip_prefix("G_HPRX")?.strip_suffix("00")?.parse().ok()?;
        named(0, 0, &format!("G_{}PCLK{line}", QUADRANTS[usize::from(quadrant)]))
    }

    /// Goes back as far as `is_end` allows or until nothing drives the wire.
    pub fn follow(&self, mut net: Net, is_end: impl Fn(Net) -> bool) -> Net {
        for _ in 0..LONGEST {
            if is_end(net) {
                return net;
            }
            match self.source(net) {
                Some(source) => net = source,
                None => return net,
            }
        }
        net
    }
}
