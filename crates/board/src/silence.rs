//! I2C addresses at which nobody answers. A program that does not check for that goes on with made-up values, so somebody has
//! to say it. Asking around is normal, though: a scan tries every address, a driver tries a few times and gives up, and a busy
//! chip may refuse. A program that counts on a chip is still asking a second later.
use crate::state::Core;
use crate::{Kind, Ns, PinId, Severity, Story};

/// Drivers that look for a chip have given up by then, and chips have started.
const PATIENCE: Ns = 1_000_000_000;
/// So many questions after that are no accident.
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
    first: Ns,
    /// Times it was asked after `PATIENCE`.
    late: u32,
}

impl Core {
    /// A master has sent this address.
    pub fn i2c_asked(&mut self, scl: PinId, address: u8, answered: bool) {
        let bit = 1_u128 << (address & 0x7F);
        let index = self.i2c_buses.iter().position(|bus| bus.scl == scl).unwrap_or_else(|| {
            self.i2c_buses.push(Bus { scl, answered: 0, silent: Vec::new() });
            self.i2c_buses.len() - 1
        });
        let (now, bus) = (self.now, &mut self.i2c_buses[index]);
        if answered && bus.answered & bit == 0 {
            bus.answered |= bit;
            bus.silent.retain(|silent| silent.address != address);
        }
        if bus.answered & bit != 0 {
            return;
        }
        let at = bus.silent.iter().position(|silent| silent.address == address).unwrap_or_else(|| {
            bus.silent.push(Silent { address, first: now, late: 0 });
            bus.silent.len() - 1
        });
        if now - bus.silent[at].first < PATIENCE {
            return;
        }
        bus.silent[at].late = bus.silent[at].late.saturating_add(1);
        // whatever a scan did, it did to all of them
        let scans = if bus.silent.len() > FEW { bus.silent.iter().map(|silent| silent.late).min().unwrap_or(0) } else { 0 };
        if bus.silent[at].late >= scans + INSISTENT {
            let (net, master) = (self.net_name(self.net(scl)).to_string(), self.reference(scl).to_string());
            let place = format!("0x{address:02X}");
            self.report(Severity::Warning, Kind::Silent, &[&net, &place], || {
                Story::new(format!("nobody answers {master} on the I2C bus {net}, but it goes on asking"))
                    .shows("address", &place)
            });
        }
    }
}
