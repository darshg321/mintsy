//! What came out of the serial ports, for everybody who wants to read it.
use board::{Line, SerialPort};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use usb::Computer;

/// Bytes kept of each port.
const KEPT: usize = 256 * 1024;
pub const USUAL_BAUD: u32 = 115_200;

/// One port as readers see it.
#[derive(Debug, Clone, Default)]
pub struct Terminal {
    /// "U6 channel B"
    pub name: String,
    /// "/dev/ttyUSB1"
    pub path: String,
    /// The device is there and its driver runs.
    pub ready: bool,
    /// `None` while the port is closed. A closed port loses what the board sends.
    pub baud: Option<u32>,
    /// A program on the network has it.
    pub taken: bool,
    /// Bytes received since the board was switched on, and the last of them.
    pub received: u64,
    pub tail: Arc<[u8]>,
}

impl Terminal {
    /// Everything after the first `seen` bytes, as far as it is still there.
    pub fn after(&self, seen: u64) -> &[u8] {
        let fresh = usize::try_from(self.received.saturating_sub(seen)).unwrap_or(usize::MAX).min(self.tail.len());
        &self.tail[self.tail.len() - fresh..]
    }
}

#[derive(Default)]
struct Port {
    shown: Terminal,
    text: VecDeque<u8>,
    program: Option<(u64, Sender<Vec<u8>>)>,
    /// How far `serial read` has read.
    read: u64,
}

#[derive(Default)]
pub struct Terminals {
    ports: Vec<Port>,
    /// Somebody opened or closed a port on purpose.
    chosen: bool,
}

/// How a port is opened. DTR tells a device that is a serial port itself that somebody listens. Behind a converter chip DTR
/// and RTS are wires, often to a reset pin, so there they are left alone.
fn line(path: &str, baud: u32) -> Line {
    let own = path.contains("ttyACM");
    Line { baud, dtr: own, rts: own }
}

impl Terminals {
    /// Fetches what the ports got since the last call.
    pub fn collect(&mut self, computer: &mut Computer) {
        let count = computer.ports().len();
        self.ports.resize_with(count.max(self.ports.len()), Port::default);
        for (index, own) in self.ports.iter_mut().enumerate() {
            let Some(port) = computer.port(index) else { continue };
            if own.shown.name.is_empty() {
                (own.shown.name, own.shown.path) = (port.name.clone(), port.path.clone());
            }
            own.shown.ready = port.ready;
            // Opening a port can reset a board, as in reality, so with several of them it is up to the user.
            if count == 1 && !self.chosen && own.shown.baud.is_none() {
                own.shown.baud = Some(USUAL_BAUD);
            }
            match own.shown.baud.or(own.program.is_some().then_some(USUAL_BAUD)) {
                Some(baud) if !port.open || port.settings.baud != baud => port.configure(line(&own.shown.path, baud)),
                Some(_) => {}
                None => port.open = false,
            }
            let data = port.take();
            if data.is_empty() {
                continue;
            }
            if let Some((_, program)) = &own.program {
                if program.send(data).is_err() {
                    own.program = None;
                }
                continue; // others would only see the protocol of the program
            }
            own.shown.received += data.len() as u64;
            own.text.extend(data);
            own.text.drain(..own.text.len().saturating_sub(KEPT));
            own.shown.tail = own.text.make_contiguous()[..].into();
        }
    }

    pub fn all(&self) -> Vec<Terminal> {
        self.ports.iter().map(|port| Terminal { taken: port.program.is_some(), ..port.shown.clone() }).collect()
    }

    /// The port that somebody means: its number, a part of its name or its path, or the only one there is.
    pub fn find(&self, wanted: Option<&str>) -> Result<usize, String> {
        let names = || self.ports.iter().map(|port| port.shown.name.as_str()).collect::<Vec<_>>().join(", ");
        match wanted {
            _ if self.ports.is_empty() => {
                Err("the board has no serial port that a computer sees; it may not have started yet".into())
            }
            None if self.ports.len() == 1 => Ok(0),
            // the one that is open is the one that is meant
            None => {
                let mut open = (0..self.ports.len()).filter(|index| self.ports[*index].shown.baud.is_some());
                match (open.next(), open.next()) {
                    (Some(only), None) => Ok(only),
                    _ => Err(format!("which port? There are {}", names())),
                }
            }
            Some(wanted) => {
                let fits = |port: &Port| port.shown.path == wanted || port.shown.name.eq_ignore_ascii_case(wanted);
                let part = |port: &Port| port.shown.name.to_lowercase().contains(&wanted.to_lowercase());
                let number = wanted.parse::<usize>().ok().filter(|index| *index < self.ports.len());
                let found = number.or_else(|| self.ports.iter().position(fits)).or_else(|| self.ports.iter().position(part));
                found.ok_or_else(|| format!("no port {wanted}; there are {}", names()))
            }
        }
    }
    pub fn open(&mut self, port: usize, baud: Option<u32>) {
        self.chosen = true;
        self.ports[port].shown.baud = baud;
    }
    pub fn is_open(&self, port: usize) -> bool {
        self.ports.get(port).is_some_and(|port| port.shown.baud.is_some())
    }

    /// What nobody has read yet with this method.
    pub fn read(&mut self, port: usize) -> Vec<u8> {
        let port = &mut self.ports[port];
        let fresh = port.shown.after(port.read).to_vec();
        port.read = port.shown.received;
        fresh
    }
    /// The same without taking it.
    pub fn unread(&self, port: usize) -> &[u8] {
        self.ports.get(port).map_or(&[], |port| port.shown.after(port.read))
    }

    /// The newest program wins: a browser that lost its network would otherwise block the port.
    pub fn attach(&mut self, client: u64, port: usize, output: Sender<Vec<u8>>) {
        if self.ports.len() <= port {
            self.ports.resize_with(port + 1, Port::default);
        }
        self.ports[port].program = Some((client, output));
    }
    pub fn detach(&mut self, client: u64) {
        for port in &mut self.ports {
            port.program.take_if(|(current, _)| *current == client);
        }
    }
    pub fn port_of(&self, client: u64) -> Option<usize> {
        self.ports.iter().position(|port| port.program.as_ref().is_some_and(|(current, _)| *current == client))
    }

    /// The board was switched on again from the start. Whoever had a port open still has.
    pub fn restart(&mut self) {
        for port in &mut self.ports {
            port.text.clear();
            port.read = 0;
            let shown = &port.shown;
            port.shown = Terminal { name: shown.name.clone(), path: shown.path.clone(), baud: shown.baud, ..Terminal::default() };
        }
    }
}
