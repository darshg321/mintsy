//! What came out of the serial ports, for everybody who wants to read it. A port is either simulated all the way up to its driver
//! (`usb::Computer`), or a real file of this computer, while the USB devices of the board are plugged into it.
use crate::line::{OTHERS, RealLine};
use board::{Line, SerialPort};
use host::time::{Duration, Instant};
use std::path::{Path, PathBuf};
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
    /// "/dev/ttyUSB1", while this computer has the port. A simulated one has no file.
    pub path: Option<String>,
    /// The chip is the serial port itself, not one behind a converter: it has no speed, and its lines reset nothing.
    pub own: bool,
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
        after(&self.tail, self.received, seen)
    }
}
fn after(tail: &[u8], received: u64, seen: u64) -> &[u8] {
    let fresh = usize::try_from(received.saturating_sub(seen)).unwrap_or(usize::MAX).min(tail.len());
    &tail[tail.len() - fresh..]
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
/// When another program had it: some open a port several times, one time after the other.
const AFTER_OTHERS: Duration = Duration::from_secs(2);

struct Port {
    /// Its `tail` is as old as the last time that somebody looked.
    shown: Terminal,
    source: Source,
    /// The last bytes that came, up to twice as many as are kept, so that they are not moved for every new one.
    text: Vec<u8>,
    /// There is more in it than in `shown`.
    is_old: bool,
    program: Option<(u64, Sender<Vec<u8>>)>,
    /// How far `serial read` has read.
    read: u64,
    /// So many commands have it open for as long as they take.
    borrowed: u32,
}

impl Port {
    fn new(source: Source, name: String, path: Option<String>, own: bool) -> Self {
        let shown = Terminal { name, path, own, ..Terminal::default() };
        Self { shown, source, text: Vec::new(), is_old: false, program: None, read: 0, borrowed: 0 }
    }
    fn tail(&self) -> &[u8] {
        &self.text[self.text.len().saturating_sub(KEPT)..]
    }
    /// What nobody has read with `serial read`.
    fn unread(&self) -> &[u8] {
        after(self.tail(), self.shown.received, self.read)
    }
    /// At this speed somebody wants the port open.
    fn wanted(&self) -> Option<u32> {
        self.shown.baud.or((self.program.is_some() || self.borrowed > 0).then_some(USUAL_BAUD))
    }

    fn take(&mut self, computer: &mut Computer, program: &Path) -> Vec<u8> {
        let (wanted, own) = (self.wanted(), self.shown.own);
        match &mut self.source {
            Source::Simulated(index) => {
                let Some(port) = computer.port(*index) else { return Vec::new() };
                self.shown.ready = port.ready;
                set_up(port, own, wanted);
                port.take()
            }
            Source::Real { line: port, failed } => {
                let Some(baud) = wanted.filter(|_| self.shown.ready) else {
                    (*port, *failed) = (None, None);
                    return Vec::new();
                };
                if port.as_ref().is_some_and(|port| port.baud != baud) {
                    *port = None; // and open it anew
                }
                let heard = if let Some(port) = port {
                    port.take()
                } else if failed.is_none_or(|at| at.elapsed() > if self.shown.taken { AFTER_OTHERS } else { PAUSE }) {
                    let opened = RealLine::open(program, self.shown.path.as_deref().unwrap_or_default(), line(own, baud));
                    opened.map_err(|error| error.to_string()).map(|new| {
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
                    Err(why) => {
                        (*port, *failed) = (None, Some(Instant::now()));
                        self.shown.taken = why.contains("busy") || why.contains(OTHERS);
                        self.shown.trouble = Some(why);
                        Vec::new()
                    }
                }
            }
        }
    }
}

#[derive(Default)]
pub struct Terminals {
    /// This program, which holds real ports in processes of their own: see `line`.
    program: PathBuf,
    ports: Vec<Port>,
    /// Somebody opened or closed a port on purpose.
    chosen: bool,
}

/// How a port is opened. DTR tells a device that is a serial port itself that somebody listens. Behind a converter chip DTR
/// and RTS are wires, often to a reset pin, so there they are left alone.
const fn line(own: bool, baud: u32) -> Line {
    Line { baud, dtr: own, rts: own }
}
/// Opens or closes a port of the simulated computer, or changes its speed.
fn set_up(port: &mut usb::Port, own: bool, wanted: Option<u32>) {
    match wanted {
        Some(baud) if !port.open || port.settings.baud != baud => port.configure(line(own, baud)),
        Some(_) => {}
        None => port.open = false,
    }
}
/// The drivers of Linux name them so.
fn is_own(path: &str) -> bool {
    path.contains("ttyACM")
}

impl Terminals {
    /// With this program to hold real ports.
    pub fn with(program: PathBuf) -> Self {
        Self { program, ..Self::default() }
    }

    /// Fetches what the ports got since the last call. `files` are the ports that this computer has now, with their parts.
    pub fn collect(&mut self, computer: &mut Computer, files: &[(String, PathBuf)]) {
        for (index, port) in computer.ports().iter().enumerate() {
            if !self.ports.iter().any(|own| matches!(own.source, Source::Simulated(known) if known == index)) {
                self.ports.push(Port::new(Source::Simulated(index), port.name.clone(), None, is_own(&port.path)));
            }
        }
        for (part, path) in files {
            let path = path.display().to_string();
            if !self.ports.iter().any(|own| own.shown.path.as_ref() == Some(&path) && matches!(own.source, Source::Real { .. })) {
                let name = format!("{part} {}", path.trim_start_matches("/dev/"));
                self.ports.push(Port::new(Source::Real { line: None, failed: None }, name, Some(path.clone()), is_own(&path)));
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
                Source::Real { .. } => own.shown.ready = files.iter().any(|(_, path)| path.to_str() == own.shown.path.as_deref()),
            }
            let data = own.take(computer, &self.program);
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
            if own.text.len() > 2 * KEPT {
                own.text.drain(..own.text.len() - KEPT);
            }
            own.is_old = true;
        }
    }

    pub fn all(&mut self) -> Vec<Terminal> {
        let look = |port: &mut Port| {
            if std::mem::take(&mut port.is_old) {
                port.shown.tail = port.tail().into();
            }
            Terminal { taken: port.shown.taken || port.program.is_some(), ..port.shown.clone() }
        };
        self.ports.iter_mut().map(look).collect()
    }

    pub const fn count(&self) -> usize {
        self.ports.len()
    }
    /// How a port is, with an old `tail`: `all` has the text.
    pub fn about(&self, port: usize) -> &Terminal {
        &self.ports[port].shown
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
                let fits =
                    |port: &Port| port.shown.path.as_deref() == Some(wanted) || port.shown.name.eq_ignore_ascii_case(wanted);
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
        let wanted = own.wanted();
        let name = &own.shown.name;
        let absent = || format!("the computer does not see {name} now: no supply, no cable, or its program has not started it");
        match &mut own.source {
            Source::Simulated(index) => {
                let port = computer.port(*index).filter(|port| port.ready).ok_or_else(absent)?;
                // no time may have passed since it was opened
                set_up(port, own.shown.own, wanted);
                port.send(data);
            }
            Source::Real { line: Some(port), .. } if own.shown.ready => port.send(data.to_vec()),
            Source::Real { .. } if own.shown.ready => return Err(format!("{name} is closed: `serial open` opens it")),
            Source::Real { .. } => return Err(absent()),
        }
        Ok(())
    }
    /// For one command: a port of this computer is let go of afterwards, because other programs want it too. A simulated one is nobody
    /// else's, and stays open.
    pub fn borrow(&mut self, port: usize) {
        match self.ports.get_mut(port) {
            Some(own) if matches!(own.source, Source::Real { .. }) => own.borrowed += 1,
            Some(own) if own.shown.baud.is_none() => self.open(port, Some(USUAL_BAUD)),
            _ => {}
        }
    }
    pub fn give_back(&mut self, port: usize) {
        if let Some(own) = self.ports.get_mut(port) {
            own.borrowed = own.borrowed.saturating_sub(1);
        }
    }
    /// It is open, and what is sent arrives.
    pub fn is_ready(&self, port: usize) -> bool {
        self.ports.get(port).is_some_and(|own| match &own.source {
            Source::Simulated(_) => own.shown.ready,
            Source::Real { line, .. } => line.as_ref().is_some_and(|line| line.is_open),
        })
    }
    pub fn is_open(&self, port: usize) -> bool {
        self.ports.get(port).is_some_and(|port| port.shown.baud.is_some())
    }

    /// What nobody has read yet with this method.
    pub fn read(&mut self, port: usize) -> Vec<u8> {
        let port = &mut self.ports[port];
        let fresh = port.unread().to_vec();
        port.read = port.shown.received;
        fresh
    }
    /// The same without taking it.
    pub fn unread(&self, port: usize) -> &[u8] {
        self.ports.get(port).map_or(&[], Port::unread)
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
            // commands that waited for something from it are over without an answer
            (port.read, port.is_old, port.borrowed) = (0, false, 0);
            let shown = &port.shown;
            port.shown = Terminal {
                name: shown.name.clone(),
                path: shown.path.clone(),
                own: shown.own,
                baud: shown.baud,
                ..Terminal::default()
            };
            if let Source::Real { line, failed } = &mut port.source {
                (*line, *failed) = (None, None);
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Looks again and again, as a running board does, until `done` holds.
    fn wait(terminals: &mut Terminals, files: &[(String, PathBuf)], mut done: impl FnMut(&mut Terminals) -> bool) {
        let mut computer = Computer::new(&mut board::Fabric::default(), []);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            terminals.collect(&mut computer, files);
            if done(terminals) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("nothing happened");
    }

    /// A holder of ports that answers what it is told, and says at once whom it holds.
    pub fn holder(name: &str, script: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("boardsim-{name}-{}.sh", std::process::id()));
        // Written by another process. If this one did it, a program that another thread starts at that moment would have the file open
        // too, for a moment longer, and what somebody writes to cannot be started: "Text file busy".
        let mut writer = std::process::Command::new("sh");
        writer.args(["-c", "printf '%s\\n' '#!/bin/sh' \"$1\" > \"$0\" && chmod 700 \"$0\""]).arg(&path).arg(script);
        assert!(writer.status().unwrap().success());
        path
    }

    #[test]
    fn a_command_that_ends_with_the_board_leaves_no_port_open() {
        let mut terminals = Terminals::default();
        let files = [("U1".to_owned(), PathBuf::from("/dev/ttyUSB7"))];
        terminals.collect(&mut Computer::new(&mut board::Fabric::default(), []), &files);
        terminals.borrow(0);
        assert_eq!(terminals.ports[0].wanted(), Some(USUAL_BAUD));
        terminals.restart();
        assert_eq!(terminals.ports[0].wanted(), None);
    }

    #[test]
    fn what_a_test_writes_can_be_started_at_once() {
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        std::process::Command::new("true").status().unwrap();
                    }
                });
            }
            let started: Vec<_> = (0..200)
                .map(|number| {
                    let program = holder(&format!("busy-{number}"), "exit 0");
                    let started = std::process::Command::new(&program).status().map_err(|error| error.to_string());
                    std::fs::remove_file(program).unwrap();
                    started.map(|status| status.success())
                })
                .collect();
            done.store(true, Ordering::Relaxed);
            assert!(started.iter().all(|started| *started == Ok(true)), "{started:?}");
        });
    }

    #[test]
    fn a_port_of_this_computer_is_held_only_on_demand_and_comes_back() {
        let program = holder("echo", "printf '+%s\\n' \"$*\"; exec cat");
        let mut computer = Computer::new(&mut board::Fabric::default(), []);
        let files = [("U6".to_owned(), PathBuf::from("/dev/ttyUSB7"))];
        let mut terminals = Terminals::with(program.clone());
        terminals.collect(&mut computer, &files);
        let shown = terminals.all()[0].clone();
        assert_eq!((shown.name.as_str(), shown.ready, shown.baud), ("U6 ttyUSB7", true, None), "other programs may want it");
        assert!(terminals.send(&mut computer, 0, b"x").is_err(), "it is not open");

        // the lines of a converter chip are left alone: they often reset the board
        let greeting = b"hold-port /dev/ttyUSB7 9600 0 0\n";
        let mut heard = Vec::new();
        terminals.open(0, Some(9600));
        wait(&mut terminals, &files, |terminals| {
            heard.extend(terminals.read(0));
            heard == greeting
        });
        terminals.send(&mut computer, 0, b"status\r\n").unwrap();
        wait(&mut terminals, &files, |terminals| {
            heard.extend(terminals.read(0));
            heard.ends_with(b"status\r\n")
        });
        assert_eq!(terminals.all()[0].trouble, None);

        // the cable is pulled and put back
        terminals.collect(&mut computer, &[]);
        assert!(!terminals.all()[0].ready && terminals.send(&mut computer, 0, b"x").unwrap_err().contains("no cable"));
        heard.clear();
        wait(&mut terminals, &files, |terminals| {
            heard.extend(terminals.read(0));
            heard == greeting
        });
        std::fs::remove_file(program).unwrap();
    }

    #[test]
    fn of_much_text_the_end_is_kept() {
        let program = holder("much", "printf +; yes 0123456789 | head -c 800000; echo end; exec cat");
        let mut terminals = Terminals::with(program.clone());
        let files = [("U6".to_owned(), PathBuf::from("/dev/ttyUSB7"))];
        terminals.collect(&mut Computer::new(&mut board::Fabric::default(), []), &files);
        terminals.open(0, Some(9600));
        wait(&mut terminals, &files, |terminals| terminals.about(0).received == 800_004);
        let shown = terminals.all().remove(0);
        assert_eq!((shown.tail.len(), shown.tail.ends_with(b"789\n012end\n")), (KEPT, true));
        assert_eq!(*terminals.read(0), *shown.tail);
        assert!(terminals.read(0).is_empty() && terminals.unread(0).is_empty());
        std::fs::remove_file(program).unwrap();
    }

    #[test]
    fn a_port_that_cannot_be_opened_says_why() {
        let program = holder("fails", "echo 'boardsim: /dev/ttyUSB7: Device or resource busy' >&2; exit 2");
        let mut terminals = Terminals::with(program.clone());
        let files = [("U6".to_owned(), PathBuf::from("/dev/ttyUSB7"))];
        terminals.collect(&mut Computer::new(&mut board::Fabric::default(), []), &files);
        terminals.open(0, Some(9600));
        wait(&mut terminals, &files, |terminals| terminals.all()[0].trouble.is_some());
        let shown = &terminals.all()[0];
        assert_eq!((shown.taken, shown.trouble.as_deref()), (true, Some("/dev/ttyUSB7: Device or resource busy")));
        std::fs::remove_file(program).unwrap();
    }
}
