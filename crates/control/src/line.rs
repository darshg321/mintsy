//! A serial port of this computer, held by a small process of its own.
//!
//! The driver of such a port asks the USB device and waits for its answer when the port is opened, closed or set. Here the
//! device is the simulated board, so the process of the board never opens the port, in no thread: if the board stopped
//! answering meanwhile, the kernel could not end that process any more, because it would hold both ends itself. A process of
//! its own is free again as soon as the device has left, and the device leaves at the latest when the board's process ends.
use board::Line;
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
#[cfg(target_os = "linux")]
use std::time::Duration;

/// The word on the command line of this program that starts `hold`.
pub const HOLD: &str = "hold-port";
/// How often the holder looks for work. Data is not lost meanwhile: the kernel keeps it.
#[cfg(target_os = "linux")]
const LOOK: Duration = Duration::from_millis(3);
/// So much waits at most between the threads. A port that has more to say has to wait, like at a computer that is slow.
const WAITING: usize = 64;
/// Bytes that `take` returns at most: whoever calls it has other things to do, however much is coming.
const MOST: usize = 1 << 16;
/// The first byte from the holder says that the port is open.
const OPEN: u8 = b'+';

enum Heard {
    Data(Vec<u8>),
    /// Why it could not be opened, or is open no longer.
    Ended(String),
}

/// An open port, or one that is being opened. Dropping it closes the port, without waiting for that.
pub struct RealLine {
    orders: Sender<Vec<u8>>,
    heard: Receiver<Heard>,
    pub baud: u32,
    pub is_open: bool,
}

impl RealLine {
    /// `program` is this program: `PROGRAM hold-port PATH BAUD DTR RTS`.
    pub fn open(program: &Path, path: &str, line: Line) -> io::Result<Self> {
        let flag = |on: bool| if on { "1" } else { "0" };
        let mut holder = Command::new(program)
            .args([HOLD, path, &line.baud.to_string(), flag(line.dtr), flag(line.rts)])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut input = holder.stdin.take().ok_or(ErrorKind::BrokenPipe)?;
        let (orders, inbox) = mpsc::channel::<Vec<u8>>();
        let (out, heard) = mpsc::sync_channel(WAITING);
        // Pipes, not the port: nothing here waits for the driver. The holder goes when its input closes, which happens when
        // `orders` is dropped.
        std::thread::Builder::new().name("to a serial port".into()).spawn(move || {
            while let Ok(data) = inbox.recv() {
                if input.write_all(&data).is_err() {
                    return;
                }
            }
        })?;
        std::thread::Builder::new().name("from a serial port".into()).spawn(move || listen(holder, &out))?;
        Ok(Self { orders, heard, baud: line.baud, is_open: false })
    }
    pub fn send(&self, data: Vec<u8>) {
        let _ = self.orders.send(data);
    }
    /// What has come since the last call. `Err` says why the port is no longer open, or never was.
    pub fn take(&mut self) -> Result<Vec<u8>, String> {
        let mut data = Vec::new();
        loop {
            if data.len() >= MOST {
                return Ok(data);
            }
            match self.heard.try_recv() {
                Ok(Heard::Data(mut more)) => {
                    if !std::mem::replace(&mut self.is_open, true) && more.first() == Some(&OPEN) {
                        more.remove(0);
                    }
                    data.extend(more);
                }
                Ok(Heard::Ended(why)) if data.is_empty() => return Err(why),
                Err(TryRecvError::Disconnected) if data.is_empty() => return Err("the port was closed".into()),
                Ok(Heard::Ended(_)) | Err(_) => return Ok(data),
            }
        }
    }
}

fn listen(mut holder: Child, out: &SyncSender<Heard>) {
    let mut buffer = [0; 4096];
    while let Some(Ok(count @ 1..)) = holder.stdout.as_mut().map(|output| output.read(&mut buffer)) {
        if out.send(Heard::Data(buffer[..count].to_vec())).is_err() {
            break;
        }
    }
    // a holder that is still writing hears in this way that nobody reads any more; else it would wait for room, and keep the port
    drop(holder.stdout.take());
    let mut why = String::new();
    let _ = holder.stderr.take().map(|mut errors| errors.read_to_string(&mut why));
    let _ = holder.wait();
    let why = if why.trim().is_empty() { "the port was closed" } else { why.trim() };
    let _ = out.send(Heard::Ended(why.to_owned()));
}

/// The process of its own: carries bytes between a port and its input and output, until one of them ends.
/// `words`: PATH BAUD DTR RTS.
#[cfg(target_os = "linux")]
pub fn hold(words: &[String]) -> Result<(), String> {
    let [path, baud, dtr, rts] = words else { return Err(format!("{HOLD} PATH BAUD DTR RTS")) };
    let path = Path::new(path);
    let failed = |error: io::Error| format!("{}: {error}", path.display());
    let baud = baud.parse().map_err(|_| format!("{baud} is no speed"))?;
    let mut port = linux::SerialPort::open(path, baud).map_err(failed)?;
    // not every port has these lines
    let _ = port.set_lines(dtr == "1", rts == "1");
    // it has to end whenever nobody listens, or the port would stay taken
    let mut output = io::stdout().lock();
    let mut tell = |data: &[u8]| {
        !linux::is_abandoned(&output) && (data.is_empty() || output.write_all(data).and_then(|()| output.flush()).is_ok())
    };
    if !tell(&[OPEN]) {
        return Ok(());
    }
    let (orders, inbox) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut input, mut buffer) = (io::stdin().lock(), [0; 4096]);
        while let Ok(count @ 1..) = input.read(&mut buffer) {
            if orders.send(buffer[..count].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut unsent: Vec<u8> = Vec::new();
    loop {
        let data = port.read().map_err(failed)?;
        let is_quiet = data.is_empty();
        if !tell(&data) {
            return Ok(());
        }
        let sent = port.write(&unsent).map_err(failed)?;
        unsent.drain(..sent);
        match inbox.recv_timeout(if is_quiet { LOOK } else { Duration::ZERO }) {
            Ok(data) => unsent.extend(data),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// Whether a process has this word on its command line.
    fn runs(word: &str) -> bool {
        let all = std::fs::read_dir("/proc").unwrap().flatten();
        all.filter_map(|process| std::fs::read(process.path().join("cmdline")).ok())
            .any(|words| words.split(|byte| *byte == 0).any(|other| other == word.as_bytes()))
    }
    fn until(what: &str, is_so: impl Fn() -> bool) {
        let start = Instant::now();
        while !is_so() {
            assert!(start.elapsed() < Duration::from_secs(30), "waited in vain: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_holder_that_has_much_to_say_ends_too() {
        // `yes` says its arguments again and again, and never looks at its input
        let port = format!("/dev/boardsim-nobody-{}", std::process::id());
        let mut line = RealLine::open(Path::new("yes"), &port, Line { baud: 9600, dtr: false, rts: false }).unwrap();
        until("it starts", || runs(&port));
        // it comes faster than it is read, and still nobody reads for ever
        for _ in 0..20 {
            assert!(line.take().unwrap().len() < MOST + 4096);
        }
        drop(line);
        until("it ends", || !runs(&port));
    }
}
