//! What came out of the serial ports, for everybody who wants to read it. A port is either simulated all the way up to its driver
//! (`usb::Computer`), or a real file of this computer, while the USB devices of the board are plugged into it.
use crate::line::RealLine;
use board::{Line, SerialPort};
use std::collections::VecDeque;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};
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
    /// Another program has it.
    pub taken: bool,
    /// Why it cannot be opened.
    pub trouble: Option<String>,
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

/// Where the bytes of a port come from.
enum Source {
    /// A port of the simulated computer, by number.
    Simulated(usize),
    /// A file like `/dev/ttyUSB0`. It is only open while somebody wants it, because other programs want it too.
    Real {
        line: Option<RealLine>,
        /// When opening it failed. It is tried again after `PAUSE`.
        failed: Option<Instant>,
    },
}

/// Between two tries to open a port of this computer.
const PAUSE: Duration = Duration::from_millis(500);

struct Port {
    shown: Terminal,
    source: Source,
    text: VecDeque<u8>,
    program: Option<(u64, Sender<Vec<u8>>)>,
    /// How far `serial read` has read.
    read: u64,
}

impl Port {
    fn new(source: Source, name: String, path: String) -> Self {
        let shown = Terminal { name, path, ..Terminal::default() };
        Self { shown, source, text: VecDeque::new(), program: None, read: 0 }
    }
    /// At this speed somebody wants the port open.
    fn wanted(&self) -> Option<u32> {
        self.shown.baud.or(self.program.is_some().then_some(USUAL_BAUD))
    }

    fn take(&mut self, computer: &mut Computer) -> Vec<u8> {
        let (wanted, path) = (self.wanted(), &self.shown.path);
        match &mut self.source {
            Source::Simulated(index) => {
                let Some(port) = computer.port(*index) else { return Vec::new() };
                self.shown.ready = port.ready;
                match wanted {
                    Some(baud) if !port.open || port.settings.baud != baud => port.configure(line(path, baud)),
                    Some(_) => {}
                    None => port.open = false,
                }
                port.take()
            }
            Source::Real { line: port, failed } => {
                let Some(baud) = wanted.filter(|_| self.shown.ready) else {
                    (*port, *failed) = (None, None);
                    return Vec::new();
                };
                let heard = if let Some(port) = port {
                    if port.baud != baud {
                        port.set_baud(baud);
                    }
                    port.take()
                } else if failed.is_none_or(|at| at.elapsed() > PAUSE) {
                    RealLine::open(path.into(), line(path, baud)).map(|new| {
                        *port = Some(new);
                        Vec::new()
                    })
                } else {
                    return Vec::new();
                };
                match heard {
                    Ok(data) => {
                        if port.as_ref().is_some_and(|port| port.is_open) {
                            (self.shown.taken, self.shown.trouble, *failed) = (false, None, None);
                        }
                        data
                    }
                    Err(error) => {
                        (*port, *failed) = (None, Some(Instant::now()));
                        self.shown.taken = error.kind() == ErrorKind::ResourceBusy;
                        self.shown.trouble = Some(format!("{path}: {error}"));
                        Vec::new()
                    }
                }
            }
        }
    }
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
    /// Fetches what the ports got since the last call. `files` are the ports that this computer has now, with their parts.
    pub fn collect(&mut self, computer: &mut Computer, files: &[(String, PathBuf)]) {
        for (index, port) in computer.ports().iter().enumerate() {
            if !self.ports.iter().any(|own| matches!(own.source, Source::Simulated(known) if known == index)) {
                self.ports.push(Port::new(Source::Simulated(index), port.name.clone(), port.path.clone()));
            }
        }
        for (part, path) in files {
            let path = path.display().to_string();
            if !self.ports.iter().any(|own| own.shown.path == path && matches!(own.source, Source::Real { .. })) {
                let name = format!("{part} {}", path.trim_start_matches("/dev/"));
                self.ports.push(Port::new(Source::Real { line: None, failed: None }, name, path));
            }
        }
        let only_one = self.ports.len() == 1;
        for own in &mut self.ports {
            match own.source {
                // Opening a port can reset a board, as in reality, so with several of them it is up to the user.
                Source::Simulated(_) if only_one && !self.chosen && own.shown.baud.is_none() => {
                    own.shown.baud = Some(USUAL_BAUD);
                }
                Source::Simulated(_) => {}
                Source::Real { .. } => own.shown.ready = files.iter().any(|(_, path)| *path == *Path::new(&own.shown.path)),
            }
            let data = own.take(computer);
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
        self.ports
            .iter()
            .map(|port| Terminal { taken: port.shown.taken || port.program.is_some(), ..port.shown.clone() })
            .collect()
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
    /// Sends bytes to the board. `Err` when nothing is there that could take them.
    pub fn send(&mut self, computer: &mut Computer, port: usize, data: &[u8]) -> Result<(), String> {
        let own = self.ports.get_mut(port).ok_or("this port is gone")?;
        let name = &own.shown.name;
        let absent = || format!("the computer does not see {name} now: no supply, no cable, or its program has not started it");
        match &mut own.source {
            Source::Simulated(index) => {
                let port = computer.port(*index).filter(|port| port.ready).ok_or_else(absent)?;
                port.send(data);
            }
            Source::Real { line: Some(port), .. } if own.shown.ready => port.send(data.to_vec()),
            Source::Real { .. } => return Err(absent()),
        }
        Ok(())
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
        if let Some(port) = self.ports.get_mut(port) {
            port.program = Some((client, output));
        }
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
            if let Source::Real { line, failed } = &mut port.source {
                (*line, *failed) = (None, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// Looks again and again, as a running board does, until `done` holds.
    fn wait(terminals: &mut Terminals, files: &[(String, PathBuf)], mut done: impl FnMut(&mut Terminals) -> bool) {
        let mut computer = Computer::new(&mut board::Fabric::default(), []);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            terminals.collect(&mut computer, files);
            if done(terminals) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("nothing happened");
    }

    /// The other end of a pseudo terminal stands for the driver of a USB serial port.
    #[test]
    fn a_port_of_this_computer_is_opened_only_on_demand_and_comes_back() {
        let mut device = linux::Terminal::new().unwrap();
        let mut computer = Computer::new(&mut board::Fabric::default(), []);
        let files = [("U6".to_owned(), device.path.clone())];
        let mut terminals = Terminals::default();
        terminals.collect(&mut computer, &files);
        let port = terminals.find(Some("U6")).unwrap();
        let shown = terminals.all()[port].clone();
        assert_eq!((shown.ready, shown.baud), (true, None), "other programs may want it");

        terminals.open(port, Some(9600));
        let mut heard = Vec::new();
        device.ours.write_all(b"hello\n").unwrap();
        wait(&mut terminals, &files, |terminals| {
            heard.extend(terminals.read(port));
            heard == b"hello\n"
        });
        terminals.send(&mut computer, port, b"status\r\n").unwrap();
        let (mut told, mut buffer) = (Vec::<u8>::new(), [0; 16]);
        wait(&mut terminals, &files, |_| {
            let count = device.ours.read(&mut buffer).unwrap_or(0);
            told.extend(&buffer[..count]);
            told == b"status\r\n"
        });
        assert_eq!(terminals.all()[port].trouble, None);

        // the cable is pulled and put back
        terminals.collect(&mut computer, &[]);
        assert!(!terminals.all()[port].ready && terminals.send(&mut computer, port, b"x").unwrap_err().contains("no cable"));
        heard.clear();
        device.ours.write_all(b"again\n").unwrap();
        wait(&mut terminals, &files, |terminals| {
            heard.extend(terminals.read(port));
            heard == b"again\n"
        });
    }

    #[test]
    fn a_port_that_cannot_be_opened_says_why() {
        let mut terminals = Terminals::default();
        let files = [("U6".to_owned(), PathBuf::from("/dev/ttyNotThere"))];
        terminals.collect(&mut Computer::new(&mut board::Fabric::default(), []), &files);
        terminals.open(0, Some(9600));
        wait(&mut terminals, &files, |terminals| {
            terminals.all()[0].trouble.as_ref().is_some_and(|why| why.starts_with("/dev/ttyNotThere: "))
        });
    }
}
