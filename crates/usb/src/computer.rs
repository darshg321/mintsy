//! The computer: it notices what is plugged in, has a serial port for everything that is one, and carries out the
//! transfers of programs that talk to a device themselves.
use crate::bridge::Bridge;
use crate::cdc_acm::CdcAcm;
use crate::descriptors::{Description, Enumeration};
use crate::ftdi_sio::FtdiSio;
use crate::jobs::{Ending, Jobs};
use crate::port::Port;
use crate::transfer::{SETTLE, Transfer};
use crate::{Board, FRAME, Settings};
use board::{Line, Ns, UsbFunction};

enum Driver {
    Ftdi(FtdiSio),
    Cdc(CdcAcm),
    Bridge(Bridge),
}

impl Driver {
    fn for_device(device: &Description) -> Option<Self> {
        let ftdi = || FtdiSio::new(device).map(Self::Ftdi);
        let bridge = || Bridge::new(device).map(Self::Bridge);
        ftdi().or_else(bridge).or_else(|| CdcAcm::new(device).map(Self::Cdc))
    }
    /// As Linux calls it.
    fn name(&self) -> &'static str {
        match self {
            Self::Ftdi(_) => "ftdi_sio",
            Self::Cdc(_) => "cdc_acm",
            Self::Bridge(driver) => driver.driver(),
        }
    }
    /// Serial ports of the device, and what to call each of them.
    fn count(&self) -> usize {
        match self {
            Self::Ftdi(driver) => driver.count(),
            Self::Cdc(driver) => driver.count(),
            Self::Bridge(_) => 1,
        }
    }
    fn port_name(&self, index: usize) -> String {
        match self {
            Self::Ftdi(driver) => driver.name(index),
            Self::Cdc(driver) => driver.name(index),
            Self::Bridge(_) => String::new(),
        }
    }
    /// The port that an interface belongs to.
    fn port_of(&self, interface: u8) -> Option<usize> {
        match self {
            Self::Ftdi(driver) => driver.port_of(interface),
            Self::Cdc(driver) => driver.port_of(interface),
            Self::Bridge(_) => (interface == 0).then_some(0),
        }
    }
    fn is_asking(&self) -> bool {
        match self {
            Self::Ftdi(driver) => driver.is_asking(),
            Self::Cdc(driver) => driver.is_asking(),
            Self::Bridge(driver) => driver.is_asking(),
        }
    }
    fn forget(&mut self, index: usize) {
        match self {
            Self::Ftdi(driver) => driver.forget(index),
            Self::Cdc(driver) => driver.forget(index),
            Self::Bridge(driver) => driver.forget(),
        }
    }
    fn poll(&mut self, device: &mut dyn UsbFunction, port: &mut Port) {
        match self {
            Self::Ftdi(driver) => driver.poll(device, port.index, port),
            Self::Cdc(driver) => driver.poll(device, port.index, port),
            Self::Bridge(driver) => driver.poll(device, port),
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

struct Device {
    reference: String,
    state: State,
    /// Transfers of programs.
    jobs: Jobs,
}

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

/// How often the computer looks while nobody uses a device.
const QUIET: Ns = 1_000_000;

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
                let (reference, jobs) = (reference.to_owned(), Jobs::default());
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
        device.jobs.add(id, endpoint, transfer);
        true
    }
    /// Gives a transfer up. What it did until then is its ending, together with `Trouble::Timeout`.
    pub fn cancel(&mut self, id: u64) -> Option<Ending> {
        self.devices.iter_mut().find_map(|device| device.jobs.cancel(id))
    }
    /// The transfers that ended since the last call, in order.
    pub fn take_finished(&mut self) -> Vec<(u64, Ending)> {
        std::mem::take(&mut self.finished)
    }

    fn port_of(&self, device: usize, interface: u8) -> Option<(usize, &'static str)> {
        let State::Known(_, Some(driver)) = &self.devices.get(device)?.state else { return None };
        let index = driver.port_of(interface)?;
        let reference = &self.devices[device].reference;
        let port = self.ports.iter().position(|port| port.part == *reference && port.index == index)?;
        Some((port, driver.name()))
    }
    /// The interface that a serial port of a device belongs to; the first one if there are two.
    pub fn interface_of(&self, device: usize, port: usize) -> Option<u8> {
        let State::Known(description, Some(driver)) = &self.devices.get(device)?.state else { return None };
        let own = |number: &u8| driver.port_of(*number) == Some(port);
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
            driver.forget(port.index);
        }
        self.changes += 1;
        true
    }

    /// Lets this much time pass, and looks after the devices all the while: often while a program uses one of them. The looks are
    /// at fixed points in time, so that it does not matter in how many pieces the time passes.
    pub fn run_for(&mut self, board: &mut dyn Board, ns: Ns) -> Result<(), String> {
        let end = board.now() + ns;
        while board.now() < end {
            let is_used = self.ports.iter().any(|port| port.open && port.device.is_some());
            let step = if is_used || self.devices.iter().any(|device| device.jobs.is_busy()) { FRAME } else { QUIET };
            let now = board.now();
            let next = (now / step + 1) * step;
            board.run_for(next.min(end) - now)?;
            if next <= end {
                self.poll(board);
            }
        }
        Ok(())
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
                    finished.extend(jobs.drop_all());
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
                        && !jobs.is_asking()
                    {
                        for port in ports.iter_mut().filter(|port| port.part == *reference && port.ready) {
                            driver.poll(device, port);
                        }
                    }
                    let asking = driver.as_ref().is_some_and(Driver::is_asking);
                    jobs.poll(device, asking, finished);
                }
            }
        });
        if let Some(description) = found {
            let reference = reference.clone();
            let driver = Driver::for_device(&description);
            let kind = if matches!(driver, Some(Driver::Cdc(_))) { ACM } else { USB };
            for index in 0..driver.as_ref().map_or(0, Driver::count) {
                let name = driver.as_ref().map_or_else(String::new, |driver| driver.port_name(index));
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
