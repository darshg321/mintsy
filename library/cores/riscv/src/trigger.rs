//! Breakpoints and watchpoints that the program sets itself (`tselect`, `tdata1`, `tdata2`, `tcontrol`): address match only,
//! type 2 of the debug specification. FreeRTOS can watch the ends of its stacks with them. Debug mode is not simulated, so
//! a match always is an exception.

/// Bits of `tdata1`: type 2, and what to look at.
const KIND: u32 = 2 << 28;
const LOAD: u32 = 1;
const STORE: u32 = 2;
const EXECUTE: u32 = 4;
const USER: u32 = 1 << 3;
const MACHINE: u32 = 1 << 6;
const MATCH_SHIFT: u32 = 7;
const WRITABLE: u32 = LOAD | STORE | EXECUTE | USER | MACHINE | 0xF << MATCH_SHIFT;

/// Bits of `tcontrol`: triggers work in machine mode, and whether they did before the last trap.
const MTE: u32 = 1 << 3;
const MPTE: u32 = 1 << 7;

const MOST: usize = 8;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Triggers {
    count: usize,
    select: usize,
    control: u32,
    data: [(u32, u32); MOST],
}

impl Triggers {
    pub fn new(count: u8) -> Self {
        Self { count: usize::from(count).min(MOST), select: 0, control: 0, data: [(KIND, 0); MOST] }
    }

    pub fn read(&self, number: u32) -> Option<u32> {
        let (first, second) = self.data[self.select];
        match number {
            _ if self.count == 0 => None,
            0x7A0 => Some(self.select as u32),
            0x7A1 => Some(first),
            0x7A2 => Some(second),
            0x7A5 => Some(self.control),
            _ => None,
        }
    }

    pub fn write(&mut self, number: u32, value: u32) {
        match number {
            0x7A0 if (value as usize) < self.count => self.select = value as usize,
            0x7A1 => self.data[self.select].0 = KIND | value & WRITABLE,
            0x7A2 => self.data[self.select].1 = value,
            0x7A5 => self.control = value & (MTE | MPTE),
            _ => {}
        }
    }

    pub fn enter(&mut self) {
        self.control = if self.control & MTE != 0 { MPTE } else { 0 };
    }
    /// "The value of mpte is automatically popped back" (C3 TRM, register 1.11), a zero as well.
    pub fn leave(&mut self) {
        self.control = if self.control & MPTE != 0 { MTE } else { 0 };
    }

    fn active(&self, what: u32) -> impl Iterator<Item = &(u32, u32)> {
        self.data[..self.count].iter().filter(move |(control, _)| control & what != 0)
    }

    /// Instructions have to be looked at one by one.
    pub fn on_instructions(&self) -> bool {
        self.active(EXECUTE).next().is_some()
    }

    /// Whether an access to the page of this address may meet a trigger, whatever the mode.
    pub fn near(&self, address: u32, store: bool) -> bool {
        const PAGE: u32 = !(corekit::PAGE - 1);
        self.active(if store { STORE } else { LOAD }).any(|(control, value)| {
            let mask = mask(*control, *value);
            mask.is_none_or(|mask| address & mask & PAGE == value & mask & PAGE)
        })
    }

    pub fn matches(&self, address: u32, bytes: u32, what: Access, machine: bool) -> bool {
        let what = match what {
            Access::Load => LOAD,
            Access::Store => STORE,
            Access::Execute => EXECUTE,
        };
        if machine && self.control & MTE == 0 {
            return false;
        }
        let mode = if machine { MACHINE } else { USER };
        self.active(what).filter(|(control, _)| control & mode != 0).any(|(control, value)| {
            (address..address.saturating_add(bytes)).any(|address| match mask(*control, *value) {
                Some(mask) => address & mask == value & mask,
                None if control >> MATCH_SHIFT & 0xF == 2 => address >= *value,
                None => address < *value,
            })
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Load,
    Store,
    Execute,
}

/// Which bits of the address count. `None` if it is compared by size.
fn mask(control: u32, value: u32) -> Option<u32> {
    match control >> MATCH_SHIFT & 0xF {
        // the lowest zero of the value and everything below do not count
        1 => Some(!(value ^ value.wrapping_add(1))),
        2 | 3 => None,
        _ => Some(u32::MAX),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A handler may switch them on for itself: after MRET they are as they were before the trap.
    #[test]
    fn a_trap_and_its_end_leave_the_switch_as_it_was() {
        for before in [0, MTE] {
            let mut triggers = Triggers::new(8);
            triggers.write(0x7A5, before);
            triggers.enter();
            assert_eq!(triggers.read(0x7A5), Some(before << 4));
            triggers.write(0x7A5, before << 4 | MTE);
            triggers.leave();
            assert_eq!(triggers.read(0x7A5), Some(before));
        }
    }

    /// As ESP-IDF watches the end of a stack: 32 bytes from 0x3FC8_1020 on, stores, machine mode.
    #[test]
    fn a_watchpoint_covers_a_power_of_two() {
        let mut triggers = Triggers::new(8);
        triggers.write(0x7A0, 1);
        triggers.write(0x7A1, 1 << MATCH_SHIFT | MACHINE | STORE);
        triggers.write(0x7A2, 0x3FC8_1020 | 15);
        assert!(!triggers.matches(0x3FC8_1020, 4, Access::Store, true), "MTE is off");
        triggers.write(0x7A5, MTE);
        let hit = |address, bytes| triggers.matches(address, bytes, Access::Store, true);
        assert!(hit(0x3FC8_1020, 4) && hit(0x3FC8_103F, 1) && hit(0x3FC8_101E, 4) && !hit(0x3FC8_1040, 4));
        assert!(!triggers.matches(0x3FC8_1020, 4, Access::Load, true));
        assert!(triggers.near(0x3FC8_1FFC, true) && !triggers.near(0x3FC8_2000, true) && !triggers.near(0x3FC8_1020, false));
    }
}
