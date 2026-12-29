//! One USB transfer, as a host controller carries it out: tried again and again until the device has taken or given
//! everything.
use crate::descriptors::{Description, Enumeration};
use crate::{Board, FRAME};
use board::{Control, Ns, UsbFunction};
use std::fmt;

/// A computer gives a device this long to settle after it appeared: USB 2.0, 7.1.7.3, TATTDB is at least 100 ms.
pub(crate) const SETTLE: Ns = 100_000_000;
/// And this long to appear and to answer its first questions.
const APPEAR: Ns = 5_000_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// The device did not do it in time. For data that came in: what there was.
    Timeout(Vec<u8>),
    /// The device refused the request.
    Stall,
    /// It is not there, or not any more.
    Gone,
    /// The board cannot go on.
    Board(String),
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout(_) => f.write_str("the USB device does not answer in time"),
            Self::Stall => f.write_str("the USB device refused a request"),
            Self::Gone => f.write_str("the USB device is not on the bus"),
            Self::Board(why) => f.write_str(why),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Transfer {
    Control {
        setup: [u8; 8],
        data: Vec<u8>,
    },
    /// `ends` says with an empty packet that this was all, if the last one is full.
    Out {
        endpoint: u8,
        data: Vec<u8>,
        sent: usize,
        ends: bool,
    },
    /// `packet` is the size of the endpoint.
    In {
        endpoint: u8,
        packet: usize,
        limit: usize,
        data: Vec<u8>,
    },
}

impl Transfer {
    pub fn output(endpoint: u8, data: Vec<u8>) -> Self {
        Self::Out { endpoint, data, sent: 0, ends: false }
    }
    /// The same, with an empty packet after it when nothing else tells the device that it is over.
    pub fn output_with_end(endpoint: u8, data: Vec<u8>, packet: usize) -> Self {
        let ends = !data.is_empty() && data.len().is_multiple_of(packet.max(1));
        Self::Out { endpoint, data, sent: 0, ends }
    }
    pub fn input(endpoint: u8, packet: usize, limit: usize) -> Self {
        Self::In { endpoint, packet: packet.max(1), limit, data: Vec::new() }
    }

    /// Goes on with it. `Some` when it is over: with the data that came in, empty for the other direction.
    pub fn poll(&mut self, device: &mut dyn UsbFunction) -> Option<Result<Vec<u8>, Trouble>> {
        if !device.attached() {
            return Some(Err(Trouble::Gone));
        }
        match self {
            Self::Control { setup, data } => match device.control(*setup, data) {
                Control::Done(mut data) => {
                    // never more than the computer asked for: there is no room for it
                    data.truncate(usize::from(u16::from_le_bytes([setup[6], setup[7]])));
                    Some(Ok(data))
                }
                Control::Stall => Some(Err(Trouble::Stall)),
                Control::Later => None,
            },
            Self::Out { endpoint, data, sent, ends } => {
                // one call at least, so that an empty packet goes out too
                *sent += device.bulk_out(*endpoint, &data[*sent..]).min(data.len() - *sent);
                if *sent == data.len() && std::mem::take(ends) {
                    device.bulk_out(*endpoint, &[]);
                }
                if *sent == data.len() {
                    return Some(Ok(Vec::new()));
                }
                device.is_halted(*endpoint).then_some(Err(Trouble::Stall))
            }
            Self::In { endpoint, packet, limit, data } => {
                while let Some(packets) = device.bulk_in(*endpoint, *limit - data.len()) {
                    let short = packets.is_empty() || packets.len() % *packet != 0;
                    data.extend(packets);
                    if short || data.len() >= *limit {
                        return Some(Ok(std::mem::take(data)));
                    }
                }
                device.is_halted(*endpoint).then_some(Err(Trouble::Stall))
            }
        }
    }
    /// Bytes that went out so far.
    pub fn sent(&self) -> usize {
        match self {
            Self::Out { sent, .. } => *sent,
            _ => 0,
        }
    }
    /// What came in so far, for a transfer that is given up.
    pub fn received(self) -> Vec<u8> {
        match self {
            Self::In { data, .. } => data,
            _ => Vec::new(),
        }
    }
}

/// Runs the board until `action` gives an answer.
fn until<R>(
    board: &mut dyn Board,
    reference: &str,
    timeout: Ns,
    mut action: impl FnMut(&mut dyn UsbFunction, Ns) -> Option<R>,
) -> Result<Option<R>, Trouble> {
    let end = board.now().saturating_add(timeout);
    loop {
        let now = board.now();
        let mut answer = None;
        if !board.usb(reference, &mut |device| answer = action(device, now)) {
            return Err(Trouble::Gone);
        }
        if answer.is_some() || now >= end {
            return Ok(answer);
        }
        board.run_for(FRAME.min(end - now)).map_err(Trouble::Board)?;
    }
}

fn complete(board: &mut dyn Board, reference: &str, mut transfer: Transfer, timeout: Ns) -> Result<Vec<u8>, Trouble> {
    match until(board, reference, timeout, |device, _| transfer.poll(device))? {
        Some(result) => result,
        None => Err(Trouble::Timeout(transfer.received())),
    }
}

pub fn control(board: &mut dyn Board, reference: &str, setup: [u8; 8], data: &[u8], timeout: Ns) -> Result<Vec<u8>, Trouble> {
    complete(board, reference, Transfer::Control { setup, data: data.to_vec() }, timeout)
}
pub fn write(board: &mut dyn Board, reference: &str, endpoint: u8, data: &[u8], timeout: Ns) -> Result<(), Trouble> {
    complete(board, reference, Transfer::output(endpoint, data.to_vec()), timeout).map(drop)
}
/// One transfer of up to `limit` bytes from an endpoint with packets of this size.
pub fn read(
    board: &mut dyn Board,
    reference: &str,
    endpoint: u8,
    packet: usize,
    limit: usize,
    timeout: Ns,
) -> Result<Vec<u8>, Trouble> {
    complete(board, reference, Transfer::input(endpoint, packet, limit), timeout)
}

/// Waits for a device, asks it what it is and configures it, as an operating system does.
pub fn find(board: &mut dyn Board, reference: &str) -> Result<Description, Trouble> {
    let mut seen = None;
    let mut questions = Enumeration::new();
    let found = until(board, reference, APPEAR, |device, now| {
        if !device.attached() {
            (seen, questions) = (None, Enumeration::new());
            return None;
        }
        if now < *seen.get_or_insert(now) + SETTLE {
            return None;
        }
        questions.poll(device)
    });
    found?.unwrap_or(Err(Trouble::Gone))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Talkative;
    impl UsbFunction for Talkative {
        fn attached(&self) -> bool {
            true
        }
        fn control(&mut self, _setup: [u8; 8], _data: &[u8]) -> Control {
            Control::Done(vec![1, 2, 3, 4])
        }
        fn bulk_out(&mut self, _endpoint: u8, _data: &[u8]) -> usize {
            0
        }
        fn bulk_in(&mut self, _endpoint: u8, _limit: usize) -> Option<Vec<u8>> {
            None
        }
    }

    /// USB 2.0, 9.3.5: wLength is the most that a device sends. A program has a buffer of that size.
    #[test]
    fn a_device_cannot_send_more_than_was_asked_for() {
        for (length, wanted) in [(1, &[1][..]), (4, &[1, 2, 3, 4]), (64, &[1, 2, 3, 4])] {
            let mut transfer = Transfer::Control { setup: [0xC0, 5, 0, 0, 1, 0, length, 0], data: Vec::new() };
            assert_eq!(transfer.poll(&mut Talkative), Some(Ok(wanted.to_vec())));
        }
    }
}
