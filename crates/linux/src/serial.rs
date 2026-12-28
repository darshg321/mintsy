//! A serial port of this computer, used as a terminal program uses it.
use crate::check;
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// An open `/dev/ttyACM0`: 8 bits without parity, no echo, nothing changed on the way. It never blocks.
#[derive(Debug)]
pub struct SerialPort(File);

impl SerialPort {
    pub fn open(path: &Path, baud: u32) -> io::Result<Self> {
        let flags = libc::O_NONBLOCK | libc::O_NOCTTY;
        let port = Self(OpenOptions::new().read(true).write(true).custom_flags(flags).open(path)?);
        port.change(|settings| {
            (settings.c_iflag, settings.c_oflag, settings.c_lflag) = (0, 0, 0);
            // the lines DTR and RTS go away with the last program (HUPCL), and a missing carrier does not matter (CLOCAL)
            settings.c_cflag = libc::CS8 | libc::CREAD | libc::CLOCAL | libc::HUPCL;
            (settings.c_cc[libc::VMIN], settings.c_cc[libc::VTIME]) = (1, 0);
            set_speed(settings, baud);
        })?;
        Ok(port)
    }
    /// Any speed, not only the usual ones.
    pub fn set_baud(&self, baud: u32) -> io::Result<()> {
        self.change(|settings| set_speed(settings, baud))
    }
    pub fn set_lines(&self, dtr: bool, rts: bool) -> io::Result<()> {
        for (line, on) in [(libc::TIOCM_DTR, dtr), (libc::TIOCM_RTS, rts)] {
            let request = if on { libc::TIOCMBIS } else { libc::TIOCMBIC };
            // SAFETY: the call reads an int, and `line` is one.
            check(unsafe { libc::ioctl(self.0.as_raw_fd(), request, &raw const line) })?;
        }
        Ok(())
    }
    fn change(&self, change: impl FnOnce(&mut libc::termios2)) -> io::Result<()> {
        // SAFETY: a struct of integers, for which zeros are values.
        let mut settings: libc::termios2 = unsafe { std::mem::zeroed() };
        // SAFETY: the call writes a `termios2`, and `settings` is one.
        check(unsafe { libc::ioctl(self.0.as_raw_fd(), libc::TCGETS2, &raw mut settings) })?;
        change(&mut settings);
        // SAFETY: the call reads a `termios2`, and `settings` is one.
        check(unsafe { libc::ioctl(self.0.as_raw_fd(), libc::TCSETS2, &raw const settings) })?;
        Ok(())
    }

    /// What has come in, perhaps nothing. `Err` when the device is gone.
    pub fn read(&mut self) -> io::Result<Vec<u8>> {
        let (mut data, mut buffer) = (Vec::new(), [0; 4096]);
        loop {
            match self.0.read(&mut buffer) {
                // a port that hangs up is at its end
                Ok(0) if data.is_empty() => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(0) => return Ok(data),
                Ok(count) => data.extend(&buffer[..count]),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock || !data.is_empty() => return Ok(data),
                Err(error) => return Err(error),
            }
        }
    }
    /// How much of it found room; the rest has to come again.
    pub fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match self.0.write(data) {
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => Ok(0),
            result => result,
        }
    }
}

fn set_speed(settings: &mut libc::termios2, baud: u32) {
    settings.c_cflag = settings.c_cflag & !(libc::CBAUD | libc::CBAUDEX) | libc::BOTHER;
    (settings.c_ispeed, settings.c_ospeed) = (baud, baud);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Terminal;

    #[test]
    fn a_port_passes_everything_and_ends_with_its_device() {
        let mut terminal = Terminal::new().unwrap();
        let mut port = SerialPort::open(&terminal.path, 9600).unwrap();
        port.set_baud(74_880).unwrap();
        assert!(port.read().unwrap().is_empty());
        // characters that a terminal would change or swallow
        let data: Vec<u8> = (0..=255).collect();
        assert_eq!(port.write(&data).unwrap(), 256);
        let mut got = [0; 300];
        assert_eq!((terminal.ours.read(&mut got).unwrap(), &got[..256]), (256, &data[..]));
        terminal.ours.write_all(&data).unwrap();
        assert_eq!(port.read().unwrap(), data);
        drop(terminal);
        assert!(port.read().is_err());
    }
}
