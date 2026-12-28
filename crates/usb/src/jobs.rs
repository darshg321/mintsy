//! Transfers that are under way at one device, whoever asked for them.
use crate::transfer::{Transfer, Trouble};
use board::{Ns, UsbFunction};
use std::collections::VecDeque;

/// How a transfer ended: bytes that went out, and what came in or went wrong.
pub type Ending = (usize, Result<Vec<u8>, Trouble>);

struct Job {
    id: u64,
    /// Transfers on the same endpoint wait for each other. 0 stands for the control endpoint in both directions.
    endpoint: u8,
    transfer: Transfer,
    /// Time between two packets, for interrupt endpoints.
    pause: Ns,
    /// The device knows of it.
    begun: bool,
}

#[derive(Default)]
pub(crate) struct Jobs {
    all: VecDeque<Job>,
    /// When it is the turn of an endpoint again, by `place`.
    due: [Ns; 32],
}

/// Number of an endpoint, plus 16 for those to the computer.
pub(crate) fn place(endpoint: u8) -> usize {
    usize::from(endpoint & 0x0F | (endpoint & 0x80) >> 3)
}

impl Jobs {
    /// `pause` is the time between two packets of an interrupt endpoint, else 0.
    pub fn add(&mut self, id: u64, endpoint: u8, transfer: Transfer, pause: Ns) {
        let endpoint = if matches!(endpoint, 0 | 0x80) { 0 } else { endpoint };
        self.all.push_back(Job { id, endpoint, transfer, pause, begun: false });
    }
    /// Gives one up. What it did until then is its ending, together with `Trouble::Timeout`.
    pub fn cancel(&mut self, id: u64) -> Option<Ending> {
        let at = self.all.iter().position(|job| job.id == id)?;
        let transfer = self.all.remove(at)?.transfer;
        Some((transfer.sent(), Err(Trouble::Timeout(transfer.received()))))
    }
    /// The device is gone.
    pub fn drop_all(&mut self) -> impl Iterator<Item = (u64, Ending)> {
        self.all.drain(..).map(|job| (job.id, (job.transfer.sent(), Err(Trouble::Gone))))
    }
    pub fn is_busy(&self) -> bool {
        !self.all.is_empty()
    }
    /// The device works on a control request: another one has to wait.
    pub fn is_asking(&self) -> bool {
        self.all.iter().any(|job| job.endpoint == 0 && job.begun)
    }

    /// Goes on with them, on each endpoint with the oldest one only. `asking`: somebody else has a control request under
    /// way.
    pub fn poll(&mut self, device: &mut dyn UsbFunction, now: Ns, asking: bool, finished: &mut Vec<(u64, Ending)>) {
        // a bit for each place
        let mut taken = u32::from(asking);
        let due = &mut self.due;
        self.all.retain_mut(|job| {
            let place = place(job.endpoint);
            if taken >> place & 1 != 0 {
                return true;
            }
            job.begun = true;
            if job.pause > 0 {
                if now < due[place] {
                    return true;
                }
                due[place] = (due[place] + job.pause).max(now);
                // one packet at a time
                taken |= 1 << place;
            }
            match job.transfer.poll(device) {
                None => {
                    taken |= 1 << place;
                    true
                }
                Some(result) => {
                    finished.push((job.id, (job.transfer.sent(), result)));
                    false
                }
            }
        });
    }
}
