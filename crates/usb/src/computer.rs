//! The computer: it notices what is plugged in, has a serial port for everything that is one, and carries out the
//! transfers of programs that talk to a device themselves.
use crate::cdc_acm::CdcAcm;
use crate::descriptors::{Description, Enumeration};
use crate::ftdi_sio::FtdiSio;
use crate::port::Port;
use crate::transfer::{SETTLE, Transfer, Trouble};
use crate::{Board, Settings};
use board::{Line, Ns, UsbFunction};
use std::collections::VecDeque;

enum Driver {
    Ftdi(FtdiSio),
    Cdc(CdcAcm),
}

/// The same call on whichever driver it is.
macro_rules! each {
    ($driver:expr, $name:ident => $call:expr) => {
        match $driver {
            Driver::Ftdi($name) => $call,
            Driver::Cdc($name) => $call,
        }
    };
}

impl Driver {
    fn for_device(device: &Description) -> Option<Self> {
        FtdiSio::new(device).map(Self::Ftdi).or_else(|| CdcAcm::new(device).map(Self::Cdc))
    }
    /// As Linux calls it.
    fn name(&self) -> &'static str {
        match self {
            Self::Ftdi(_) => "ftdi_sio",
            Self::Cdc(_) => "cdc_acm",
        }
    }
}

enum State {
    Absent,
    /// It appeared at this time.
    New(Ns),
    Asked(Enumeration),
    /// It did not answer properly. Nothing more happens until it is plugged in again.
    Broken,
    Known(Box<Description>, Option<Driver>),
}

/// A transfer of a program.
struct Job {
    id: u64,
    /// Transfers on the same endpoint wait for each other. 0 stands for the control endpoint in both directions.
    endpoint: u8,
    transfer: Transfer,
    /// The device knows of it.
    begun: bool,
}

struct Device {
    reference: String,
    state: State,
    jobs: VecDeque<Job>,
}

/// How a transfer ended: bytes that went out, and what came in or went wrong.
pub type Ending = (usize, Result<Vec<u8>, Trouble>);

/// Drives everything on a board that a computer can drive. Call `poll` often: data moves only then.
pub struct Computer {
    devices: Vec<Device>,
    ports: Vec<Port>,
    /// How many ports there are of each kind, for their names.
    names: [usize; 2],
    /// Settings that ports without a driver here have been told.
    told: Vec<Option<Settings>>,
    finished: Vec<(u64, Ending)>,
    changes: u64,
}

/// Chips whose USB side is not simulated look like this to the system: "ttyUSB" for their own drivers.
const USB: usize = 0;
const ACM: usize = 1;

impl Computer {
    /// Looks for ports at all these parts.
    pub fn new<'a>(board: &mut dyn Board, references: impl IntoIterator<Item = &'a str>) -> Self {
        let mut computer =
            Self { devices: Vec::new(), ports: Vec::new(), names: [0; 2], told: Vec::new(), finished: Vec::new(), changes: 0 };
        for reference in references {
            if board.usb(reference, &mut |_| ()) {
                let (reference, jobs) = (reference.to_owned(), VecDeque::new());
                computer.devices.push(Device { reference, state: State::Absent, jobs });
                continue;
            }
            for index in 0.. {
                let mut name = String::new();
                if !board.serial(reference, index, &mut |port| name = port.name()) {
                    break;
                }
                computer.add_port(name, USB, reference, index);
            }
        }
        computer
    }

    fn add_port(&mut self, name: String, kind: usize, reference: &str, index: usize) -> &mut Port {
        let path = format!("/dev/tty{}{}", ["USB", "ACM"][kind], self.names[kind]);
        self.names[kind] += 1;
        self.told.push(None);
        self.ports.push(Port::new(name, path, reference, index));
        let last = self.ports.len() - 1;
        &mut self.ports[last]
    }

    /// Serial ports, also those of devices that have been unplugged since. New ones come at the end.
    pub fn ports(&self) -> &[Port] {
        &self.ports
    }
    pub fn port(&mut self, index: usize) -> Option<&mut Port> {
        self.ports.get_mut(index)
    }
    /// The USB devices that are plugged in and configured: a number that stays the same, the part, what it is.
    pub fn devices(&self) -> impl Iterator<Item = (usize, &str, &Description)> {
        self.devices.iter().enumerate().filter_map(|(number, device)| match &device.state {
            State::Known(description, _) => Some((number, device.reference.as_str(), description.as_ref())),
            _ => None,
        })
    }
    /// Something has just appeared and is not configured yet.
    pub fn is_busy(&self) -> bool {
        self.devices.iter().any(|device| matches!(device.state, State::New(_) | State::Asked(_)))
    }
    /// Counts up whenever a device or a port came or went.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    // ---- programs that talk to a device themselves --------------------------------------------------------------
    /// Starts a transfer. False when the device is not there.
    pub fn submit(&mut self, device: usize, id: u64, endpoint: u8, transfer: Transfer) -> bool {
        let Some(device) = self.devices.get_mut(device).filter(|device| matches!(device.state, State::Known(..))) else {
            return false;
        };
        let endpoint = if matches!(endpoint, 0 | 0x80) { 0 } else { endpoint };
        device.jobs.push_back(Job { id, endpoint, transfer, begun: false });
        true
    }
    /// Gives a transfer up. What it did until then is its ending, together with `Trouble::Timeout`.
    pub fn cancel(&mut self, id: u64) -> Option<Ending> {
        for device in &mut self.devices {
            if let Some(at) = device.jobs.iter().position(|job| job.id == id) {
                let transfer = device.jobs.remove(at)?.transfer;
                return Some((transfer.sent(), Err(Trouble::Timeout(transfer.received()))));
            }
        }
        None
    }
    /// The transfers that ended since the last call, in order.
    pub fn take_finished(&mut self) -> Vec<(u64, Ending)> {
        std::mem::take(&mut self.finished)
    }

    fn port_of(&self, device: usize, interface: u8) -> Option<(usize, &'static str)> {
        let State::Known(_, Some(driver)) = &self.devices.get(device)?.state else { return None };
        let index = each!(driver, d => d.port_of(interface))?;
        let reference = &self.devices[device].reference;
        let port = self.ports.iter().position(|port| port.part == *reference && port.index == index)?;
        Some((port, driver.name()))
    }
    /// The interface that a serial port of a device belongs to; the first one if there are two.
    pub fn interface_of(&self, device: usize, port: usize) -> Option<u8> {
        let State::Known(description, Some(driver)) = &self.devices.get(device)?.state else { return None };
        let own = |number: &u8| each!(driver, d => d.port_of(*number)) == Some(port);
        description.interfaces.iter().map(|interface| interface.number).find(own)
    }
    /// The driver of the computer that has this interface.
    pub fn driver(&self, device: usize, interface: u8) -> Option<&'static str> {
        self.port_of(device, interface).filter(|(port, _)| self.ports[*port].ready).map(|(_, name)| name)
    }
    /// Sends the driver away from an interface, and with it the serial port; or lets it come back. False when there was
    /// nothing to do.
    pub fn let_drive(&mut self, device: usize, interface: u8, on: bool) -> bool {
        let Some((port, _)) = self.port_of(device, interface).filter(|(port, _)| self.ports[*port].ready != on) else {
            return false;
        };
        let port = &mut self.ports[port];
        (port.ready, port.open) = (on, false);
        port.to_board.clear();
        if let State::Known(_, Some(driver)) = &mut self.devices[device].state {
            each!(driver, d => d.forget(port.index));
        }
        self.changes += 1;
        true
    }

    // ---- what goes on by itself -----------------------------------------------------------------------------------
    /// Looks after all devices.
    pub fn poll(&mut self, board: &mut dyn Board) {
        let now = board.now();
        for at in 0..self.devices.len() {
            self.follow(board, at, now);
        }
        for (port, told) in self.ports.iter_mut().zip(&mut self.told).filter(|(port, _)| port.device.is_none()) {
            let (part, index) = (port.part.clone(), port.index);
            let changes = &mut self.changes;
            board.serial(&part, index, &mut |chip| {
                *changes += u64::from(port.ready != chip.ready());
                port.ready = chip.ready();
                if !port.open {
                    if told.take().is_some() {
                        chip.configure(Line { baud: port.settings.baud, dtr: false, rts: false });
                    }
                    chip.take();
                    return;
                }
                if told.replace(port.settings) != Some(port.settings) {
                    chip.configure(Line { baud: port.settings.baud, dtr: port.settings.dtr, rts: port.settings.rts });
                }
                port.settled = true;
                if !port.to_board.is_empty() {
                    chip.send(port.to_board.make_contiguous());
                    port.to_board.clear();
                }
                port.receive(&chip.take());
            });
        }
    }

    fn follow(&mut self, board: &mut dyn Board, at: usize, now: Ns) {
        let Self { devices, ports, finished, changes, .. } = self;
        let Device { reference, state, jobs } = &mut devices[at];
        let mut found = None;
        board.usb(reference, &mut |device| {
            if !device.attached() {
                if !matches!(state, State::Absent) {
                    *state = State::Absent;
                    *changes += 1;
                    finished.extend(jobs.drain(..).map(|job| (job.id, (job.transfer.sent(), Err(Trouble::Gone)))));
                    for port in ports.iter_mut().filter(|port| port.part == *reference) {
                        (port.ready, port.open) = (false, false);
                    }
                }
                return;
            }
            match state {
                State::Absent => *state = State::New(now),
                State::New(since) if now >= *since + SETTLE => *state = State::Asked(Enumeration::new()),
                State::New(_) | State::Broken => {}
                State::Asked(questions) => match questions.poll(device) {
                    None => {}
                    Some(Ok(description)) => found = Some(description),
                    Some(Err(_)) => *state = State::Broken,
                },
                State::Known(_, driver) => {
                    // one request at a time on the control endpoint
                    if let Some(driver) = driver
                        && !jobs.iter().any(|job| job.endpoint == 0 && job.begun)
                    {
                        for port in ports.iter_mut().filter(|port| port.part == *reference && port.ready) {
                            each!(driver, d => d.poll(device, port.index, port));
                        }
                    }
                    let asking = driver.as_ref().is_some_and(|driver| each!(driver, d => d.is_asking()));
                    carry_out(jobs, device, asking, finished);
                }
            }
        });
        if let Some(description) = found {
            let reference = reference.clone();
            let driver = Driver::for_device(&description);
            let kind = if matches!(driver, Some(Driver::Cdc(_))) { ACM } else { USB };
            for index in 0..driver.as_ref().map_or(0, |driver| each!(driver, d => d.count())) {
                let name = driver.as_ref().map_or_else(String::new, |driver| each!(driver, d => d.name(index)));
                // the same device again gets its old ports
                let old = self.ports.iter().position(|port| port.part == reference && port.index == index);
                let port = match old {
                    Some(old) => &mut self.ports[old],
                    None => self.add_port(format!("{reference}{name}"), kind, &reference, index),
                };
                (port.device, port.ready) = (Some(description.clone()), true);
            }
            self.devices[at].state = State::Known(Box::new(description), driver);
            self.changes += 1;
        }
    }
}

/// Goes on with the transfers of programs, on each endpoint with the oldest one only.
fn carry_out(jobs: &mut VecDeque<Job>, device: &mut dyn UsbFunction, asking: bool, finished: &mut Vec<(u64, Ending)>) {
    // bit: number of the endpoint, plus 16 for those to the computer
    let mut taken = u32::from(asking);
    jobs.retain_mut(|job| {
        let place = 1 << (job.endpoint & 0x0F | (job.endpoint & 0x80) >> 3);
        if taken & place != 0 {
            return true;
        }
        job.begun = true;
        match job.transfer.poll(device) {
            None => {
                taken |= place;
                true
            }
            Some(result) => {
                finished.push((job.id, (job.transfer.sent(), result)));
                false
            }
        }
    });
}
