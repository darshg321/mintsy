//! The client against a small stand-in for Betaflight's serial port handling (`mspSerialProcess`, `cliProcess`).
use crate::messages::{ApiVersion, Attitude, FcVariant};
use crate::{Client, Decoder, Direction, Error, Frame, Link, RebootMode};

#[derive(Default)]
struct Fc {
    decoder: Decoder,
    /// Time left until a lone `#` opens the CLI.
    cli_in: Option<u32>,
    cli: bool,
    line: String,
    out: Vec<u8>,
    /// Bytes that leave per receive call.
    pace: usize,
    motors: Vec<u8>,
    reboots: Vec<u8>,
    mute: bool,
    /// Milliseconds the firmware is busy with, and what it says then.
    late: Option<(u32, &'static [u8])>,
    locked: bool,
}

impl Fc {
    fn new(pace: usize) -> Self {
        Self { pace, ..Self::default() }
    }

    fn msp(&mut self, data: &[u8]) {
        for frame in self.decoder.push(data) {
            let answer = match frame.command {
                1 => Some(vec![0, 1, 49]),
                2 => Some(b"BTFL".to_vec()),
                68 => {
                    self.reboots.extend(&frame.payload);
                    Some(frame.payload.clone())
                }
                108 => Some(vec![0x7B, 0, 0xFF, 0xFF, 90]),
                214 => {
                    self.motors.clone_from(&frame.payload);
                    Some(Vec::new())
                }
                _ => None,
            };
            let direction = if answer.is_some() { Direction::Reply } else { Direction::Error };
            let reply = Frame { direction, payload: answer.unwrap_or_default(), ..frame };
            // a late answer to something else comes first
            let stale = Frame { command: 77, ..reply.clone() };
            self.out.extend(stale.encode());
            self.out.extend(reply.encode());
        }
    }

    fn type_in(&mut self, byte: u8) {
        if byte != b'\n' {
            self.line.push(byte.into());
            self.out.push(byte);
            return;
        }
        if self.line.is_empty() {
            return;
        }
        self.out.extend(b"\r\n");
        let line = std::mem::take(&mut self.line);
        match line.split('#').next().unwrap_or("").trim() {
            "" => {}
            "dump" => {
                for n in 0..200 {
                    self.out.extend(format!("\r\n# section {n}\r\nset value_{n} = {n}").as_bytes());
                }
            }
            "status" => self.out.extend(b"MCU F40X\r\nVoltage: 1.23V\r\n"),
            "exit noreboot" => {
                self.out.extend(b"\r\n# leaving CLI mode, no reboot\r\n");
                self.cli = false;
                return;
            }
            "save" if !self.locked => {
                self.late = Some((300, b"\r\n# saving\r\nRebooting"));
                self.cli = false;
                return;
            }
            _ => self.out.extend(b"###ERROR IN input: UNKNOWN COMMAND, TRY 'HELP'###\r\n"),
        }
        self.out.extend(b"\r\n# ");
    }
}

impl Link for Fc {
    fn send(&mut self, data: &[u8]) -> Result<(), String> {
        if self.mute {
        } else if self.cli {
            for &byte in data {
                self.type_in(byte);
            }
        } else if data[0] == b'#' {
            self.cli_in = Some(100);
        } else {
            self.msp(data);
        }
        Ok(())
    }

    fn receive(&mut self, ms: u32) -> Result<Vec<u8>, String> {
        match self.cli_in {
            Some(left) if left <= ms => {
                self.cli_in = None;
                self.cli = true;
                self.out.extend(b"\r\nEntering CLI Mode, type 'exit' to reboot, or 'help'\r\n\r\n# ");
            }
            Some(left) => self.cli_in = Some(left - ms),
            None => {}
        }
        match self.late {
            Some((left, text)) if left <= ms => {
                self.late = None;
                self.out.extend(text);
            }
            Some((left, text)) => self.late = Some((left - ms, text)),
            None => {}
        }
        let len = self.out.len().min(self.pace);
        Ok(self.out.drain(..len).collect())
    }
}

#[test]
fn asks_and_waits() {
    for pace in [1, 7, 1000] {
        let mut client = Client::new(Fc::new(pace));
        assert_eq!(client.get(), Ok(ApiVersion { protocol: 0, major: 1, minor: 49 }));
        assert_eq!(client.get(), Ok(FcVariant("BTFL".into())));
        assert_eq!(client.get::<Attitude>(), Err(Error::Malformed), "one byte short");
        assert_eq!(client.call(199, &[]), Err(Error::Refused));
        client.set_motors(&[1000, 1100, 1200, 2000]).expect("motors");
        assert_eq!(client.link().motors, [0xE8, 3, 0x4C, 4, 0xB0, 4, 0xD0, 7]);
        client.reboot(RebootMode::Firmware).expect("reboot");
        assert_eq!(client.link().reboots, [0]);
        client.link().mute = true;
        assert_eq!(client.get::<FcVariant>(), Err(Error::Timeout));
    }
}

#[test]
fn a_cli_session() {
    // slow enough that pieces end right after a "\r\n# " inside the dump
    for pace in [1, 4, 64] {
        let mut client = Client::new(Fc::new(pace));
        let mut cli = client.cli().expect("prompt");
        assert_eq!(cli.run("  status ").as_deref(), Ok("MCU F40X\nVoltage: 1.23V"));
        assert!(cli.run("bogus").expect("answer").contains("UNKNOWN COMMAND"));
        let dump = cli.run("dump").expect("dump");
        assert!(dump.starts_with("# section 0\nset value_0 = 0\n"), "{dump}");
        assert!(dump.ends_with("set value_199 = 199"));
        // flash is erased in silence before the last words
        assert_eq!(cli.save().as_deref(), Ok("# saving\nRebooting"));
        // back to MSP
        assert_eq!(client.get(), Ok(FcVariant("BTFL".into())));
        // entering twice is harmless
        client.cli().expect("prompt");
        assert_eq!(client.cli().expect("prompt").leave().as_deref(), Ok("# leaving CLI mode, no reboot"));
        client.link().locked = true;
        let refused = client.cli().expect("prompt").save();
        assert!(matches!(refused, Err(Error::Cli(text)) if text.starts_with("###ERROR")));
    }
}

#[test]
fn a_dead_port_times_out() {
    let mut client = Client::new(Fc { mute: true, ..Fc::new(64) });
    assert!(matches!(client.cli(), Err(Error::Timeout)));
}
