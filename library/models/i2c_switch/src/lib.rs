//! Switches that connect an I2C bus with some of several others, as a program tells them over the bus itself: PCA9545A and its relatives.
//!
//! Between the buses are transistors that only pass a low level; high levels are made by the pull-ups on each side. Whole bytes pass by what
//! `passes` says. What hangs on a bus that is not connected neither hears nor answers.
use board::{Branch, Ctx, I2cTarget, Kind, Level, Model, Part, PartSpec, PinId, Severity};
use kit::electrical::{OpenDrain, wired};
use serde_json::{Value, json};

const CHANNELS: usize = 8;

/// One wire through a transistor: from the bus of the master to a channel.
struct Way {
    ends: [PinId; 2],
    gate: Branch,
    closed: bool,
}

struct Channel {
    clock_and_data: Vec<Way>,
    interrupt: Option<PinId>,
}

struct I2cSwitch {
    supply: [f64; 2],
    /// Address with both address pins low.
    address: u8,
    ohms: f64,
    /// Share of the supply up to which the transistors conduct.
    pass: f64,
    pins: Option<[PinId; 2]>,
    address_pins: [Option<PinId>; 3],
    reset: Option<PinId>,
    interrupt: OpenDrain,
    channels: Vec<Channel>,
    /// The control register, and what a transfer that is not over yet has written into it: it counts from the stop condition on.
    control: u8,
    written: Option<u8>,
}

impl I2cSwitch {
    fn new(spec: &PartSpec) -> Self {
        let supply = |at: usize, otherwise: f64| {
            spec.params.get("supply").and_then(|range| range.get(at)).and_then(Value::as_f64).unwrap_or(otherwise)
        };
        Self {
            supply: [supply(0, 2.3), supply(1, 5.5)],
            address: spec.param_f64("address", 112.0) as u8,
            ohms: spec.param_f64("ohms", 13.0),
            pass: spec.param_f64("pass_share", 0.6),
            pins: None,
            address_pins: [None; 3],
            reset: None,
            interrupt: OpenDrain::default(),
            channels: Vec::new(),
            control: 0,
            written: None,
        }
    }
    fn is_reset(&self, ctx: &Ctx) -> bool {
        self.reset.is_some_and(|pin| ctx.level(pin) == Level::Low)
    }
    /// Lowest channel lowest.
    fn interrupts(&self, ctx: &Ctx) -> u8 {
        let low = |channel: &Channel| channel.interrupt.is_some_and(|pin| ctx.level(pin) == Level::Low);
        self.channels.iter().enumerate().fold(0, |bits, (at, channel)| bits | u8::from(low(channel)) << at)
    }
    fn show_interrupts(&mut self, ctx: &mut Ctx) {
        let any = self.interrupts(ctx) != 0;
        self.interrupt.set(ctx, any);
    }
    fn pass_on(&mut self, ctx: &mut Ctx) {
        let supply = wired(ctx, "VCC").and_then(|pin| ctx.volts(pin)).unwrap_or(0.0);
        let limit = if ctx.powered() { supply * self.pass } else { 0.0 };
        for (at, channel) in self.channels.iter_mut().enumerate() {
            let on = self.control >> at & 1 == 1;
            for way in &mut channel.clock_and_data {
                // a wire that nobody holds is not low
                let lowest = way.ends.iter().filter_map(|pin| ctx.volts(*pin)).fold(f64::INFINITY, f64::min);
                let closed = on && lowest < limit;
                if closed != way.closed {
                    way.closed = closed;
                    if closed {
                        ctx.close_branch(way.gate, self.ohms, 0.0);
                    } else {
                        ctx.open_branch(way.gate);
                    }
                }
            }
        }
    }
}

impl Part for I2cSwitch {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pins = wired(ctx, "SCL").zip(wired(ctx, "SDA")).map(|(clock, data)| [clock, data]);
        self.address_pins = ["A0", "A1", "A2"].map(|name| wired(ctx, name));
        self.reset = wired(ctx, "RESET");
        self.interrupt = OpenDrain::new(ctx, "INT");
        for at in 0..CHANNELS {
            let names = [format!("SC{at}"), format!("SD{at}"), format!("INT{at}")];
            if names[..2].iter().all(|name| ctx.pin(name).is_none()) {
                break;
            }
            let mut clock_and_data = Vec::new();
            for (main, name) in self.pins.into_iter().flatten().zip(&names) {
                if let Some(own) = wired(ctx, name) {
                    clock_and_data.push(Way { ends: [main, own], gate: ctx.branch(main, own), closed: false });
                }
            }
            self.channels.push(Channel { clock_and_data, interrupt: wired(ctx, &names[2]) });
        }
        if let (Some(supply), Some(ground)) = (ctx.soldered_pin("VCC"), ctx.soldered_pin("GND")) {
            ctx.require_power(supply, ground, self.supply[0], self.supply[1]);
        }
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        (self.control, self.written) = (0, None);
        if on {
            let supply = wired(ctx, "VCC").and_then(|pin| ctx.volts(pin)).unwrap_or(3.3);
            ctx.set_io(supply, 0.3 * supply, 0.7 * supply);
            self.show_interrupts(ctx);
        }
        self.pass_on(ctx);
    }
    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, _level: Level) {
        if self.reset == Some(pin) && self.is_reset(ctx) {
            (self.control, self.written) = (0, None);
            self.pass_on(ctx);
        } else if self.channels.iter().any(|channel| channel.interrupt == Some(pin)) {
            self.show_interrupts(ctx);
        }
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        self.pass_on(ctx);
    }
    fn i2c(&mut self) -> Option<&mut dyn I2cTarget> {
        self.pins.is_some().then_some(self)
    }
    fn describe(&self) -> Value {
        let on = |at: &usize| self.control >> at & 1 == 1;
        json!({ "connected": (0..self.channels.len()).filter(on).collect::<Vec<_>>() })
    }
}

impl I2cTarget for I2cSwitch {
    fn pins(&self) -> [PinId; 2] {
        self.pins.unwrap_or([PinId(u32::MAX); 2])
    }
    fn start(&mut self, ctx: &mut Ctx, address: u8, _read: bool) -> bool {
        let high = |at: usize| self.address_pins[at].is_some_and(|pin| ctx.level(pin) == Level::High);
        let own = self.address | (0..3).fold(0, |bits, at| bits | u8::from(high(at)) << at);
        address == own && !self.is_reset(ctx)
    }
    fn write(&mut self, _ctx: &mut Ctx, value: u8) -> bool {
        // "the last byte written is saved"
        self.written = Some(value);
        true
    }
    fn read(&mut self, ctx: &mut Ctx) -> u8 {
        self.interrupts(ctx) << 4 | self.control
    }
    fn passes(&self, to: &mut Vec<[PinId; 2]>) {
        for channel in self.channels.iter().enumerate().filter(|(at, _)| self.control >> at & 1 == 1).map(|(_, channel)| channel)
        {
            if let [clock, data] = &channel.clock_and_data[..] {
                to.push([clock.ends[1], data.ends[1]]);
            }
        }
    }
    fn stop(&mut self, ctx: &mut Ctx) {
        let Some(value) = self.written.take() else { return };
        self.control = value & ((1_u16 << self.channels.len()) - 1) as u8;
        self.pass_on(ctx);
        for (at, channel) in self.channels.iter().enumerate().filter(|(at, _)| value >> at & 1 == 1) {
            if let Some(way) = channel.clock_and_data.iter().find(|way| ctx.volts(way.ends[1]).is_none()) {
                let (label, name) = (ctx.pin_label(way.ends[1]), ctx.reference());
                ctx.report(Severity::Warning, Kind::Level, &[&label], || {
                    format!("channel {at} of {name} is in use, and nothing pulls {label} up")
                });
            }
        }
    }
}

/// `SC0`, `SD0` and `INT0` belong to the first channel, up to eight.
pub const I2C_SWITCH: Model = Model {
    name: "I2cSwitch",
    roles: &[
        "VCC", "GND", "SCL", "SDA", "A0", "A1", "A2", "RESET", "INT", "SC0", "SD0", "INT0", "SC1", "SD1", "INT1", "SC2", "SD2",
        "INT2", "SC3", "SD3", "INT3", "SC4", "SD4", "SC5", "SD5", "SC6", "SD6", "SC7", "SD7", "NC",
    ],
    required: &["VCC", "GND", "SCL", "SDA"],
    supplies: &[("VCC", "GND")],
    needs: &["address", "ohms", "pass_share"],
    ..Model::CHIP
};

board::module! { parts: { &I2C_SWITCH => |spec| Some(Box::new(I2cSwitch::new(spec))) } }
