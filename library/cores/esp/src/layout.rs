//! Chips whose registers, signals and interrupts have other numbers than those of the ESP32-S3, which all peripherals here use:
//! where the bus comes in, the numbers of the chip are exchanged for ours. Most registers are the same and pass straight through.
use crate::gpio::signal;
use crate::memory::{BusError, Memory};
use crate::soc::Soc;
use crate::unit::Unit;

/// A register that lies elsewhere or looks different: offset in the chip, offset here, and the fields as (lowest bit in the chip,
/// lowest bit here, width). No fields: the bits are the same. Two rows with the same first offset: the register is split.
pub(crate) type Row = (u16, u16, &'static [(u8, u8, u8)]);

/// The registers of one peripheral that differ.
#[derive(Debug)]
pub(crate) struct Layout {
    /// By word of the 4 KB block: the first row for it, plus one.
    index: [u8; 1024],
    rows: &'static [Row],
    /// Everything from the first offset on, a memory, is at the second one here.
    memory: (u32, u32),
}

impl Layout {
    /// `rows` in the order of the chip's offsets.
    pub const fn new(rows: &'static [Row]) -> Self {
        let mut index = [0; 1024];
        let mut row = rows.len();
        while row > 0 {
            row -= 1;
            index[rows[row].0 as usize / 4] = row as u8 + 1;
        }
        Self { index, rows, memory: (0x1000, 0x1000) }
    }

    pub const fn with_memory(mut self, theirs: u32, ours: u32) -> Self {
        self.memory = (theirs, ours);
        self
    }

    /// Where a register without a row is.
    fn plain(&self, address: u32) -> u32 {
        let (theirs, ours) = self.memory;
        if address & 0xFFC < theirs { address } else { address - theirs + ours }
    }

    /// The rows of a register, none if it is the same here.
    fn rows(&self, offset: u32) -> &'static [Row] {
        let Some(first) = usize::from(self.index[offset as usize / 4 % 1024]).checked_sub(1) else { return &[] };
        let rest = &self.rows[first..];
        let count = rest.iter().take_while(|row| u32::from(row.0) == offset).count();
        &rest[..count]
    }
}

/// The numbers of the signals of the GPIO matrix.
#[derive(Debug)]
pub(crate) struct Signals([u16; 256]);

impl Signals {
    /// Rows of (number in the chip, number here, how many in a row). The others do not exist here.
    pub const fn new(rows: &[(usize, usize, usize)]) -> Self {
        let mut table = [signal::NONE as u16; 256];
        let mut row = 0;
        while row < rows.len() {
            let (theirs, ours, count) = rows[row];
            let mut n = 0;
            while n < count {
                table[theirs + n] = (ours + n) as u16;
                n += 1;
            }
            row += 1;
        }
        table[Self::GPIO] = signal::GPIO as u16;
        Self(table)
    }

    /// `GPIO_OUT_REG` instead of a peripheral.
    const GPIO: usize = 128;
    /// `GPIO_FUNCn_OUT_SEL_CFG` after a reset.
    const OUT_RESET: u32 = Self::GPIO as u32;

    fn here(&self, theirs: usize) -> usize {
        usize::from(self.0[theirs % 256])
    }
}

const fn mask(width: u8) -> u32 {
    if width >= 32 { u32::MAX } else { (1 << width) - 1 }
}

/// Bits of the chip from bits of ours.
fn theirs(fields: &[(u8, u8, u8)], value: u32) -> u32 {
    if fields.is_empty() {
        return value;
    }
    fields.iter().fold(0, |all, (chip, here, width)| all | (value >> here & mask(*width)) << chip)
}

fn ours(fields: &[(u8, u8, u8)], value: u32) -> u32 {
    if fields.is_empty() {
        return value;
    }
    fields.iter().fold(0, |all, (chip, here, width)| all | (value >> chip & mask(*width)) << here)
}

impl Soc {
    /// A register of a peripheral with a layout of its own, at an offset of the chip.
    pub(crate) fn read_translated(
        &mut self,
        mem: &mut Memory,
        layout: &Layout,
        unit: Unit,
        address: u32,
    ) -> Result<u32, BusError> {
        let rows = layout.rows(address & 0xFFC);
        if rows.is_empty() {
            return self.read_unit(mem, unit, layout.plain(address));
        }
        let mut value = 0;
        for (_, offset, fields) in rows {
            value |= theirs(fields, self.read_unit(mem, unit, address & !0xFFF | u32::from(*offset))?);
        }
        Ok(value)
    }

    pub(crate) fn write_translated(
        &mut self,
        mem: &mut Memory,
        layout: &Layout,
        unit: Unit,
        address: u32,
        value: u32,
    ) -> Result<(), BusError> {
        let rows = layout.rows(address & 0xFFC);
        if rows.is_empty() {
            return self.write_unit(mem, unit, layout.plain(address), value);
        }
        for (_, offset, fields) in rows {
            self.write_unit(mem, unit, address & !0xFFF | u32::from(*offset), ours(fields, value))?;
        }
        Ok(())
    }

    /// The routes of the GPIO matrix: there is a register for every input signal, and one with a signal for every pad. What the
    /// chip wrote is kept as it is, for reading.
    pub(crate) fn matrix_read(&self, address: u32) -> u32 {
        self.scratch_read(address) ^ if address & 0xFFF >= 0x554 { Signals::OUT_RESET } else { 0 }
    }

    /// `GPIO_FUNCn_IN_SEL_CFG` and `GPIO_FUNCn_OUT_SEL_CFG` (C3 TRM registers 5.19 and 5.20): every field is one or two bits
    /// narrower than ours.
    pub(crate) fn matrix_write(&mut self, mem: &mut Memory, signals: &Signals, address: u32, value: u32) {
        let offset = address & 0xFFF;
        if offset < 0x554 {
            self.scratch_write(address, value & 0x7F);
            let number = signals.here((offset - 0x154) as usize / 4);
            // a constant level instead of a pad
            let from = match value & 0x1F {
                0x1E => 0x38,
                0x1F => 0x3C,
                pad => pad,
            };
            if number < signal::GPIO {
                self.gpio_write(mem, 0x154 + 4 * number as u32, from | (value >> 5 & 3) << 6);
            }
        } else {
            self.scratch_write(address, (value & 0x7FF) ^ Signals::OUT_RESET);
            let number = signals.here((value & 0xFF) as usize) as u32;
            self.gpio_write(mem, offset, number | (value >> 8 & 7) << 9);
        }
    }

    /// The offset that the registers of the unit at this address have here. The first one, if the register is split.
    pub(crate) fn offset_here(&self, unit: Unit, address: u32) -> u32 {
        let rows = self.chip.layout.and_then(|layout| layout(unit)).map_or(&[][..], |layout| layout.rows(address & 0xFFC));
        rows.first().map_or(address & 0xFFC, |row| u32::from(row.1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static SOME: Layout = Layout::new(&[(0x4, 0x10, &[]), (0x8, 0x20, &[(0, 0, 4), (8, 4, 4)]), (0x8, 0x24, &[(4, 0, 4)])]);

    #[test]
    fn registers_move_and_split() {
        assert!(SOME.rows(0).is_empty() && SOME.rows(0xC).is_empty());
        assert_eq!(SOME.rows(4).len(), 1);
        let split = SOME.rows(8);
        assert_eq!(split.len(), 2);
        assert_eq!((ours(split[0].2, 0xABC), ours(split[1].2, 0xABC)), (0xAC, 0xB));
        assert_eq!(theirs(split[0].2, 0xAC) | theirs(split[1].2, 0xB), 0xABC);
        assert_eq!(ours(&[(0, 0, 32)], u32::MAX), u32::MAX);
    }
}
