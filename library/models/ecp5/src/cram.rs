//! The configuration memory: the bits of a bitstream by frame, and what they say about each tile.
use crate::database::{Bits, Choice, Database, Device, Mux, Tile, TileKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cram {
    frames: usize,
    bits: usize,
    words: Vec<u64>,
}

impl Cram {
    pub fn new(device: &Device) -> Self {
        let words = device.bits.div_ceil(64);
        Self { frames: device.frames, bits: device.bits, words: vec![0; words * device.frames] }
    }
    pub fn set(&mut self, frame: usize, bit: usize, level: bool) {
        let place = frame * self.bits.div_ceil(64) + bit / 64;
        if frame < self.frames
            && bit < self.bits
            && let Some(word) = self.words.get_mut(place)
        {
            *word = *word & !(1 << (bit % 64)) | u64::from(level) << (bit % 64);
        }
    }
    pub fn bit(&self, frame: usize, bit: usize) -> bool {
        let place = frame * self.bits.div_ceil(64) + bit / 64;
        bit < self.bits && self.words.get(place).is_some_and(|word| word >> (bit % 64) & 1 == 1)
    }
    pub fn is_blank(&self) -> bool {
        self.words.iter().all(|word| *word == 0)
    }
}

/// The settings of one tile.
#[derive(Clone, Copy)]
pub struct Settings<'a> {
    pub cram: &'a Cram,
    pub tile: &'a Tile,
    pub kind: &'a TileKind,
}

impl<'a> Settings<'a> {
    pub fn new(database: &'a Database, cram: &'a Cram, tile: &'a Tile) -> Option<Self> {
        Some(Self { cram, tile, kind: database.kinds.get(usize::from(tile.kind))? })
    }
    fn matches(&self, bits: &Bits) -> bool {
        bits.iter().all(|bit| {
            let (frame, place, inverted) = (usize::from(bit & 0xFF), usize::from(bit >> 8 & 0x7F), bit >> 15 == 1);
            self.cram.bit(usize::from(self.tile.frame) + frame, usize::from(self.tile.bit) + place) != inverted
        })
    }
    /// Of all that match the one with the most bits, the later one if there are two (`EnumSettingBits::get_value`).
    fn best<'b>(&self, options: &'b [(u16, Bits)]) -> Option<&'b (u16, Bits)> {
        options.iter().filter(|option| self.matches(&option.1)).max_by_key(|option| option.1.len())
    }
    /// The source that a mux has chosen, and whether any bit chose it.
    pub fn source(&self, mux: &Mux) -> Option<(u16, bool)> {
        self.best(&mux.arcs).map(|(source, bits)| (*source, !bits.is_empty()))
    }
    pub fn option(&self, choice: &Choice) -> Option<u16> {
        self.best(&choice.options).map(|option| option.0)
    }
    /// The setting `name` of this tile. `None` if it does not have it, or if its bits make no sense.
    pub fn choice(&self, database: &Database, name: &str) -> Option<&'static str> {
        let name = database.number(name)?;
        let choice = self.kind.choices.iter().find(|choice| choice.name == name)?;
        self.option(choice).map(|option| database.name(option))
    }
    pub fn word(&self, database: &Database, name: &str) -> Option<u64> {
        let name = database.number(name)?;
        let word = self.kind.words.iter().find(|word| word.name == name)?;
        Some(word.bits.iter().take(64).enumerate().fold(0, |value, (i, bits)| value | u64::from(self.matches(bits)) << i))
    }
}

/// Tiles that hold the settings of one block together.
pub struct Group<'a>(pub Vec<Settings<'a>>);

impl<'a> Group<'a> {
    /// The option that fits the bits of all tiles which have the setting, and of several the one with the most bits.
    pub fn choice(&self, database: &Database, name: &str) -> Option<&'static str> {
        self.choices(database, name, &[]).last().copied()
    }
    /// The same, with all options that have the same bits. Bits that also belong to one of the settings `apart` do not count.
    pub fn choices(&self, database: &Database, name: &str, apart: &[String]) -> Vec<&'static str> {
        self.matching(database, name, apart).unwrap_or_default().into_iter().map(|option| database.name(option)).collect()
    }
    fn matching(&self, database: &Database, name: &str, apart: &[String]) -> Option<Vec<u16>> {
        let apart: Vec<u16> = apart.iter().filter_map(|name| database.number(name)).collect();
        // which bits of a tile belong to others too
        let shared = |settings: &Settings<'a>| -> Vec<u16> {
            let others = settings.kind.choices.iter().filter(|choice| apart.contains(&choice.name));
            others.flat_map(|choice| &choice.options).flat_map(|option| option.1.iter()).map(|bit| bit & 0x7FFF).collect()
        };
        let own = |shared: &[u16], bits: &Bits| -> Bits {
            bits.iter().copied().filter(|bit| !shared.contains(&(bit & 0x7FFF))).collect()
        };
        let name = database.number(name)?;
        let find = |settings: &Settings<'a>| settings.kind.choices.iter().find(|choice| choice.name == name);
        let mut tiles = self.0.iter().filter_map(|settings| Some((settings, find(settings)?)));
        let (first, choice) = tiles.next()?;
        let (mut most, mut best) = (0, Vec::new());
        let shared_here = shared(first);
        for (option, bits) in &choice.options {
            let bits = own(&shared_here, bits);
            if !first.matches(&bits) {
                continue;
            }
            let more = tiles.clone().try_fold(bits.len(), |sum, (settings, other)| {
                let bits = own(&shared(settings), &other.options.iter().find(|other| other.0 == *option)?.1);
                settings.matches(&bits).then_some(sum + bits.len())
            });
            if let Some(count) = more.filter(|count| *count >= most) {
                if count > most {
                    (most, best) = (count, Vec::new());
                }
                best.push(*option);
            }
        }
        Some(best)
    }
    /// A number whose bits may be spread over the tiles.
    pub fn word(&self, database: &Database, name: &str) -> Option<u64> {
        let name = database.number(name)?;
        let mut words = self
            .0
            .iter()
            .filter_map(|settings| settings.kind.words.iter().find(|word| word.name == name).map(|word| (settings, &word.bits)));
        let first = words.next()?;
        let tiles: Vec<_> = std::iter::once(first).chain(words).collect();
        let bit = |index: usize| {
            let own = tiles.iter().filter_map(|(settings, bits)| Some((settings, bits.get(index).filter(|b| !b.is_empty())?)));
            let levels: Vec<bool> = own.map(|(settings, bits)| settings.matches(bits)).collect();
            !levels.is_empty() && levels.iter().all(|level| *level)
        };
        let count = tiles.iter().map(|(_, bits)| bits.len()).max().unwrap_or(0).min(64);
        Some((0..count).fold(0, |value, index| value | u64::from(bit(index)) << index))
    }
    /// Is the setting `name` this option?
    pub fn is(&self, database: &Database, name: &str, option: &str) -> bool {
        self.choice(database, name) == Some(option)
    }
}
