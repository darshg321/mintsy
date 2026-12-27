//! Asks, and waits for the answer.
use crate::messages::{Reader, Reply};
use crate::{Cli, Decoder, Direction, Frame};
use std::fmt;

/// A serial connection to the flight controller. In a simulation, `receive` is what makes time pass.
pub trait Link {
    fn send(&mut self, data: &[u8]) -> Result<(), String>;
    /// Lets about `ms` milliseconds go by and returns whatever arrived.
    fn receive(&mut self, ms: u32) -> Result<Vec<u8>, String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// No answer in time.
    Timeout,
    /// The flight controller answered with an error.
    Refused,
    /// The answer is shorter than its message should be.
    Malformed,
    /// The CLI printed this instead of doing as told.
    Cli(String),
    Link(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Timeout => f.write_str("the flight controller did not answer"),
            Self::Refused => f.write_str("the flight controller refused the request"),
            Self::Malformed => f.write_str("the answer is too short for its message type"),
            Self::Cli(text) => write!(f, "the command failed: {text}"),
            Self::Link(reason) => write!(f, "connection failed: {reason}"),
        }
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebootMode {
    Firmware = 0,
    /// The MCU's built-in DFU bootloader.
    BootloaderRom = 1,
    /// Appears as a USB drive with the blackbox logs.
    MassStorage = 2,
}

const SET_MOTOR: u16 = 214;
const REBOOT: u16 = 68;
const POLL_MS: u32 = 2;

pub struct Client<L> {
    link: L,
    decoder: Decoder,
    timeout_ms: u32,
}

impl<L: Link> Client<L> {
    pub fn new(link: L) -> Self {
        Self { link, decoder: Decoder::new(), timeout_ms: 1000 }
    }

    pub fn set_timeout_ms(&mut self, ms: u32) {
        self.timeout_ms = ms;
    }

    pub fn link(&mut self) -> &mut L {
        &mut self.link
    }

    pub fn into_link(self) -> L {
        self.link
    }

    /// Sends a request and returns the payload of its reply.
    pub fn call(&mut self, command: u16, payload: &[u8]) -> Result<Vec<u8>, Error> {
        self.link.send(&Frame::request(command, payload).encode()).map_err(Error::Link)?;
        let mut waited = 0;
        while waited < self.timeout_ms {
            waited += POLL_MS;
            let data = self.link.receive(POLL_MS).map_err(Error::Link)?;
            // an answer to an earlier request that timed out may still come in
            let mine = |frame: &Frame| frame.command == command && frame.direction != Direction::Request;
            if let Some(reply) = self.decoder.push(&data).into_iter().find(mine) {
                return if reply.direction == Direction::Error { Err(Error::Refused) } else { Ok(reply.payload) };
            }
        }
        Err(Error::Timeout)
    }

    /// `client.get::<Attitude>()`
    pub fn get<R: Reply>(&mut self) -> Result<R, Error> {
        let payload = self.call(R::COMMAND, &[])?;
        R::read(&mut Reader(&payload)).ok_or(Error::Malformed)
    }

    /// Motor outputs while disarmed, 1000 (stop) to 2000. The firmware wants a value for each motor of the mixer.
    pub fn set_motors(&mut self, outputs: &[u16]) -> Result<(), Error> {
        let payload: Vec<u8> = outputs.iter().flat_map(|output| output.to_le_bytes()).collect();
        self.call(SET_MOTOR, &payload).map(drop)
    }

    /// The flight controller answers first and then restarts, which closes the port for a while.
    pub fn reboot(&mut self, mode: RebootMode) -> Result<(), Error> {
        self.call(REBOOT, &[mode as u8]).map(drop)
    }

    /// Switches the port to the CLI. MSP is off until the CLI is left again.
    pub fn cli(&mut self) -> Result<Cli<'_, L>, Error> {
        Cli::enter(&mut self.link)
    }
}
