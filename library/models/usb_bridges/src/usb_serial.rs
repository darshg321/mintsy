//! USB to serial converters. Those whose entry names a `protocol` are the real USB device for the computer and its
//! drivers (`protocol`); of the others only the serial side is simulated, and the computer has a serial port all the same.
//! FTDI chips can do more, see `ftdi`.
//!
//! What a terminal program would do can also be done with settings: `baud_a`, `send_a`, `rts_a`, `dtr_a`, and the same
//! with `_b`.
mod protocol;

use crate::usb_front::UsbFront;
use board::{Clock, Control, Ctx, Figures, Level, Line, Ns, Part, PartSpec, PinId, SerialByte, SerialPort, UsbFunction};
use kit::electrical::wired;
use kit::uart::Transmitter;
use protocol::{Order, Protocol};
use serde_json::{Map, Value, json};

/// From the pull-up on D+ to a working serial port. A computer takes a moment to enumerate a device.
const ENUMERATION: Ns = 100_000_000;
const ENUMERATED: u32 = 100;
const KEPT_CHARACTERS: usize = 1 << 16;
/// Buffers in characters, to the board and to the computer, of a chip whose entry says nothing: those of the CP2102.
const BUFFERS: [f64; 2] = [640.0, 576.0];

struct Channel {
    /// "U6 channel B"
    name: String,
    letter: char,
    receive: Option<PinId>,
    transmit: Option<PinId>,
    /// RTS# and DTR#: low when the terminal program sets them.
    handshake: [Option<PinId>; 2],
    set: [bool; 2],
    sends_break: bool,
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
    channels: Vec<Channel>,
    ready: bool,
    protocol: Option<Protocol>,
    /// Characters it keeps on their way to the board and to the computer.
    buffers: [usize; 2],
    /// D+ reaches a computer.
    linked: bool,
    /// A driver on the computer uses the USB side: it takes what it asks for, and the chip keeps only what it can.
    open: bool,
    /// CTS, DSR, RI and DCD as pins and whether they are active, and as the computer last heard.
    modem_pins: [Option<PinId>; 4],
    modem: [bool; 4],
    told: Option<[bool; 4]>,
}

impl UsbSerial {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::new(&spec.params);
        let protocol = Protocol::new(&figures);
        let buffers = figures.range("buffers");
        Self {
            front: UsbFront::new(spec),
            channels: Vec::new(),
            ready: false,
            protocol,
            buffers: if buffers[0] > 0.0 { buffers } else { BUFFERS }.map(|size| size as usize),
            linked: false,
            open: false,
            modem_pins: [None; 4],
            modem: [false; 4],
            told: None,
        }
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
        self.linked = self.front.sees_host(ctx);
        if !self.linked {
            (self.open, self.told) = (false, None);
        }
        match (self.linked, self.ready) {
            (true, false) => ctx.after(ENUMERATION, ENUMERATED),
            (false, true) => self.set_ready(ctx, false),
            _ => {}
        }
    }

    fn drive_all(&self, ctx: &mut Ctx) {
        if !self.front.powered {
            return;
        }
        for channel in &self.channels {
            let [rts, dtr] = channel.handshake;
            for (pin, high) in [(channel.transmit, !channel.sends_break), (rts, !channel.set[0]), (dtr, !channel.set[1])] {
                match pin {
                    Some(pin) if self.ready => ctx.drive_logic(pin, high),
                    // pins that the computer has not set up yet are inputs
                    Some(pin) => ctx.release(pin),
                    None => {}
                }
            }
        }
    }
}

impl UsbSerial {
    /// What the driver on the computer asked for, now that the board is at hand.
    fn obey(&mut self, ctx: &mut Ctx) {
        let (Some(protocol), Some(channel)) = (&mut self.protocol, self.channels.first_mut()) else { return };
        if protocol.orders.is_empty() {
            return;
        }
        let mut opened = false;
        for order in std::mem::take(&mut protocol.orders) {
            match order {
                Order::Open(on) => {
                    (self.open, opened) = (on, on);
                    channel.received.clear();
                    channel.sends_break = false;
                }
                Order::Baud(baud) => channel.set_baud(ctx, baud),
                Order::Rts(on) => channel.set[0] = on,
                Order::Dtr(on) => channel.set[1] = on,
                Order::Break(on) => channel.sends_break = on,
                Order::PurgeToBoard => {
                    channel.to_send.clear();
                    let baud = channel.sender.baud;
                    channel.sender.reset(ctx, baud);
                }
                Order::PurgeToComputer => channel.received.clear(),
            }
        }
        if opened && !self.ready {
            ctx.cancel(ENUMERATED);
            self.set_ready(ctx, true);
        }
        self.drive_all(ctx);
    }
}

impl UsbFunction for UsbSerial {
    fn attached(&self) -> bool {
        self.linked
    }
    fn control(&mut self, setup: [u8; 8], data: &[u8]) -> Control {
        let (Some(protocol), Some(channel)) = (&mut self.protocol, self.channels.first()) else { return Control::Stall };
        let queued = [channel.received.len(), channel.to_send.len() + channel.sender.queued()];
        protocol.control(setup, data, self.modem, queued)
    }
    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> usize {
        let (Some(protocol), Some(channel)) = (&self.protocol, self.channels.first_mut()) else { return 0 };
        // a request sent before it comes first
        if endpoint != protocol.output || !self.open || !protocol.orders.is_empty() {
            return 0;
        }
        let room = self.buffers[0].saturating_sub(channel.to_send.len() + channel.sender.queued());
        let taken = if data.len() <= room { data.len() } else { room - room % protocol.packet };
        channel.to_send.extend(&data[..taken]);
        taken
    }
    fn bulk_in(&mut self, endpoint: u8, limit: usize) -> Option<Vec<u8>> {
        let (Some(protocol), Some(channel)) = (&self.protocol, self.channels.first_mut()) else { return None };
        if endpoint == protocol.status {
            let news = self.linked && self.told.replace(self.modem) != Some(self.modem);
            return news.then(|| protocol.status_message(self.modem));
        }
        if endpoint != protocol.input || !self.open || channel.received.is_empty() {
            return None;
        }
        let count = channel.received.len().min(limit).min(protocol.packet);
        Some(channel.received.drain(..count).collect())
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
        self.modem_pins = ["CTS_A", "DSR_A", "RI_A", "DCD_A"].map(|role| wired(ctx, role));
        self.front.start_pins(ctx, self.modem_pins.into_iter().flatten());
        for (index, letter) in ['A', 'B'].into_iter().enumerate() {
            let [transmit, receive, rts, dtr] = ["TXD", "RXD", "RTS", "DTR"].map(|role| wired(ctx, &format!("{role}_{letter}")));
            if transmit.is_none() && receive.is_none() {
                continue;
            }
            self.front.start_pins(ctx, [transmit, receive, rts, dtr].into_iter().flatten());
            let mut sender = Transmitter::new(115_200, index as u32);
            sender.attach(transmit);
            self.channels.push(Channel {
                name: format!("{} channel {letter}", self.front.reference),
                letter: letter.to_ascii_lowercase(),
                receive,
                transmit,
                handshake: [rts, dtr],
                set: [false; 2],
                sends_break: false,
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
            (self.ready, self.linked, self.open, self.told) = (false, false, false, None);
            for channel in &mut self.channels {
                channel.ready = false;
                let baud = channel.sender.baud;
                channel.sender.reset(ctx, baud);
                if self.protocol.is_some() {
                    // a chip that comes back waits for a driver to set it up; RTS and DTR rest until then
                    channel.to_send.clear();
                    (channel.set, channel.sends_break) = ([false; 2], false);
                }
            }
            self.protocol.iter_mut().for_each(Protocol::forget);
            ctx.cancel(ENUMERATED);
            return;
        }
        self.modem = self.modem_pins.map(|pin| pin.is_some_and(|pin| ctx.level(pin) == Level::Low));
        for channel in &self.channels {
            if let Some(pin) = channel.receive {
                ctx.listen(pin, channel.sender.baud, false);
            }
        }
        self.drive_all(ctx);
        self.front.update(ctx);
        self.follow_host(ctx);
    }

    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, level: Level) {
        if self.front.is_switch(pin) {
            self.front.update(ctx);
            self.follow_host(ctx);
        } else if self.front.is_data(pin) {
            self.follow_host(ctx);
        } else if let Some(line) = self.modem_pins.iter().position(|own| *own == Some(pin)) {
            self.modem[line] = level == Level::Low;
        }
    }

    fn on_clock(&mut self, ctx: &mut Ctx, pin: PinId, _clock: Option<&Clock>) {
        if self.front.is_clock(pin) {
            self.front.update(ctx);
            self.follow_host(ctx);
        }
    }

    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if self.front.on_timer(ctx, token) {
            return;
        }
        if token == ENUMERATED {
            let ready = self.front.sees_host(ctx);
            self.set_ready(ctx, ready);
        } else if let Some(channel) = self.channels.get_mut(token as usize) {
            channel.sender.on_timer(ctx);
        }
    }

    fn on_serial(&mut self, _ctx: &mut Ctx, pin: PinId, byte: SerialByte) {
        if let Some(channel) = self.channels.iter_mut().find(|channel| channel.receive == Some(pin) && channel.ready) {
            if self.open && channel.received.len() >= self.buffers[1] {
                return; // the computer does not keep up, and the character is lost
            }
            if channel.received.len() >= KEPT_CHARACTERS {
                channel.received.drain(..KEPT_CHARACTERS / 2);
            }
            channel.received.push(byte.value);
        }
    }

    fn serial(&mut self, index: usize) -> Option<&mut dyn SerialPort> {
        self.channels.get_mut(index).map(|channel| channel as &mut dyn SerialPort)
    }
    fn usb(&mut self) -> Option<&mut dyn UsbFunction> {
        self.protocol.is_some().then_some(self)
    }
    fn on_usb(&mut self, ctx: &mut Ctx) {
        self.obey(ctx);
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
            "leaves_out": "parity, the configuration memory and GPIO pins",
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
