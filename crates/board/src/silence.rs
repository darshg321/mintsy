//! I2C addresses at which nobody answers. A program that does not check for that goes on with made-up values, so somebody has
//! to say it. Asking around is normal, though: a scan tries every address, a driver that looks for a chip tries a few times and
//! gives up, does so again after a restart, and a busy chip may refuse. A program that counts on a chip asks second after second.
use crate::state::Core;
use crate::{Kind, Ns, PinId, Severity, Story};

const SECOND: Ns = 1_000_000_000;
/// Asked in so many seconds after the first one, it is no search.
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
    /// Seconds in which it was asked again, and when the last of them began.
    seconds: u32,
    since: Ns,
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
            bus.silent.push(Silent { address, seconds: 0, since: now });
            bus.silent.len() - 1
        });
        let silent = &mut bus.silent[at];
        if now - silent.since < SECOND {
            return;
        }
        (silent.seconds, silent.since) = (silent.seconds.saturating_add(1), now);
        // whatever a scan did, it did to all of them
        let scans = if bus.silent.len() > FEW { bus.silent.iter().map(|silent| silent.seconds).min().unwrap_or(0) } else { 0 };
        if bus.silent[at].seconds >= scans + INSISTENT {
            let (net, master) = (self.net_name(self.net(scl)).to_string(), self.reference(scl).to_string());
            let place = format!("0x{address:02X}");
            self.report(Severity::Warning, Kind::Silent, &[&net, &place], || {
                Story::new(format!("nobody answers {master} on the I2C bus {net}, but it goes on asking"))
                    .shows("address", &place)
            });
        }
    }
}
