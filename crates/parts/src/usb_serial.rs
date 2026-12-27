//! USB to serial converters of which only the serial side is simulated: the computer has a serial port for each UART,
//! and how it talks to the chip over USB stays out of it. FTDI chips have their real USB side, see `ftdi`.
//!
//! What a terminal program would do can also be done with settings: `baud_a`, `send_a`, `rts_a`, `dtr_a`, and the same
//! with `_b`.
use crate::uart::Transmitter;
use crate::usb_front::{UsbFront, wired};
use board::{Ctx, Level, Line, Ns, Part, PartSpec, PinId, SerialByte, SerialPort};
use serde_json::{Map, Value, json};

/// From the pull-up on D+ to a working serial port. A computer takes a moment to enumerate a device.
const ENUMERATION: Ns = 100_000_000;
const ENUMERATED: u32 = 100;
/// Pins that the computer has not set up yet are inputs with this pull-up.
const WEAK: f64 = 75e3;
const KEPT_CHARACTERS: usize = 1 << 16;

struct Channel {
    /// "U6 channel B"
    name: String,
    letter: char,
    receive: Option<PinId>,
    transmit: Option<PinId>,
    /// RTS# and DTR#: low when the terminal program sets them.
    handshake: [Option<PinId>; 2],
    set: [bool; 2],
    sender: Transmitter,
    received: Vec<u8>,
    /// The computer has a serial port.
    ready: bool,
    /// What the computer asked for since the part last had its turn.
    to_send: Vec<u8>,
    wanted: Option<Line>,
}

pub(crate) struct UsbSerial {
    front: UsbFront,
    enabled: Option<PinId>,
    channels: Vec<Channel>,
    ready: bool,
}

impl UsbSerial {
    pub fn new(spec: &PartSpec) -> Self {
        Self { front: UsbFront::new(spec), enabled: None, channels: Vec::new(), ready: false }
    }

    fn set_ready(&mut self, ctx: &mut Ctx, ready: bool) {
        self.ready = ready;
        for channel in &mut self.channels {
            channel.ready = ready;
        }
        self.drive_all(ctx);
    }
    fn follow_host(&mut self, ctx: &mut Ctx) {
        ctx.cancel(ENUMERATED);
        match (self.front.sees_host(ctx), self.ready) {
            (true, false) => ctx.after(ENUMERATION, ENUMERATED),
            (false, true) => self.set_ready(ctx, false),
            _ => {}
        }
    }

    fn drive_all(&self, ctx: &mut Ctx) {
        if !self.front.powered {
            return;
        }
        if let Some(pin) = self.enabled {
            ctx.drive_logic(pin, !self.ready); // PWREN#
        }
        for channel in &self.channels {
            let [rts, dtr] = channel.handshake;
            for (pin, high) in [(channel.transmit, true), (rts, !channel.set[0]), (dtr, !channel.set[1])] {
                match pin {
                    Some(pin) if self.ready => ctx.drive_logic(pin, high),
                    Some(pin) => ctx.drive(pin, self.front.io_volts, WEAK),
                    None => {}
                }
            }
        }
    }
}

impl Channel {
    fn set_baud(&mut self, ctx: &mut Ctx, baud: u32) {
        self.sender.baud = baud;
        if let Some(pin) = self.receive {
            ctx.listen(pin, baud, false);
        }
    }
}

impl SerialPort for Channel {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn ready(&self) -> bool {
        self.ready
    }
    fn send(&mut self, data: &[u8]) {
        if self.ready {
            self.to_send.extend(data);
        }
    }
    fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.received)
    }
    fn configure(&mut self, line: Line) {
        self.wanted = Some(line);
    }
}

impl Part for UsbSerial {
    fn start(&mut self, ctx: &mut Ctx) {
        self.front.start(ctx);
        self.enabled = wired(ctx, "PWREN");
        for (index, letter) in ['A', 'B'].into_iter().enumerate() {
            let [transmit, receive, rts, dtr] = ["TXD", "RXD", "RTS", "DTR"].map(|role| wired(ctx, &format!("{role}_{letter}")));
            if transmit.is_none() && receive.is_none() {
                continue;
            }
            self.front.rate_pins(ctx, [transmit, receive, rts, dtr].into_iter().flatten());
            let mut sender = Transmitter::new(115_200, index as u32);
            sender.attach(transmit);
            self.channels.push(Channel {
                name: format!("{} channel {letter}", self.front.reference),
                letter: letter.to_ascii_lowercase(),
                receive,
                transmit,
                handshake: [rts, dtr],
                set: [false; 2],
                sender,
                received: Vec::new(),
                ready: false,
                to_send: Vec::new(),
                wanted: None,
            });
        }
    }

    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        self.front.settle(ctx);
    }
    fn check(&mut self, ctx: &mut Ctx) {
        self.front.check(ctx);
    }

    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.front.on_power(ctx, on);
        if !on {
            self.ready = false;
            for channel in &mut self.channels {
                channel.ready = false;
                let baud = channel.sender.baud;
                channel.sender.reset(ctx, baud);
            }
            ctx.cancel(ENUMERATED);
            return;
        }
        for channel in &self.channels {
            if let Some(pin) = channel.receive {
                ctx.listen(pin, channel.sender.baud, false);
                ctx.drive(pin, self.front.io_volts, WEAK);
            }
        }
        self.drive_all(ctx);
        self.front.update(ctx);
        self.follow_host(ctx);
    }

    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, _level: Level) {
        if self.front.is_reset(pin) {
            self.front.update(ctx);
            self.follow_host(ctx);
        } else if self.front.is_data(pin) {
            self.follow_host(ctx);
        }
    }

    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if token == ENUMERATED {
            let ready = self.front.sees_host(ctx);
            self.set_ready(ctx, ready);
        } else if let Some(channel) = self.channels.get_mut(token as usize) {
            channel.sender.on_timer(ctx);
        }
    }

    fn on_serial(&mut self, _ctx: &mut Ctx, pin: PinId, byte: SerialByte) {
        if let Some(channel) = self.channels.iter_mut().find(|channel| channel.receive == Some(pin) && channel.ready) {
            if channel.received.len() >= KEPT_CHARACTERS {
                channel.received.drain(..KEPT_CHARACTERS / 2);
            }
            channel.received.push(byte.value);
        }
    }

    fn serial(&mut self, index: usize) -> Option<&mut dyn SerialPort> {
        self.channels.get_mut(index).map(|channel| channel as &mut dyn SerialPort)
    }
    fn on_usb(&mut self, ctx: &mut Ctx) {
        let mut lines_moved = false;
        for channel in &mut self.channels {
            if let Some(line) = channel.wanted.take() {
                if line.baud > 0 && line.baud != channel.sender.baud {
                    channel.set_baud(ctx, line.baud);
                }
                let set = [line.rts, line.dtr];
                lines_moved |= std::mem::replace(&mut channel.set, set) != set;
            }
            if !channel.to_send.is_empty() {
                channel.sender.send(ctx, channel.to_send.drain(..));
            }
        }
        if lines_moved {
            self.drive_all(ctx);
        }
    }

    fn describe(&self) -> Value {
        let port = |channel: &Channel| {
            let text: String = channel.received.iter().map(|byte| char::from(*byte)).collect();
            let port = json!({ "baud": channel.sender.baud, "received": text, "rts": channel.set[0], "dtr": channel.set[1] });
            (channel.letter.to_string(), port)
        };
        let ports: Map<String, Value> = self.channels.iter().map(port).collect();
        json!({
            "regulator": self.front.regulates(), "attached": self.front.attached, "ready": self.ready, "ports": ports,
            "leaves_out": "USB traffic, the configuration memory, CTS and the other inputs",
        })
    }

    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        let unknown = || format!("no setting named {key}");
        let (what, letter) = key.rsplit_once('_').ok_or_else(unknown)?;
        let named = |channel: &&mut Channel| letter.len() == 1 && letter.starts_with(channel.letter);
        let channel = self.channels.iter_mut().find(named).ok_or_else(unknown)?;
        match (what, value.as_f64(), value.as_str(), value.as_bool()) {
            ("baud", Some(baud), ..) if (300.0..=12e6).contains(&baud) => channel.set_baud(ctx, baud as u32),
            ("send", _, Some(text), _) if self.ready => channel.sender.send(ctx, text.bytes()),
            ("send", _, Some(_), _) => return Err("there is no serial port: no computer, supply or clock".into()),
            ("rts" | "dtr", .., Some(on)) => {
                channel.set[usize::from(what == "dtr")] = on;
                self.drive_all(ctx);
            }
            ("baud" | "send" | "rts" | "dtr", ..) => return Err(format!("{value} is no value for {key}")),
            _ => return Err(unknown()),
        }
        Ok(())
    }
}
