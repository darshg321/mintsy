//! GPIO ports (RM0090 chapter 8). The only code that drives the microcontroller's pads.
//!
//! Every pad knows which peripheral signal is routed to it, and every signal knows its pad, so a peripheral can
//! find "the pad that is `SPI1_SCK` right now" with one array access.
use crate::chip::{Chip, Family, PORTS};
use crate::signal::Signal;
use crate::soc::Soc;
use board::{Level, PinId};
use cortexm::Memory;

const NO_PAD: u8 = 0xFF;
/// Weak pull-up and pull-down, DS8626 table 48: 30 to 50 kOhm.
const PULL_OHMS: f64 = 40e3;
/// Output resistance: 0.4 V drop at 8 mA is 50 Ohm worst case (DS8626 table 49).
const DRIVE_OHMS: f64 = 30.0;

pub(crate) const MODE_INPUT: u32 = 0;
pub(crate) const MODE_OUTPUT: u32 = 1;
pub(crate) const MODE_ALTERNATE: u32 = 2;
pub(crate) const MODE_ANALOG: u32 = 3;

/// What a peripheral wants a push-pull pad to do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Output {
    /// Not driven: the pull resistors decide.
    Off,
    Low,
    High,
    /// Fast PWM, seen by the DC solver as its average: 0.0 to 1.0 of the supply.
    Average(f64),
}

impl From<bool> for Output {
    fn from(high: bool) -> Self {
        if high { Self::High } else { Self::Low }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Port {
    moder: u32,
    otyper: u32,
    ospeedr: u32,
    pupdr: u32,
    pub odr: u32,
    lckr: u32,
    lock_step: u8,
    afr: [u32; 2],
    /// CRL and CRH of the F1, see `pads_f1`.
    pub config: [u32; 2],
    /// Last logic level seen at each pad. A level between the thresholds leaves it alone, as a Schmitt trigger
    /// does.
    pub levels: u32,
    pub pads: [Option<PinId>; 16],
    signals: [Signal; 16],
    /// Pads that were last declared as not 5 V tolerant.
    fragile: u32,
    /// Pads on a wire with another processor, and those of them that are plain inputs and want its bytes as edges.
    shared: u32,
    edges: u32,
}

impl Port {
    pub fn push_pull(&self, pin: usize) -> bool {
        self.otyper >> pin & 1 == 0
    }
    pub fn mode(&self, pin: usize) -> u32 {
        self.moder >> (pin * 2) & 3
    }
    pub fn configure(&mut self, pin: usize, mode: u32, pull: u32, open_drain: bool) {
        let pair = |old: u32, new: u32| old & !(3 << (pin * 2)) | new << (pin * 2);
        (self.moder, self.pupdr) = (pair(self.moder, mode), pair(self.pupdr, pull));
        self.otyper = self.otyper & !(1 << pin) | u32::from(open_drain) << pin;
    }
    fn analog_pins(&self) -> u32 {
        (0..16).filter(|p| self.mode(*p) == MODE_ANALOG).fold(0, |mask, p| mask | 1 << p)
    }
    /// Pads that are plain outputs.
    pub fn output_pins(&self) -> u32 {
        (0..16).filter(|p| self.mode(*p) == MODE_OUTPUT).fold(0, |mask, p| mask | 1 << p)
    }
    fn reset(&mut self, port: usize) {
        // the debug pins PA13..PA15, PB3 and PB4 start as alternate functions with pulls (RM0090 8.4)
        (self.moder, self.ospeedr, self.pupdr) = match port {
            0 => (0xA800_0000, 0x0C00_0000, 0x6400_0000),
            1 => (0x0000_0280, 0x0000_00C0, 0x0000_0100),
            _ => (0, 0, 0),
        };
        (self.otyper, self.odr, self.lckr, self.lock_step, self.afr) = (0, 0, 0, 0, [0; 2]);
    }
}

#[derive(Debug)]
pub(crate) struct Gpio {
    pub ports: [Port; PORTS],
    /// Pad (port * 16 + pin) of each `PinId`, offset by `first_pin`.
    pad_of: Vec<u8>,
    first_pin: u32,
    /// Pad carrying each signal.
    routes: [u8; Signal::COUNT],
    pub vdd: f64,
}

impl Gpio {
    /// `find` looks up a pad by name, `shared` tells whether another processor is on its wire.
    pub fn new(find: impl Fn(&str) -> Option<PinId>, shared: impl Fn(PinId) -> bool) -> Self {
        let port = Port {
            moder: 0,
            otyper: 0,
            ospeedr: 0,
            pupdr: 0,
            odr: 0,
            lckr: 0,
            lock_step: 0,
            afr: [0; 2],
            config: [0; 2],
            levels: 0,
            pads: [None; 16],
            signals: [Signal::None; 16],
            fragile: 0,
            shared: 0,
            edges: 0,
        };
        let mut ports = std::array::from_fn(|_| port.clone());
        let mut known = Vec::new();
        for (index, port) in ports.iter_mut().enumerate() {
            let mut meets = 0;
            for (pin, pad) in port.pads.iter_mut().enumerate() {
                *pad = find(&format!("P{}{pin}", char::from(b'A' + index as u8)));
                known.extend(pad.map(|id| (id.0, (index * 16 + pin) as u8)));
                meets |= u32::from(pad.is_some_and(&shared)) << pin;
            }
            port.shared = meets;
        }
        let first_pin = known.iter().map(|(id, _)| *id).min().unwrap_or(0);
        let last_pin = known.iter().map(|(id, _)| *id).max().unwrap_or(0);
        let mut pad_of = vec![NO_PAD; (last_pin - first_pin) as usize + 1];
        for (id, pad) in known {
            pad_of[(id - first_pin) as usize] = pad;
        }
        Self { ports, pad_of, first_pin, routes: [NO_PAD; Signal::COUNT], vdd: 3.3 }
    }

    /// (port, pin number) of a microcontroller pin.
    pub fn locate(&self, pin: PinId) -> Option<(usize, usize)> {
        let index = pin.0.checked_sub(self.first_pin)? as usize;
        let pad = *self.pad_of.get(index)?;
        (pad != NO_PAD).then_some((usize::from(pad >> 4), usize::from(pad & 15)))
    }

    /// The pad that carries this signal right now, `None` when the firmware has not routed it anywhere.
    #[inline]
    pub fn pad(&self, signal: Signal) -> Option<PinId> {
        let pad = self.routes[signal.index()];
        if pad == NO_PAD { None } else { self.ports[usize::from(pad >> 4)].pads[usize::from(pad & 15)] }
    }

    pub fn signal_at(&self, port: usize, pin: usize) -> Signal {
        self.ports[port].signals[pin]
    }

    fn wanted_signal(&self, chip: &Chip, port: usize, pin: usize) -> Signal {
        let p = &self.ports[port];
        if p.mode(pin) != MODE_ALTERNATE {
            return Signal::None;
        }
        chip.alternate(port, pin, (p.afr[pin >> 3] >> ((pin & 7) * 4) & 15) as usize)
    }

    /// Returns the signals that moved: the one that left the pad and the one that arrived.
    fn reroute(&mut self, port: usize, pin: usize, new: Signal) -> Option<(Signal, Signal)> {
        let old = std::mem::replace(&mut self.ports[port].signals[pin], new);
        if old == new {
            return None;
        }
        let pad = (port * 16 + pin) as u8;
        if old != Signal::None && self.routes[old.index()] == pad {
            // another pad may still carry it
            let other = (0..PORTS * 16).find(|i| self.ports[i >> 4].signals[i & 15] == old);
            self.routes[old.index()] = other.map_or(NO_PAD, |i| i as u8);
        }
        if new != Signal::None && self.routes[new.index()] == NO_PAD {
            self.routes[new.index()] = pad;
        }
        Some((old, new))
    }

    /// Voltage and resistance the pad puts on its net, `None` when it floats.
    fn drive(&self, port: usize, pin: usize, alternate: Output) -> Option<(f64, f64)> {
        let p = &self.ports[port];
        let output = match p.mode(pin) {
            MODE_OUTPUT => Output::from(p.odr >> pin & 1 != 0),
            MODE_ALTERNATE => alternate,
            MODE_ANALOG => return None,
            _ => Output::Off,
        };
        let open_drain = p.otyper >> pin & 1 != 0;
        match output {
            Output::Low => return Some((0.0, DRIVE_OHMS)),
            Output::High if !open_drain => return Some((self.vdd, DRIVE_OHMS)),
            Output::Average(duty) if !open_drain => return Some((self.vdd * duty, DRIVE_OHMS)),
            _ => {}
        }
        match p.pupdr >> (pin * 2) & 3 {
            1 => Some((self.vdd, PULL_OHMS)),
            2 => Some((0.0, PULL_OHMS)),
            _ => None,
        }
    }

    /// `{pad: function}` of every pad the firmware has configured.
    pub fn describe(&self) -> serde_json::Value {
        let mut pins = serde_json::Map::new();
        for index in (0..PORTS * 16).filter(|i| self.ports[i >> 4].pads[i & 15].is_some()) {
            let (port, pin) = (index >> 4, index & 15);
            let p = &self.ports[port];
            let function = match (p.mode(pin), p.signals[pin]) {
                (MODE_INPUT, _) => continue,
                (MODE_OUTPUT, _) => "output".to_owned(),
                (MODE_ANALOG, _) => "analog".to_owned(),
                (_, Signal::None) => format!("AF{}", p.afr[pin >> 3] >> ((pin & 7) * 4) & 15),
                (_, signal) => signal.name(),
            };
            pins.insert(format!("P{}{pin}", char::from(b'A' + port as u8)), function.into());
        }
        pins.into()
    }

    pub fn read(&self, port: usize, offset: u32) -> u32 {
        let p = &self.ports[port];
        match offset {
            0x00 => p.moder,
            0x04 => p.otyper,
            0x08 => p.ospeedr,
            0x0C => p.pupdr,
            0x10 => p.levels & !p.analog_pins(), // the Schmitt trigger is off in analog mode
            0x14 => p.odr,
            0x1C => p.lckr,
            0x20 => p.afr[0],
            0x24 => p.afr[1],
            _ => 0,
        }
    }
}

/// Seconds from 0 to 100 % of an output's edge by its OSPEEDR. DS8626, table 50, gives the slowest chips from 10 to 90 % into 10 pF: 6, 4
/// and 2.5 ns, and for the lowest speed only a sixth of the frequency of the next one. From 0 to 100 % is a quarter more, and a usual chip
/// needs about 60 % of the limit.
const RISE: [f64; 4] = [28e-9, 4.5e-9, 3e-9, 1.9e-9];

impl Soc {
    pub(crate) fn gpio_reset(&mut self, mem: &mut Memory) {
        for port in 0..PORTS {
            self.gpio_reset_port(mem, port);
        }
        for index in 0..PORTS * 16 {
            let (port, pin) = (index >> 4, index & 15);
            let level = self.gpio.ports[port].pads[pin].map(|id| self.fabric.level(id));
            let p = &mut self.gpio.ports[port];
            p.levels = p.levels & !(1 << pin) | u32::from(level == Some(Level::High)) << pin;
        }
    }

    pub(crate) fn gpio_reset_port(&mut self, mem: &mut Memory, port: usize) {
        self.gpio.ports[port].reset(port);
        if self.chip.family == Family::F1 {
            self.pads_reset(mem, port);
            return;
        }
        self.gpio_reconfigure(mem, port, 0xFFFF);
    }

    pub(crate) fn gpio_write(&mut self, mem: &mut Memory, port: usize, offset: u32, value: u32) {
        let locked = if self.gpio.ports[port].lckr >> 16 & 1 != 0 { self.gpio.ports[port].lckr & 0xFFFF } else { 0 };
        let frozen2 = (0..16).filter(|p| locked >> p & 1 != 0).fold(0, |mask, p| mask | 3 << (p * 2));
        let p = &mut self.gpio.ports[port];
        // pins whose configuration changed, from registers with one or two bits per pin
        let pairs = |old: u32, new: u32| {
            let diff = old ^ new;
            (0..16).filter(|p| diff >> (p * 2) & 3 != 0).fold(0, |mask, p| mask | 1 << p)
        };
        let changed = match offset {
            0x00 => {
                let new = value & !frozen2 | p.moder & frozen2;
                pairs(std::mem::replace(&mut p.moder, new), new)
            }
            0x04 => {
                let new = value & 0xFFFF & !locked | p.otyper & locked;
                std::mem::replace(&mut p.otyper, new) ^ new
            }
            0x08 => {
                let new = value & !frozen2 | p.ospeedr & frozen2;
                pairs(std::mem::replace(&mut p.ospeedr, new), new)
            }
            0x0C => {
                let new = value & !frozen2 | p.pupdr & frozen2;
                pairs(std::mem::replace(&mut p.pupdr, new), new)
            }
            0x14 => return self.gpio_output(mem, port, value & 0xFFFF),
            0x18 => {
                let new = p.odr & !(value >> 16) | value & 0xFFFF; // set wins over reset
                return self.gpio_output(mem, port, new);
            }
            0x1C => {
                self.gpio_lock(port, value);
                0
            }
            0x20 | 0x24 => {
                let half = (offset >> 2 & 1) as usize;
                let keep = (0..8).filter(|n| locked >> (n + half * 8) & 1 != 0).fold(0, |mask, n| mask | 15 << (n * 4));
                let new = value & !keep | p.afr[half] & keep;
                let diff = std::mem::replace(&mut p.afr[half], new) ^ new;
                (0..8).filter(|n| diff >> (n * 4) & 15 != 0).fold(0, |mask, n| mask | 1 << (n + half as u32 * 8))
            }
            _ => 0,
        };
        if changed != 0 {
            self.gpio_reconfigure(mem, port, changed);
        }
    }

    /// Lock key sequence: write 1, write 0, write 1, read, all with the same pin mask (RM0090 8.4.8).
    fn gpio_lock(&mut self, port: usize, value: u32) {
        let p = &mut self.gpio.ports[port];
        if p.lckr >> 16 & 1 != 0 {
            return;
        }
        let key = value >> 16 & 1 != 0;
        let same = p.lckr & 0xFFFF == value & 0xFFFF;
        p.lock_step = match (p.lock_step, key) {
            (0, true) => 1,
            (1, false) if same => 2,
            (2, true) if same => 3,
            _ => 0,
        };
        p.lckr = value & 0xFFFF | u32::from(p.lock_step == 3) << 16;
    }

    fn gpio_output(&mut self, mem: &mut Memory, port: usize, new: u32) {
        let p = &mut self.gpio.ports[port];
        let mut changed = std::mem::replace(&mut p.odr, new) ^ new;
        while changed != 0 {
            let pin = changed.trailing_zeros() as usize;
            changed &= changed - 1;
            if self.gpio.ports[port].mode(pin) == MODE_OUTPUT {
                self.gpio_apply(port, pin);
            }
        }
        self.pump(mem);
    }

    pub(crate) fn gpio_reconfigure(&mut self, mem: &mut Memory, port: usize, pins: u32) {
        for pin in (0..16).filter(|p| pins >> p & 1 != 0) {
            let wanted = match self.chip.family {
                Family::F1 => self.pad_signal(port, pin),
                Family::F4 => self.gpio.wanted_signal(&self.chip, port, pin),
            };
            if let Some((old, new)) = self.gpio.reroute(port, pin, wanted) {
                for signal in [old, new] {
                    if let Signal::UsartRx(n) | Signal::UsartTx(n) = signal {
                        self.usart_listen(usize::from(n));
                    }
                    if let Signal::Channel(timer, _) | Signal::Inverted(timer, _) = signal {
                        self.pwm_routed(mem, usize::from(timer));
                    }
                }
            }
            if let Some(pad) = self.gpio.ports[port].pads[pin] {
                self.fabric.set_rise(pad, RISE[(self.gpio.ports[port].ospeedr >> (pin * 2) & 3) as usize]);
            }
            self.gpio_apply(port, pin);
            self.gpio_limit(port, pin);
            self.gpio_listen(port, pin);
        }
        self.pump(mem);
    }

    /// Absolute maximum voltage of a pad (DS8626 tables 7 and 11): PA4 and PA5 are `TTa` pads, and the others lose
    /// their 5 V tolerance in analog mode. The F1 has more pads that never have it (DS5319 table 5, column I/O level).
    fn gpio_limit(&mut self, port: usize, pin: usize) {
        let never = match self.chip.family {
            Family::F1 => matches!((port, pin), (0, 0..=7) | (1, 0 | 1 | 5) | (2, 0..=5 | 13..=15) | (3, 0 | 1)),
            Family::F4 => port == 0 && matches!(pin, 4 | 5),
        };
        let p = &mut self.gpio.ports[port];
        let fragile = p.mode(pin) == MODE_ANALOG || never;
        if let Some(pad) = p.pads[pin].filter(|_| (p.fragile >> pin & 1 != 0) != fragile) {
            p.fragile ^= 1 << pin;
            self.fabric.limit_volts(pad, -0.3, if fragile { 4.0 } else { 5.5 });
        }
    }

    /// A plain input sees what another processor's peripherals send as the edges it is made of. Between chips that take
    /// whole bytes nobody needs those.
    fn gpio_listen(&mut self, port: usize, pin: usize) {
        let p = &mut self.gpio.ports[port];
        let wanted = p.shared >> pin & 1 != 0 && p.mode(pin) == MODE_INPUT && p.signals[pin] == Signal::None;
        if let Some(pad) = p.pads[pin].filter(|_| (p.edges >> pin & 1 != 0) != wanted) {
            p.edges ^= 1 << pin;
            self.fabric.want_edges(pad, wanted);
        }
    }

    /// Put the pad's present state on its net. The caller must `pump` afterwards.
    pub(crate) fn gpio_apply(&mut self, port: usize, pin: usize) {
        let Some(pad) = self.gpio.ports[port].pads[pin] else { return };
        let alternate = match self.gpio.ports[port].signals[pin] {
            Signal::SpiSck(n) => self.spi[usize::from(n)].clock_level(),
            Signal::SpiMosi(n) => self.spi[usize::from(n)].data_level(),
            Signal::SpiNss(n) => self.spi[usize::from(n)].select_level(),
            Signal::UsartTx(n) => self.usart[usize::from(n)].idle_level(),
            Signal::Channel(t, c) => self.tim[usize::from(t)].pwm.output[usize::from(c)],
            Signal::Inverted(t, c) => self.tim[usize::from(t)].pwm.inverted[usize::from(c)],
            _ => Output::Off, // inputs, and I2C, which only ever pulls low during a byte
        };
        let drive = self.gpio.drive(port, pin, alternate);
        self.fabric.advance_to(self.clock.ns(self.now));
        match drive {
            Some((volts, ohms)) => self.fabric.drive(pad, volts, ohms),
            None => self.fabric.release(pad),
        }
    }

    /// Re-drive every pad that carries `signal`.
    pub(crate) fn gpio_apply_signal(&mut self, signal: Signal) {
        if self.gpio.routes[signal.index()] == NO_PAD {
            return;
        }
        for index in 0..PORTS * 16 {
            if self.gpio.ports[index >> 4].signals[index & 15] == signal {
                self.gpio_apply(index >> 4, index & 15);
            }
        }
    }

    /// The supply moved: pads driven high follow it.
    pub(crate) fn gpio_set_vdd(&mut self, mem: &mut Memory, vdd: f64) {
        if (vdd - self.gpio.vdd).abs() < 0.01 {
            return;
        }
        self.gpio.vdd = vdd;
        for index in 0..PORTS * 16 {
            self.gpio_apply(index >> 4, index & 15);
        }
        self.pump(mem);
    }

    /// A net changed level at one of our pads.
    pub(crate) fn gpio_level(&mut self, mem: &mut Memory, id: PinId, level: Level) {
        let Some((port, pin)) = self.gpio.locate(id) else {
            self.disturbed = true;
            return;
        };
        let high = match level {
            Level::High => true,
            Level::Low => false,
            Level::Floating => return,
        };
        let p = &mut self.gpio.ports[port];
        if (p.levels >> pin & 1 != 0) == high {
            return;
        }
        p.levels ^= 1 << pin;
        if self.gpio.ports[port].mode(pin) == MODE_ANALOG {
            return; // the Schmitt trigger is off, so nothing behind it sees the edge
        }
        self.exti_edge(port, pin, high);
        if let Signal::Channel(timer, channel) = self.gpio.signal_at(port, pin) {
            self.timer_input(mem, usize::from(timer), usize::from(channel), high);
        }
    }
}
