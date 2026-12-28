//! Serial ports: each is a pseudo terminal whose other end is here. What such a terminal lacks, the modem lines, the
//! speed on the wire, breaks and waiting until everything is sent, is added by answering those `ioctl`s.
use super::caller::{Caller, word};
use crate::port::{Flow, Parity, Port, Settings};
use board::Ns;
use linux::error::EFAULT;
use linux::{Answer, Call, Terminal};
use std::io::{ErrorKind, Read, Write};

/// `asm-generic/ioctls.h`
const SET: [u32; 3] = [0x5402, 0x5403, 0x5404];
const SET2: [u32; 3] = [0x402C_542B, 0x402C_542C, 0x402C_542D];
const DRAIN: u32 = 0x5409;
const FLUSH: u32 = 0x540B;
const GET_LINES: u32 = 0x5415;
const RAISE_LINES: u32 = 0x5416;
const DROP_LINES: u32 = 0x5417;
const SET_LINES: u32 = 0x5418;
const BREAK: u32 = 0x5425;
const BREAK_ON: u32 = 0x5427;
const BREAK_OFF: u32 = 0x5428;

pub(super) const REQUESTS: [u32; 15] = [
    SET[0],
    SET[1],
    SET[2],
    SET2[0],
    SET2[1],
    SET2[2],
    DRAIN,
    FLUSH,
    GET_LINES,
    RAISE_LINES,
    DROP_LINES,
    SET_LINES,
    BREAK,
    BREAK_ON,
    BREAK_OFF,
];

/// `TIOCM_*`
const DTR: u32 = 0x002;
const RTS: u32 = 0x004;
const CTS: u32 = 0x020;
const DCD: u32 = 0x040;
const RI: u32 = 0x080;
const DSR: u32 = 0x100;

/// A break that nobody ends lasts "between 0.25 and 0.5 seconds", `man 3 tcsendbreak`.
const BREAK_TIME: Ns = 250_000_000;
/// The buffer that a driver has for a port. More stays with the program, which then waits.
const BUFFER: usize = 4096;

/// How far a call that has to wait has come.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Everything written before has to go out first.
    Drain,
    /// The chip gets new settings; what to answer then.
    Settle(Answer),
    Break(Ns),
}

pub(super) struct Tty {
    /// Number in `Computer`. `None` while no port uses this terminal.
    pub port: Option<usize>,
    /// "ttyUSB0"
    pub name: String,
    pub terminal: Terminal,
    pub watched: i32,
    pub opened: u32,
    steps: Vec<(u64, Step)>,
}

impl Tty {
    pub fn new(terminal: Terminal, watched: i32) -> Self {
        Self { port: None, name: String::new(), terminal, watched, opened: 0, steps: Vec::new() }
    }

    /// A program opened the port: DTR and RTS go up, as Linux has it.
    pub fn open(&mut self, port: &mut Port) {
        self.opened += 1;
        if !port.open {
            (port.settings.dtr, port.settings.rts, port.settings.sends_break) = (true, true, false);
            (port.open, port.settled) = (true, false);
            port.from_board.clear();
        }
    }
    pub fn close(&mut self) {
        self.opened = self.opened.saturating_sub(1);
    }

    /// Takes what programs wrote, at most until `limit` bytes wait.
    fn take(&mut self, port: &mut Port, limit: usize) {
        let mut buffer = [0; BUFFER];
        while port.to_board.len() < limit {
            let room = buffer.len().min(limit - port.to_board.len());
            match self.terminal.ours.read(&mut buffer[..room]) {
                Ok(count @ 1..) => port.to_board.extend(&buffer[..count]),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                _ => return,
            }
        }
    }
    /// Moves data both ways. True when the program got something.
    pub fn exchange(&mut self, port: &mut Port) -> bool {
        if !port.open {
            return false;
        }
        let mut gave = false;
        self.take(port, BUFFER);
        while !port.from_board.is_empty() {
            match self.terminal.ours.write(port.from_board.make_contiguous()) {
                Ok(count @ 1..) => {
                    gave = true;
                    drop(port.from_board.drain(..count));
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                // the program does not read; `Port` keeps some of it
                _ => break,
            }
        }
        // the last program is gone, and so is what it wrote
        if self.opened == 0 && port.to_board.is_empty() {
            port.open = false;
        }
        gave
    }

    /// `None` when the answer has to wait: ask again after the board has run on.
    pub fn answer(&mut self, call: &Call, port: &mut Port, now: Ns) -> Option<Answer> {
        let at = self.steps.iter().position(|(id, _)| *id == call.id);
        let step = match at {
            Some(at) => self.steps.swap_remove(at).1,
            None => match self.begin(call, port) {
                Ok(step) => step,
                Err(answer) => return Some(answer),
            },
        };
        let next = match step {
            Step::Drain if !port.to_board.is_empty() => step,
            Step::Drain => match Self::drained(call, port, now) {
                Ok(step) => step,
                Err(answer) => return Some(answer),
            },
            Step::Settle(answer) if port.settled => return Some(answer),
            Step::Break(until) if now >= until => {
                (port.settings.sends_break, port.settled) = (false, false);
                Step::Settle(Answer::Value(0))
            }
            Step::Settle(_) | Step::Break(_) => step,
        };
        self.steps.push((call.id, next));
        None
    }

    /// What a new call has to wait for, or its answer.
    fn begin(&mut self, call: &Call, port: &mut Port) -> Result<Step, Answer> {
        let (caller, request, argument) = (Caller(call.thread), call.args[1] as u32, call.args[2]);
        let mut settings = port.settings;
        match request {
            GET_LINES => {
                let modem = port.modem;
                let lines = [
                    (settings.dtr, DTR),
                    (settings.rts, RTS),
                    (modem.cts, CTS),
                    (modem.dsr, DSR),
                    (modem.ri, RI),
                    (modem.dcd, DCD),
                ];
                let word = lines.iter().filter(|(on, _)| *on).fold(0, |word, (_, bit)| word | bit);
                let written = caller.write(argument, &word.to_ne_bytes());
                return Err(if written.is_some() { Answer::Value(0) } else { Answer::Error(EFAULT) });
            }
            RAISE_LINES | DROP_LINES | SET_LINES => {
                let lines = caller.read_word(argument).ok_or(Answer::Error(EFAULT))?;
                for (line, bit) in [(&mut settings.dtr, DTR), (&mut settings.rts, RTS)] {
                    match request {
                        SET_LINES => *line = lines & bit != 0,
                        _ if lines & bit != 0 => *line = request == RAISE_LINES,
                        _ => {}
                    }
                }
            }
            BREAK_ON | BREAK_OFF => settings.sends_break = request == BREAK_ON,
            FLUSH => {
                // 0: what came in, 1: what is to go out, 2: both. The kernel looks after what is in the terminal.
                if argument != 1 {
                    port.from_board.clear();
                }
                if argument != 0 {
                    self.take(port, usize::MAX);
                    port.to_board.clear();
                }
                return Err(Answer::Proceed);
            }
            _ => {
                // what was written before goes out with the old settings
                self.take(port, usize::MAX);
                return if request == SET[0] || request == SET2[0] { Self::set(call, port) } else { Ok(Step::Drain) };
            }
        }
        Ok(Self::settle(port, settings, Answer::Value(0)))
    }
    /// Everything is sent.
    fn drained(call: &Call, port: &mut Port, now: Ns) -> Result<Step, Answer> {
        let (request, argument) = (call.args[1] as u32, call.args[2]);
        match request {
            // `tcdrain` is a break that is none
            DRAIN if argument != 0 => Err(Answer::Value(0)),
            DRAIN | BREAK => {
                (port.settings.sends_break, port.settled) = (true, false);
                Ok(Step::Break(now + BREAK_TIME))
            }
            _ => {
                if request == SET[2] || request == SET2[2] {
                    port.from_board.clear();
                }
                Self::set(call, port)
            }
        }
    }
    /// Reads the new settings of the terminal. The kernel gets them too, for itself.
    fn set(call: &Call, port: &mut Port) -> Result<Step, Answer> {
        let long = SET2.contains(&(call.args[1] as u32));
        let data = Caller(call.thread).read(call.args[2], if long { 44 } else { 36 }).ok_or(Answer::Error(EFAULT))?;
        Ok(Self::settle(port, read_settings(&data, port.settings), Answer::Proceed))
    }
    fn settle(port: &mut Port, settings: Settings, answer: Answer) -> Step {
        if port.settings != settings {
            (port.settings, port.settled) = (settings, false);
        }
        Step::Settle(answer)
    }
}

/// `struct termios` or `struct termios2`, `asm-generic/termbits.h`.
fn read_settings(data: &[u8], old: Settings) -> Settings {
    const SPEEDS: [u32; 16] = [0, 50, 75, 110, 134, 150, 200, 300, 600, 1200, 1800, 2400, 4800, 9600, 19_200, 38_400];
    const FAST: [u32; 15] = [
        57_600, 115_200, 230_400, 460_800, 500_000, 576_000, 921_600, 1_000_000, 1_152_000, 1_500_000, 2_000_000, 2_500_000,
        3_000_000, 3_500_000, 4_000_000,
    ];
    let flags = word(data, 8);
    let code = flags & 0o17;
    let baud = match (flags & 0o10000 != 0, code) {
        (false, _) => SPEEDS[code as usize],
        // any speed, in a field of its own
        (true, 0) => word(data, 40),
        (true, _) => FAST[code as usize - 1],
    };
    let parity = match (flags & 0o400 != 0, flags & 0o1000 != 0, flags & 0o10_000_000_000 != 0) {
        (false, ..) => Parity::None,
        (true, true, false) => Parity::Odd,
        (true, false, false) => Parity::Even,
        (true, true, true) => Parity::Mark,
        (true, false, true) => Parity::Space,
    };
    Settings {
        // speed 0 hangs up
        baud: if baud == 0 { old.baud } else { baud },
        dtr: old.dtr && baud != 0,
        rts: old.rts && baud != 0,
        // 5 and 6 bits are not simulated
        bits: if flags & 0o60 == 0o60 { 8 } else { 7 },
        parity,
        two_stop: flags & 0o100 != 0,
        flow: if flags & 0o20_000_000_000 == 0 { Flow::None } else { Flow::RtsCts },
        sends_break: old.sends_break,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn termios(flags: u32, speed: u32) -> Vec<u8> {
        let mut data = vec![0; 44];
        data[8..12].copy_from_slice(&flags.to_ne_bytes());
        data[40..44].copy_from_slice(&speed.to_ne_bytes());
        data
    }

    /// Flags as `stty -F /dev/ttyUSB0 ... ; stty -g` prints them.
    #[test]
    fn settings_from_a_program() {
        let old = Settings { dtr: true, rts: false, ..Settings::default() };
        let read = |flags, speed| read_settings(&termios(flags, speed), old);
        let plain = read(0xCBD, 0);
        assert_eq!((plain.baud, plain.bits, plain.parity, plain.two_stop), (9600, 8, Parity::None, false));
        assert_eq!((plain.dtr, plain.rts, plain.flow), (true, false, Flow::None));
        assert_eq!(read(0x1CB2, 0).baud, 115_200);
        assert_eq!(read(0x1CB4, 0).baud, 460_800);
        assert_eq!(read(0x1CB7, 0).baud, 921_600);
        assert_eq!(read(0x1CB0, 74_880).baud, 74_880);
        let other = read(0x8000_0000 | 0x3AD | 0x40, 0);
        assert_eq!((other.bits, other.parity, other.two_stop, other.flow), (7, Parity::Odd, true, Flow::RtsCts));
        let hung_up = read(0xCB0, 0);
        assert_eq!((hung_up.baud, hung_up.dtr), (9600, false));
    }
}
