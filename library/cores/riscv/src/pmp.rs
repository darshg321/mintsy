//! Physical memory protection: which addresses the core may use, by privilege.

use corekit::PAGE;

/// What an access wants to do; the values are the permission bits of `pmpcfg`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Want {
    Read = 1,
    Write = 2,
    Fetch = 4,
}

const LOCKED: u8 = 0x80;

#[derive(Debug, Clone, Copy)]
struct Region {
    /// First address and the one after the last.
    start: u64,
    end: u64,
    config: u8,
}

#[derive(Debug, Clone)]
pub(crate) struct Pmp {
    config: [u8; 64],
    address: [u32; 64],
    /// How many entries this core has.
    count: usize,
    /// Those that are switched on, the first one that matches decides.
    regions: Vec<Region>,
}

impl Pmp {
    pub fn new(count: u8) -> Self {
        Self { config: [0; 64], address: [0; 64], count: usize::from(count).min(64), regions: Vec::new() }
    }

    /// `pmpcfg0` and so on. `None` for registers that the core does not have.
    pub fn config(&self, register: usize) -> Option<u32> {
        let bytes = self.config.get(4 * register..4 * register + 4).filter(|_| 4 * register < self.count)?;
        Some(u32::from_le_bytes(bytes.try_into().ok()?))
    }

    pub fn set_config(&mut self, register: usize, value: u32) {
        for (entry, byte) in (4 * register..self.count).zip(value.to_le_bytes()) {
            // bits 5 and 6 do not exist, and writable without readable is reserved
            let byte = if byte & 3 == 2 { byte & !2 } else { byte };
            if self.config[entry] & LOCKED == 0 {
                self.config[entry] = byte & 0x9F;
            }
        }
        self.work_out();
    }

    pub fn address(&self, entry: usize) -> Option<u32> {
        self.address.get(entry).copied().filter(|_| entry < self.count)
    }

    pub fn set_address(&mut self, entry: usize, value: u32) {
        // a locked entry that reaches from the one before it locks that address too
        let next = self.config.get(entry + 1).copied().unwrap_or(0);
        let held = self.config[entry] & LOCKED != 0 || next & LOCKED != 0 && next >> 3 & 3 == 1;
        if entry < self.count && !held {
            self.address[entry] = value;
            self.work_out();
        }
    }

    fn work_out(&mut self) {
        self.regions.clear();
        for entry in 0..self.count {
            let (config, address) = (self.config[entry], u64::from(self.address[entry]));
            let (start, end) = match config >> 3 & 3 {
                0 => continue,
                1 => (entry.checked_sub(1).map_or(0, |before| u64::from(self.address[before])) << 2, address << 2),
                2 => (address << 2, (address << 2) + 4),
                _ => {
                    let ones = address.trailing_ones();
                    let size = 8u64 << ones;
                    let start = (address & !((1 << ones) - 1)) << 2;
                    (start & !(size - 1), (start & !(size - 1)) + size)
                }
            };
            if start < end {
                self.regions.push(Region { start, end, config });
            }
        }
    }

    /// Whether `bytes` at `address` may be used. All of them have to lie in the region that decides.
    pub fn allows(&self, address: u32, bytes: u32, want: Want, machine: bool) -> bool {
        let (start, end) = (u64::from(address), u64::from(address) + u64::from(bytes));
        match self.regions.iter().find(|region| region.start < end && start < region.end) {
            None => machine || self.count == 0,
            Some(region) if region.start <= start && end <= region.end => region.permits(want, machine),
            Some(_) => false,
        }
    }

    /// Whether the same answer holds for the whole page of this address, and it is yes.
    pub fn allows_page(&self, address: u32, want: Want, machine: bool) -> bool {
        self.allows(address & !(PAGE - 1), PAGE, want, machine)
    }

    /// Something differs between the modes, so that going from one to the other matters.
    pub fn is_used(&self) -> bool {
        self.count != 0
    }
}

impl Region {
    fn permits(&self, want: Want, machine: bool) -> bool {
        machine && self.config & LOCKED == 0 || self.config & want as u8 != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example of the privileged specification, table 21 ("NAPOT range encoding"), and ranges.
    #[test]
    fn regions_are_where_the_manual_says() {
        let mut pmp = Pmp::new(16);
        pmp.set_address(0, 0x2000_01FF); // 0x8000_0000, 4 KB
        pmp.set_address(1, 0x1000 >> 2);
        pmp.set_address(2, 0x2010 >> 2);
        pmp.set_config(0, 0x0B_00_19 | 0x0C << 24); // NAPOT r; off; TOR rw; 3: TOR x
        assert!(pmp.allows(0x8000_0FFC, 4, Want::Read, false) && !pmp.allows(0x8000_1000, 4, Want::Read, false));
        assert!(!pmp.allows(0x8000_0000, 4, Want::Write, false) && pmp.allows(0x8000_0000, 4, Want::Write, true));
        assert!(pmp.allows(0x1000, 1, Want::Write, false) && !pmp.allows(0xFFF, 1, Want::Write, false));
        assert!(pmp.allows(0x200C, 4, Want::Read, false) && !pmp.allows(0x200E, 4, Want::Read, false));
        assert!(pmp.allows_page(0x1004, Want::Read, false) && !pmp.allows_page(0x2004, Want::Read, false));
    }

    #[test]
    fn locked_entries_bind_machine_mode_and_stay() {
        let mut pmp = Pmp::new(16);
        pmp.set_address(0, 0x1000 >> 2);
        pmp.set_address(1, 0x2000 >> 2);
        pmp.set_config(0, 0x89 << 8); // entry 1: TOR, locked, r
        pmp.set_config(0, 0x0F << 8);
        pmp.set_address(0, 0);
        pmp.set_address(1, 0x3000 >> 2);
        assert_eq!((pmp.config(0), pmp.address(0), pmp.address(1)), (Some(0x8900), Some(0x400), Some(0x800)));
        assert!(!pmp.allows(0x1800, 4, Want::Write, true) && pmp.allows(0x1800, 4, Want::Read, true));
        assert_eq!((pmp.config(4), pmp.address(16)), (None, None));
    }
}
