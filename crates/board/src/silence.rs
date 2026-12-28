//! I2C addresses at which nobody answers. A program that does not check for that goes on with made-up values, so somebody has
//! to say it. Asking around is normal, though: scans try every address, drivers try a few, and a busy chip may refuse.
use crate::state::Core;
use crate::{Ns, PartId, PinId, Severity};

/// `PartId` of the timers of this file. Those just above belong to clocks, edges and bit-banged buses.
pub(crate) const SILENCE_TIMERS: PartId = PartId(u32::MAX - 4);
/// A chip may take this long to start.
const PATIENCE: Ns = 1_000_000_000;
/// Asked less often, it was a question. More often, the program counts on an answer.
const INSISTENT: u32 = 3;
/// More silent addresses than this on one bus are a scan.
const FEW: usize = 8;

/// One bus, by the clock pin of its master.
#[derive(Debug)]
pub(crate) struct Bus {
    scl: PinId,
    /// Addresses that have answered at least once, one bit each.
    answered: u128,
    silent: Vec<Silent>,
}

#[derive(Debug)]
struct Silent {
    address: u8,
    asked: u32,
    /// A look at it is due.
    pending: bool,
    reported: bool,
}

impl Core {
    /// A master has sent this address.
    pub fn i2c_asked(&mut self, scl: PinId, address: u8, answered: bool) {
        let bit = 1_u128 << (address & 0x7F);
        let index = self.i2c_buses.iter().position(|bus| bus.scl == scl).unwrap_or_else(|| {
            self.i2c_buses.push(Bus { scl, answered: 0, silent: Vec::new() });
            self.i2c_buses.len() - 1
        });
        let bus = &mut self.i2c_buses[index];
        if answered {
            bus.answered |= bit;
        }
        if bus.answered & bit != 0 {
            return;
        }
        let at = bus.silent.iter().position(|silent| silent.address == address).unwrap_or_else(|| {
            bus.silent.push(Silent { address, asked: 0, pending: false, reported: false });
            bus.silent.len() - 1
        });
        let silent = &mut bus.silent[at];
        silent.asked = silent.asked.saturating_add(1);
        if !silent.pending && !silent.reported {
            silent.pending = true;
            self.schedule(self.now + PATIENCE, SILENCE_TIMERS, (index as u32) << 8 | u32::from(address));
        }
    }

    /// Some time after an address did not answer.
    pub fn judge_silence(&mut self, token: u32) {
        let address = token as u8;
        let Some(bus) = self.i2c_buses.get_mut((token >> 8) as usize) else { return };
        if bus.answered >> (address & 0x7F) & 1 != 0 {
            return bus.silent.retain(|silent| silent.address != address);
        }
        // whatever a scan did, it did to all of them
        let scans = if bus.silent.len() > FEW { bus.silent.iter().map(|silent| silent.asked).min().unwrap_or(0) } else { 0 };
        let scl = bus.scl;
        let Some(silent) = bus.silent.iter_mut().find(|silent| silent.address == address) else { return };
        silent.pending = false;
        let asked = silent.asked;
        if asked < scans + INSISTENT {
            return;
        }
        silent.reported = true;
        let (net, master) = (self.net_name(self.net(scl)).to_string(), self.reference(scl).to_string());
        let place = format!("0x{address:02X}");
        self.report(Severity::Warning, "i2c-no-answer", &[&net, &place], || {
            format!("nobody answers at I2C address {place} on {net}, though {master} has asked {asked} times")
        });
    }
}
