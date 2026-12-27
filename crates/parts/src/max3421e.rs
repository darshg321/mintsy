//! MAX3421E USB host and peripheral controller on SPI. Register numbers and names as in Maxim's MAX3421E Programming
//! Guide (AN3785); "data sheet" is the MAX3421E data sheet.
//!
//! No USB device can be simulated behind it. It sees one plugged in by the pull-up on D+ or D-, and every transfer then
//! ends like one to a device that does not answer.
use board::{Ctx, Lanes, Level, Ns, Part, PartSpec, PinId, Severity, SpiTarget};
use library::Figures;
use serde_json::{Value, json};

const MS: Ns = 1_000_000;
/// Switchable resistors in the transceiver, data sheet, pin description of D+ and D-.
const PULL_DOWN: f64 = 15e3;
const PULL_UP: f64 = 1.5e3;

const RCVFIFO: usize = 1;
const SNDFIFO: usize = 2;
const SUDFIFO: usize = 4;
const USBIRQ: usize = 13;
const USBIEN: usize = 14;
const USBCTL: usize = 15;
const CPUCTL: usize = 16;
const PINCTL: usize = 17;
const REVISION: usize = 18;
const IOPINS1: usize = 20;
const IOPINS2: usize = 21;
const GPINIRQ: usize = 22;
const GPINIEN: usize = 23;
const GPINPOL: usize = 24;
const HIRQ: usize = 25;
const HIEN: usize = 26;
const MODE: usize = 27;
const HCTL: usize = 29;
const HXFR: usize = 30;
const HRSL: usize = 31;

// USBIRQ
const OSCOKIRQ: u8 = 1 << 0;
const NOVBUSIRQ: u8 = 1 << 5;
const VBUSIRQ: u8 = 1 << 6;
// USBCTL
const CONNECT: u8 = 1 << 3;
const PWRDOWN: u8 = 1 << 4;
const CHIPRES: u8 = 1 << 5;
// PINCTL
const POSINT: u8 = 1 << 2;
const INTLEVEL: u8 = 1 << 3;
const FDUPSPI: u8 = 1 << 4;
// HIRQ
const BUSEVENTIRQ: u8 = 1 << 0;
const SNDBAVIRQ: u8 = 1 << 3;
const CONDETIRQ: u8 = 1 << 5;
const FRAMEIRQ: u8 = 1 << 6;
const HXFRDNIRQ: u8 = 1 << 7;
// MODE
const HOST: u8 = 1 << 0;
const SOFKAENAB: u8 = 1 << 3;
const DMPULLDN: u8 = 1 << 6;
const DPPULLDN: u8 = 1 << 7;
// HCTL
const BUSRST: u8 = 1 << 0;
const FRMRST: u8 = 1 << 1;
const SAMPLEBUS: u8 = 1 << 2;
// HRSL
const KSTATUS: u8 = 1 << 6;
const JSTATUS: u8 = 1 << 7;
const HR_BUSY: u8 = 0x01;
const HR_TIMEOUT: u8 = 0x0E;

// Timer tokens
const OSCILLATOR: u32 = 0;
const FRAME: u32 = 1;
const BUS_RESET_DONE: u32 = 2;
const TRANSFER_DONE: u32 = 3;
const TOKENS: [u32; 4] = [OSCILLATOR, FRAME, BUS_RESET_DONE, TRANSFER_DONE];

/// The figures of its entry in `library/`, times in nanoseconds.
#[derive(Debug, Clone, Copy)]
struct Sheet {
    supply: [f64; 2],
    supply_vl: [f64; 2],
    supply_max: f64,
    low_volts: f64,
    high_share: f64,
    spi_max_hz: u32,
    crystal_hz: f64,
    oscillator_start: Ns,
    vbus_threshold: f64,
    revision: u8,
}

impl Sheet {
    fn read(spec: &PartSpec) -> Self {
        let figures = Figures::of(&spec.model, &spec.params);
        Self {
            supply: figures.range("supply"),
            supply_vl: figures.range("supply_vl"),
            supply_max: figures.number("supply_max"),
            low_volts: figures.number("input_low_volts"),
            high_share: figures.number("input_high_share"),
            spi_max_hz: figures.number("spi_max_hz") as u32,
            crystal_hz: figures.number("crystal_hz"),
            oscillator_start: figures.micros("oscillator_start_us"),
            vbus_threshold: figures.number("vbus_threshold"),
            revision: figures.number("revision") as u8,
        }
    }
}

#[derive(Clone, Copy)]
struct Pins {
    vcc: PinId,
    vl: PinId,
    ground: PinId,
    select: PinId,
    clock: PinId,
    data_in: PinId,
    data_out: PinId,
}

pub struct Max3421e {
    sheet: Sheet,
    reference: String,
    pins: Option<Pins>,
    interrupt: Option<PinId>,
    reset: Option<PinId>,
    vbus: Option<PinId>,
    crystal: Option<PinId>,
    /// D+, D-
    lines: [Option<PinId>; 2],
    inputs: [Option<PinId>; 8],
    outputs: [Option<PinId>; 8],

    registers: [u8; 32],
    /// RES is low.
    held: bool,
    /// The oscillator runs.
    running: bool,
    /// Register and direction of the transfer in progress, once the command byte is in.
    command: Option<(usize, bool)>,
    asserted: bool,
    transfers: u64,
}

pub fn new(spec: &PartSpec) -> Box<dyn Part> {
    Box::new(Max3421e {
        sheet: Sheet::read(spec),
        reference: spec.reference.clone(),
        pins: None,
        interrupt: None,
        reset: None,
        vbus: None,
        crystal: None,
        lines: [None; 2],
        inputs: [None; 8],
        outputs: [None; 8],
        registers: [0; 32],
        held: false,
        running: false,
        command: None,
        asserted: false,
        transfers: 0,
    })
}

impl Max3421e {
    fn is_host(&self) -> bool {
        self.registers[MODE] & HOST != 0
    }

    /// Programming guide, "Resets": the power-on reset clears everything, the others leave what the SPI clock runs.
    fn clear(&mut self, power_on: bool) {
        let kept = [USBCTL, PINCTL, IOPINS1, IOPINS2].map(|register| (register, self.registers[register]));
        self.registers = [0; 32];
        if !power_on {
            for (register, value) in kept {
                self.registers[register] = value;
            }
        }
        self.registers[REVISION] = self.sheet.revision;
        self.registers[HIRQ] = SNDBAVIRQ;
        self.running = false;
    }

    /// Starts or stops the oscillator, depending on RES, CHIPRES, PWRDOWN and the crystal.
    fn update_clock(&mut self, ctx: &mut Ctx) {
        for token in TOKENS {
            ctx.cancel(token);
        }
        self.running = false;
        if self.held || self.registers[USBCTL] & (CHIPRES | PWRDOWN) != 0 {
            return;
        }
        let hz = self.crystal.and_then(|pin| ctx.crystal_hz(pin));
        if hz.is_some_and(|hz| (hz / self.sheet.crystal_hz - 1.0).abs() < 0.0025) {
            ctx.after(self.sheet.oscillator_start, OSCILLATOR);
            return;
        }
        let (name, needs) = (&self.reference, self.sheet.crystal_hz / 1e6);
        ctx.report(Severity::Error, "usb-no-clock", &[name], || match hz {
            Some(hz) => format!("{name} has a {:.3} MHz crystal but needs {needs:.0} MHz: USB does not work", hz / 1e6),
            None => format!("{name} finds no {needs:.0} MHz crystal between XI and XO: its oscillator never starts, USB is dead"),
        });
    }

    fn update_pins(&mut self, ctx: &mut Ctx) {
        let bits = self.registers[IOPINS1] & 0x0F | self.registers[IOPINS2] << 4;
        for (bit, pin) in self.outputs.iter().enumerate() {
            if let Some(pin) = pin {
                ctx.drive_logic(*pin, bits >> bit & 1 == 1);
            }
        }
        let volts = self.pins.and_then(|pins| ctx.volts(pins.vcc)).unwrap_or(3.3);
        let (mode, host) = (self.registers[MODE], self.is_host());
        let connected = !host && self.registers[USBCTL] & CONNECT != 0;
        let plus = if connected { Some((volts, PULL_UP)) } else { (host && mode & DPPULLDN != 0).then_some((0.0, PULL_DOWN)) };
        let minus = (host && mode & DMPULLDN != 0).then_some((0.0, PULL_DOWN));
        for (pin, pull) in self.lines.into_iter().zip([plus, minus]) {
            match (pin, pull) {
                (Some(pin), Some((volts, ohms))) => ctx.drive(pin, volts, ohms),
                (Some(pin), None) => ctx.release(pin),
                _ => {}
            }
        }
        self.update_interrupt(ctx);
    }

    fn update_interrupt(&mut self, ctx: &mut Ctx) {
        let pending = [(USBIRQ, USBIEN), (GPINIRQ, GPINIEN), (HIRQ, HIEN)];
        let any = pending.iter().any(|(irq, enable)| self.registers[*irq] & self.registers[*enable] != 0);
        self.asserted = any && self.registers[CPUCTL] & 1 != 0;
        let Some(pin) = self.interrupt else { return };
        let pinctl = self.registers[PINCTL];
        if pinctl & INTLEVEL == 0 {
            // one edge per event; shown as a level until it is dealt with
            ctx.drive_logic(pin, self.asserted == (pinctl & POSINT != 0));
        } else if self.asserted {
            ctx.drive(pin, 0.0, 50.0); // open drain
        } else {
            ctx.release(pin);
        }
    }

    fn raise(&mut self, ctx: &mut Ctx, register: usize, bits: u8) {
        self.registers[register] |= bits;
        self.update_interrupt(ctx);
    }

    /// J or K state of the bus. J is the idle state of a full-speed device, which pulls up D+.
    fn sample_bus(&mut self, ctx: &Ctx) {
        let [plus, minus] = self.lines.map(|pin| pin.is_some_and(|pin| ctx.level(pin) == Level::High));
        let state = match (plus, minus) {
            (true, false) => JSTATUS,
            (false, true) => KSTATUS,
            _ => 0,
        };
        self.registers[HRSL] = self.registers[HRSL] & 0x3F | state;
    }

    fn read_register(&self, ctx: &Ctx, register: usize) -> u8 {
        let inputs = |first: usize| {
            (0..4).fold(0, |bits, n| {
                // pulled up inside
                let high = self.inputs[first + n].is_none_or(|pin| ctx.level(pin) != Level::Low);
                bits | u8::from(high) << (4 + n)
            })
        };
        match register {
            RCVFIFO | SNDFIFO | SUDFIFO => 0, // nothing was ever received
            IOPINS1 => self.registers[IOPINS1] & 0x0F | inputs(0),
            IOPINS2 => self.registers[IOPINS2] & 0x0F | inputs(4),
            _ => self.registers[register],
        }
    }

    fn start_frames(&self, ctx: &mut Ctx) {
        ctx.cancel(FRAME);
        if self.running && self.is_host() && self.registers[MODE] & SOFKAENAB != 0 {
            ctx.after(MS, FRAME);
        }
    }

    fn write_register(&mut self, ctx: &mut Ctx, register: usize, value: u8) {
        match register {
            // a one clears the request; the send buffer flag follows the buffer
            USBIRQ | GPINIRQ => self.registers[register] &= !value,
            HIRQ => self.registers[HIRQ] &= !(value & !SNDBAVIRQ),
            USBCTL => {
                let before = std::mem::replace(&mut self.registers[USBCTL], value);
                if (before ^ value) & (CHIPRES | PWRDOWN) != 0 {
                    if value & CHIPRES != 0 {
                        self.clear(false);
                    }
                    self.update_clock(ctx);
                }
            }
            MODE => {
                self.registers[MODE] = value;
                self.start_frames(ctx);
            }
            HCTL => {
                if value & BUSRST != 0 && self.running {
                    self.registers[HCTL] |= BUSRST;
                    ctx.after(50 * MS, BUS_RESET_DONE);
                }
                if value & SAMPLEBUS != 0 {
                    self.sample_bus(ctx);
                }
                if value & FRMRST != 0 {
                    self.start_frames(ctx);
                }
            }
            HXFR if self.running && self.is_host() => {
                self.transfers += 1;
                self.registers[HRSL] = self.registers[HRSL] & 0xF0 | HR_BUSY;
                // a token packet and the 18 bit times a device has to answer at 12 Mbit/s
                ctx.after(5_000, TRANSFER_DONE);
                let name = &self.reference;
                ctx.report(Severity::Info, "usb-device-not-simulated", &[name], || {
                    format!("{name} starts a USB transfer. No USB device is simulated behind it, so it ends with \"device did not respond\"")
                });
            }
            HXFR | HRSL | REVISION | RCVFIFO | SNDFIFO | SUDFIFO => {}
            _ => self.registers[register] = value,
        }
        self.update_pins(ctx);
    }
}

impl Part for Max3421e {
    fn start(&mut self, ctx: &mut Ctx) {
        let find = |name: &str| ctx.soldered_pin(name);
        let bus = ["VCC", "VL", "GND", "SS", "SCLK", "MOSI", "MISO"].map(find);
        let [Some(vcc), Some(vl), Some(ground), Some(select), Some(clock), Some(data_in), Some(data_out)] = bus else {
            let name = &self.reference;
            ctx.report(Severity::Error, "part-pins-missing", &[name], || {
                format!("{name}: supply or bus pins are not identified")
            });
            return;
        };
        self.pins = Some(Pins { vcc, vl, ground, select, clock, data_in, data_out });
        [self.interrupt, self.reset, self.vbus, self.crystal] = ["INT", "RES", "VBCOMP", "XI"].map(find);
        self.lines = ["DP", "DM"].map(find);
        self.inputs = std::array::from_fn(|n| find(&format!("GPIN{n}")));
        self.outputs = std::array::from_fn(|n| find(&format!("GPOUT{n}")));
        let sheet = self.sheet;
        for (pin, [lowest, _]) in [(vcc, sheet.supply), (vl, sheet.supply_vl)] {
            ctx.require_power(pin, ground, lowest, sheet.supply_max);
            ctx.limit_volts(pin, -0.3, sheet.supply_max);
        }
        if let Some(vbus) = self.vbus {
            ctx.limit_volts(vbus, -0.3, 6.0);
        }
    }

    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        let Some(pins) = self.pins else { return };
        if !on {
            for token in TOKENS {
                ctx.cancel(token);
            }
            (self.running, self.command) = (false, None);
            return;
        }
        let vl = ctx.volts(pins.vl).unwrap_or(3.3) - ctx.volts(pins.ground).unwrap_or(0.0);
        ctx.set_io(vl, self.sheet.low_volts, self.sheet.high_share * vl);
        for pin in [pins.select, pins.clock, pins.data_in, pins.data_out] {
            ctx.limit_volts(pin, -0.3, vl + 0.3);
        }
        for pin in self.lines.into_iter().flatten() {
            ctx.set_thresholds(pin, 0.8, 2.0); // USB levels
        }
        if let Some(vbus) = self.vbus {
            ctx.set_thresholds(vbus, self.sheet.vbus_threshold - 0.1, self.sheet.vbus_threshold + 0.1);
        }
        for pin in self.inputs.into_iter().flatten() {
            ctx.drive(pin, vl, 50e3); // internal pull-up
        }
        self.held = self.reset.is_some_and(|pin| ctx.level(pin) == Level::Low);
        self.clear(true);
        self.update_pins(ctx);
        self.update_clock(ctx);
    }

    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, level: Level) {
        if Some(pin) == self.reset {
            let held = level == Level::Low;
            if held != self.held {
                self.held = held;
                self.clear(false);
                self.update_pins(ctx);
                self.update_clock(ctx);
            }
        } else if self.lines.contains(&Some(pin)) {
            let before = self.registers[HRSL];
            self.sample_bus(ctx);
            let pulls = self.registers[MODE] & (DPPULLDN | DMPULLDN) == DPPULLDN | DMPULLDN;
            if self.running && self.is_host() && pulls && before != self.registers[HRSL] {
                self.raise(ctx, HIRQ, CONDETIRQ);
            }
        } else if Some(pin) == self.vbus {
            self.raise(ctx, USBIRQ, if level == Level::High { VBUSIRQ } else { NOVBUSIRQ });
        } else if let Some(bit) = self.inputs.iter().position(|input| *input == Some(pin)) {
            let rising = self.registers[GPINPOL] >> bit & 1 == 1;
            if (level == Level::High) == rising {
                self.raise(ctx, GPINIRQ, 1 << bit);
            }
        }
    }

    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        match token {
            OSCILLATOR => {
                self.running = true;
                self.start_frames(ctx);
                self.raise(ctx, USBIRQ, OSCOKIRQ);
            }
            FRAME => {
                ctx.after(MS, FRAME);
                self.raise(ctx, HIRQ, FRAMEIRQ);
            }
            BUS_RESET_DONE => {
                self.registers[HCTL] &= !BUSRST;
                self.raise(ctx, HIRQ, BUSEVENTIRQ);
            }
            _ => {
                self.registers[HRSL] = self.registers[HRSL] & 0xF0 | HR_TIMEOUT;
                self.raise(ctx, HIRQ, HXFRDNIRQ);
            }
        }
    }

    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        self.pins.is_some().then_some(self as &mut dyn SpiTarget)
    }

    fn describe(&self) -> Value {
        let device = match self.registers[HRSL] & (JSTATUS | KSTATUS) {
            JSTATUS => "full speed",
            KSTATUS => "low speed",
            _ => "none",
        };
        json!({
            "oscillator": self.running, "role": if self.is_host() { "host" } else { "peripheral" }, "device": device,
            "interrupt": self.asserted, "transfers": self.transfers,
            "leaves_out": "USB devices and transfers: each one times out. Peripheral mode beyond the pull-up, suspend and resume, GPX",
        })
    }
}

impl SpiTarget for Max3421e {
    fn pins(&self) -> [PinId; 4] {
        self.pins.map_or([PinId(u32::MAX); 4], |p| [p.select, p.clock, p.data_in, p.data_out])
    }
    fn max_hz(&self) -> u32 {
        self.sheet.spi_max_hz
    }
    fn supports_mode(&self, mode: u8) -> bool {
        matches!(mode, 0 | 3)
    }
    fn select(&mut self, _ctx: &mut Ctx, _selected: bool) {
        self.command = None;
    }
    fn next_out(&self, ctx: &Ctx) -> u8 {
        let full_duplex = self.registers[PINCTL] & FDUPSPI != 0;
        match self.command {
            Some((register, false)) => self.read_register(ctx, register),
            _ if !full_duplex => 0xFF,
            // figure 2: with separate data lines the host's interrupt flags come back with the command byte
            None if self.is_host() => self.registers[HIRQ],
            _ => 0,
        }
    }
    /// Before FDUPSPI is set it answers on MOSI.
    fn lanes(&self) -> Lanes {
        let answers = matches!(self.command, Some((_, false)));
        Lanes { count: 1, reads: self.registers[PINCTL] & FDUPSPI != 0 || !answers }
    }
    fn exchange(&mut self, ctx: &mut Ctx, mosi: u8) -> u8 {
        let out = self.next_out(ctx);
        let Some((register, write)) = self.command else {
            self.command = Some((usize::from(mosi >> 3), mosi & 2 != 0));
            return out;
        };
        // "Accessing the MAX3421E Registers": the address stays at a FIFO, at R20 and at R31, and counts up elsewhere
        let next = if register < USBIRQ || register == IOPINS1 || register == HRSL { register } else { register + 1 };
        self.command = Some((next, write));
        if write {
            self.write_register(ctx, register, mosi);
        }
        out
    }
}
