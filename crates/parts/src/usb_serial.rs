//! USB to serial converters: supply, clock, plugging in, and the UARTs of a virtual serial port.
//!
//! There is no USB traffic behind the computer's port here. What a terminal program would do is done with settings:
//! `baud_a`, `send_a`, `rts_a`, `dtr_a`, and the same with `_b`.
use crate::uart::Transmitter;
use board::{Ctx, Level, Ns, Part, PartSpec, PinId, SerialByte, Severity};
use library::Figures;
use serde_json::{Map, Value, json};

/// From the pull-up on D+ to a working serial port. A computer takes a moment to enumerate a device.
const ENUMERATION: Ns = 100_000_000;
const ENUMERATED: u32 = 100;
/// USB 2.0, 7.1.5: pull-up of a full-speed device; a high-speed one starts like that too.
const PULL_UP: f64 = 1.5e3;
/// Pins that the computer has not set up yet are inputs with this pull-up.
const WEAK: f64 = 75e3;
/// Voltage of the current reference at REF. Only the resistor on it is of interest.
const REFERENCE_VOLTS: f64 = 1.2;
const KEPT_CHARACTERS: usize = 4096;

struct Channel {
    letter: char,
    receive: Option<PinId>,
    transmit: Option<PinId>,
    /// RTS# and DTR#: low when the terminal program sets them.
    handshake: [Option<PinId>; 2],
    set: [bool; 2],
    sender: Transmitter,
    received: Vec<u8>,
}

pub(crate) struct UsbSerial {
    reference: String,
    /// Supply pins and their ranges.
    rails: Vec<(String, [f64; 2])>,
    /// Lowest input and the output voltage of the regulator inside, 0 without one.
    regulator: [f64; 2],
    crystal_hz: f64,
    reference_ohms: f64,

    regulator_pins: Option<(PinId, PinId)>,
    regulating: bool,
    /// D+, D-
    data: Option<(PinId, PinId)>,
    clock: Option<PinId>,
    current_reference: Option<PinId>,
    reset: Option<PinId>,
    enabled: Option<PinId>,
    channels: Vec<Channel>,
    io_volts: f64,
    powered: bool,
    /// Its pull-up is on the bus.
    attached: bool,
    /// The computer has a serial port.
    ready: bool,
}

impl UsbSerial {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::of(&spec.model, &spec.params);
        let rails = figures.value("rails").and_then(Value::as_object).into_iter().flatten().filter_map(|(name, range)| {
            let range: Vec<f64> = range.as_array()?.iter().filter_map(Value::as_f64).collect();
            Some((name.clone(), <[f64; 2]>::try_from(range).ok()?))
        });
        Self {
            reference: spec.reference.clone(),
            rails: rails.collect(),
            regulator: [figures.range("regulator_input")[0], figures.number("regulator_volts")],
            crystal_hz: figures.number("crystal_hz"),
            reference_ohms: figures.number("reference_ohms"),
            regulator_pins: None,
            regulating: false,
            data: None,
            clock: None,
            current_reference: None,
            reset: None,
            enabled: None,
            channels: Vec::new(),
            io_volts: 3.3,
            powered: false,
            attached: false,
            ready: false,
        }
    }

    /// The computer's end of the cable pulls both data lines down, so with our pull-up D+ is high and D- low.
    fn sees_host(&self, ctx: &Ctx) -> bool {
        let Some((plus, minus)) = self.data else { return false };
        self.attached && ctx.level(plus) == Level::High && ctx.level(minus) == Level::Low
    }

    /// Goes on the bus when supply, clock and reset are right.
    fn attach(&mut self, ctx: &mut Ctx) {
        let released = self.reset.is_none_or(|pin| ctx.level(pin) != Level::Low);
        let hz = self.clock.and_then(|pin| ctx.crystal_hz(pin));
        let clocked = self.crystal_hz <= 0.0 || hz.is_some_and(|hz| (hz / self.crystal_hz - 1.0).abs() < 0.0025);
        if !clocked && self.powered {
            let (name, needs) = (&self.reference, self.crystal_hz / 1e6);
            ctx.report(Severity::Error, "usb-no-clock", &[name], || {
                let there = hz.map_or_else(|| "none".to_string(), |hz| format!("one with {:.3} MHz", hz / 1e6));
                format!(
                    "{name} needs a {needs:.0} MHz crystal between OSCI and OSCO and finds {there}: the computer never sees it"
                )
            });
        }
        let attached = self.powered && released && clocked;
        if attached != self.attached {
            self.attached = attached;
            match self.data {
                Some((plus, _)) if attached => ctx.drive(plus, 3.3, PULL_UP),
                Some((plus, _)) => ctx.release(plus),
                None => {}
            }
        }
        self.follow_host(ctx);
    }

    fn follow_host(&mut self, ctx: &mut Ctx) {
        ctx.cancel(ENUMERATED);
        match (self.sees_host(ctx), self.ready) {
            (true, false) => ctx.after(ENUMERATION, ENUMERATED),
            (false, true) => {
                self.ready = false;
                self.drive_all(ctx);
            }
            _ => {}
        }
    }

    fn drive_all(&self, ctx: &mut Ctx) {
        if !self.powered {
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
                    Some(pin) => ctx.drive(pin, self.io_volts, WEAK),
                    None => {}
                }
            }
        }
    }
}

impl Part for UsbSerial {
    fn start(&mut self, ctx: &mut Ctx) {
        let find = |name: &str| ctx.soldered_pin(name).filter(|pin| ctx.is_soldered(*pin));
        self.data = find("DP").zip(find("DM"));
        self.regulator_pins = find("VREGIN").zip(find("VREGOUT"));
        [self.clock, self.current_reference, self.reset, self.enabled] = ["OSCI", "REF", "RESET", "PWREN"].map(find);
        for (index, letter) in ['A', 'B'].into_iter().enumerate() {
            let [transmit, receive, rts, dtr] = ["TXD", "RXD", "RTS", "DTR"].map(|role| find(&format!("{role}_{letter}")));
            if transmit.is_none() && receive.is_none() {
                continue;
            }
            let mut sender = Transmitter::new(115_200, index as u32);
            sender.attach(transmit);
            let letter = letter.to_ascii_lowercase();
            let handshake = [rts, dtr];
            self.channels.push(Channel { letter, receive, transmit, handshake, set: [false; 2], sender, received: Vec::new() });
        }
        let Some(ground) = find("GND") else { return };
        for (rail, [min, max]) in &self.rails {
            // a rail has several pads, and each must be connected
            for pin in ctx.pins_named(rail) {
                ctx.require_power(pin, ground, *min, *max);
            }
        }
        if let Some((_, output)) = self.regulator_pins {
            ctx.limit_amps(output, 1.0);
        }
    }

    fn is_electrical(&self) -> bool {
        true
    }

    fn settle(&mut self, ctx: &mut Ctx) {
        let (Some((input, output)), [min, volts]) = (self.regulator_pins, self.regulator) else { return };
        let on = volts > 0.0 && ctx.volts(input).is_some_and(|supply| supply >= min);
        if on != self.regulating {
            self.regulating = on;
            if on { ctx.drive(output, volts, 0.2) } else { ctx.release(output) }
        }
    }

    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.powered = on;
        if !on {
            // the fabric released every pin, also the regulator's
            (self.regulating, self.attached, self.ready) = (false, false, false);
            for channel in &mut self.channels {
                let baud = channel.sender.baud;
                channel.sender.reset(ctx, baud);
            }
            ctx.cancel(ENUMERATED);
            self.settle(ctx);
            return;
        }
        self.io_volts = ctx.pin("VCCIO").and_then(|pin| ctx.volts(pin)).unwrap_or(3.3);
        ctx.set_io(self.io_volts, 0.8, 2.0);
        if let Some(pin) = self.current_reference.filter(|_| self.reference_ohms > 0.0) {
            ctx.drive(pin, REFERENCE_VOLTS, 10.0);
        }
        for channel in &self.channels {
            if let Some(pin) = channel.receive {
                ctx.listen(pin, channel.sender.baud, false);
                ctx.drive(pin, self.io_volts, WEAK);
            }
        }
        self.drive_all(ctx);
        self.attach(ctx);
    }

    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, _level: Level) {
        if self.reset == Some(pin) {
            self.attach(ctx);
        } else if self.data.is_some_and(|(plus, minus)| pin == plus || pin == minus) {
            self.follow_host(ctx);
        }
    }

    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if token == ENUMERATED {
            self.ready = self.sees_host(ctx);
            self.drive_all(ctx);
        } else if let Some(channel) = self.channels.get_mut(token as usize) {
            channel.sender.on_timer(ctx);
        }
    }

    fn on_serial(&mut self, _ctx: &mut Ctx, pin: PinId, byte: SerialByte) {
        let ready = self.ready;
        if let Some(channel) = self.channels.iter_mut().find(|channel| channel.receive == Some(pin) && ready) {
            if channel.received.len() >= KEPT_CHARACTERS {
                channel.received.drain(..KEPT_CHARACTERS / 2);
            }
            channel.received.push(byte.value);
        }
    }

    fn check(&mut self, ctx: &mut Ctx) {
        let Some(pin) = self.current_reference.filter(|_| self.powered && self.reference_ohms > 0.0) else { return };
        let (ohms, wanted) = (ctx.volts(pin).unwrap_or(0.0) / ctx.amps(pin).max(1e-9), self.reference_ohms);
        if (ohms / wanted - 1.0).abs() > 0.05 {
            let (name, label) = (&self.reference, ctx.pin_label(pin));
            ctx.report(Severity::Error, "usb-reference", &[name], || {
                let there = if ohms > 1e6 { "nothing".to_string() } else { format!("{:.1}k", ohms / 1e3) };
                format!("{label} needs {:.0}k (1 percent) to ground and has {there}: the USB levels are wrong", wanted / 1e3)
            });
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
            "regulator": self.regulating, "attached": self.attached, "ready": self.ready, "ports": ports,
            "leaves_out": "USB traffic, MPSSE (JTAG, SPI, I2C), FIFO and bit-bang modes, the configuration EEPROM, CTS and the other \
                           inputs. The settings send_a, baud_a, rts_a and dtr_a stand in for a terminal program",
        })
    }

    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        let unknown = || format!("no setting named {key}");
        let (what, letter) = key.rsplit_once('_').ok_or_else(unknown)?;
        let named = |channel: &&mut Channel| letter.len() == 1 && letter.starts_with(channel.letter);
        let channel = self.channels.iter_mut().find(named).ok_or_else(unknown)?;
        match (what, value.as_f64(), value.as_str(), value.as_bool()) {
            ("baud", Some(baud), ..) if (300.0..=12e6).contains(&baud) => {
                channel.sender.baud = baud as u32;
                if let Some(pin) = channel.receive {
                    ctx.listen(pin, channel.sender.baud, false);
                }
            }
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
