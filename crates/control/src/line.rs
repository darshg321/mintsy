//! A serial port of this computer, used from a thread of its own. The driver of such a port asks the USB device and waits for
//! its answer when the port is opened, closed or set. Here the device is the simulated board, so the thread of the board must
//! never do any of that itself: it would wait for its own answer.
use board::Line;
use linux::SerialPort;
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Duration;

/// The thread looks for work this often. Data is not lost meanwhile: the kernel keeps it.
const LOOK: Duration = Duration::from_millis(3);

enum Order {
    Send(Vec<u8>),
    Speed(u32),
}

enum Heard {
    Opened,
    Data(Vec<u8>),
    /// It could not be opened, or the device has left.
    Ended(io::Error),
}

/// An open port, or one that is being opened. Dropping it closes the port.
pub struct RealLine {
    orders: Sender<Order>,
    heard: Receiver<Heard>,
    pub baud: u32,
    pub is_open: bool,
}

impl RealLine {
    pub fn open(path: PathBuf, settings: Line) -> io::Result<Self> {
        let (orders, inbox) = mpsc::channel();
        let (out, heard) = mpsc::channel();
        std::thread::Builder::new().name("serial port".into()).spawn(move || {
            if let Err(error) = work(&path, settings, &inbox, &out) {
                let _ = out.send(Heard::Ended(error));
            }
        })?;
        Ok(Self { orders, heard, baud: settings.baud, is_open: false })
    }
    pub fn send(&self, data: Vec<u8>) {
        let _ = self.orders.send(Order::Send(data));
    }
    pub fn set_baud(&mut self, baud: u32) {
        self.baud = baud;
        let _ = self.orders.send(Order::Speed(baud));
    }
    /// What has come since the last call. `Err` when the port is no longer open, or never was.
    pub fn take(&mut self) -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        loop {
            match self.heard.try_recv() {
                Ok(Heard::Opened) => self.is_open = true,
                Ok(Heard::Data(more)) => data.extend(more),
                Ok(Heard::Ended(error)) if data.is_empty() => return Err(error),
                Err(TryRecvError::Disconnected) if data.is_empty() => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(Heard::Ended(_)) | Err(_) => return Ok(data),
            }
        }
    }
}

fn work(path: &std::path::Path, settings: Line, inbox: &Receiver<Order>, out: &Sender<Heard>) -> io::Result<()> {
    let mut port = SerialPort::open(path, settings.baud)?;
    // not every port has these lines
    let _ = port.set_lines(settings.dtr, settings.rts);
    let _ = out.send(Heard::Opened);
    let mut unsent: Vec<u8> = Vec::new();
    loop {
        let data = port.read()?;
        let is_quiet = data.is_empty();
        if !is_quiet && out.send(Heard::Data(data)).is_err() {
            return Ok(());
        }
        let sent = port.write(&unsent)?;
        unsent.drain(..sent);
        let wait = if is_quiet { LOOK } else { Duration::ZERO };
        match inbox.recv_timeout(wait) {
            Ok(Order::Send(data)) => unsent.extend(data),
            Ok(Order::Speed(baud)) => port.set_baud(baud)?,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}
