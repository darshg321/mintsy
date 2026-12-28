//! Analog to digital converter and analog comparator (chapters of the same names).
use crate::chip::Chip;
use crate::events::{NEVER, slot};
use crate::map::Kind;
use crate::soc::Soc;
use avr::Cycles;
use board::{Fabric, PartId, PinId};

const ADEN: u8 = 0x80;
const ADSC: u8 = 0x40;
const ADATE: u8 = 0x20;
pub(crate) const ADIF: u8 = 0x10;
const ACD: u8 = 0x80;
const ACBG: u8 = 0x40;
const ACO: u8 = 0x20;
pub(crate) const ACI: u8 = 0x10;
const ACIE: u8 = 0x08;
const ACIC: u8 = 0x04;

/// Typical internal voltages (DS40002061 table 29-11, DS40002211 table 31-5): bandgap, and the larger reference made of it.
const BANDGAP: f64 = 1.1;
const LARGE: f64 = 2.56;
/// The switch from AVCC or the internal reference to the pin AREF. "They will be shorted to the external voltage", says the datasheet;
/// how well is an estimate.
const SWITCH_OHMS: f64 = 50.0;
/// Input resistance of AREF, table "ADC Characteristics": 32k.
const AREF_OHMS: f64 = 32e3;
/// How often the comparator looks when its interrupt or the input capture waits for it.
const LOOK_NS: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Input {
    Pad(u8),
    /// Positive, negative, gain.
    Difference(u8, u8, f64),
    Bandgap,
    Ground,
    /// Millivolts at 25 C, on chips with a sensor.
    Temperature,
    Reserved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reference {
    Pin,
    Supply,
    Bandgap,
    Large,
    Reserved,
}

/// Which chapter "Input Channel Selections" and "Voltage Reference Selections" hold for the chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    /// ATmega48 to 328, and chips without a converter.
    Small,
    /// ATmega640 to 2561, and ATmega164 to 1284, which have the first half of the channels.
    Large,
    /// ATmega16U4, 32U4.
    Usb,
    /// ATtiny25, 45, 85.
    Tiny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Idle,
    /// Until the input is sampled, then until the result is there.
    Track,
    Convert,
}

#[derive(Debug)]
pub(crate) struct Adc {
    family: Family,
    /// ADCSRA, ADCSRB, ADMUX, ACSR.
    control: u16,
    trigger: u16,
    select: u16,
    compare: u16,
    source: Option<usize>,
    comparator: Option<usize>,
    pads: [Option<PinId>; 16],
    inputs: [Option<PinId>; 2],
    aref: Option<PinId>,
    avcc: Option<PinId>,
    step: Step,
    /// The prescaler runs since then.
    since: Cycles,
    /// Conversions since it was switched on.
    fresh: bool,
    sampled: u16,
    result: u16,
    /// ADCL was read and ADCH not yet: the result stays.
    locked: bool,
    driven: Option<(f64, f64)>,
    out: bool,
    noise: u64,
    pub celsius: f64,
}

impl Adc {
    pub fn new(chip: &Chip, fabric: &Fabric, part: PartId) -> Self {
        let sources = crate::map::sources(chip);
        let source = |names: &[&str]| {
            let number = chip.interrupt(names)?;
            sources.iter().position(|source| source.number == number)
        };
        let pin = |signal: &str| {
            let (letter, bit) = chip.pad(signal)?;
            fabric.pin_of(part, &format!("P{letter}{bit}"))
        };
        let family = match chip.name.as_str() {
            name if name.starts_with("ATtiny") => Family::Tiny,
            name if name.ends_with("U4") => Family::Usb,
            // five bits of MUX
            _ if chip.field(&["ADMUX"], "MUX").is_some_and(|(_, mask)| mask == 31) => Family::Large,
            _ => Family::Small,
        };
        Self {
            family,
            control: chip.address("ADCSRA"),
            trigger: chip.address("ADCSRB"),
            select: chip.address("ADMUX"),
            compare: chip.address("ACSR"),
            source: source(&["ADC"]),
            comparator: source(&["ANALOG_COMP", "ANA_COMP"]),
            // some packages have channels that are on no port
            pads: std::array::from_fn(|n| pin(&format!("ADC.ADC{n}")).or_else(|| fabric.pin_of(part, &format!("ADC{n}")))),
            inputs: [pin("AC.AIN0"), pin("AC.AIN1")],
            aref: fabric.pin_of(part, "AREF").or_else(|| pin("ADC.AREF")),
            avcc: fabric.pin_of(part, "AVCC").or_else(|| fabric.pin_of(part, "VCC")),
            step: Step::Idle,
            since: 0,
            fresh: true,
            sampled: 0,
            result: 0,
            locked: false,
            driven: None,
            out: false,
            noise: 0x9E37_79B9_7F4A_7C15,
            celsius: 25.0,
        }
    }
    /// Table "Input Channel Selections".
    fn input(&self, mux: u8) -> Input {
        match self.family {
            Family::Small => match mux {
                0..=7 => Input::Pad(mux),
                8 => Input::Temperature,
                14 => Input::Bandgap,
                15 => Input::Ground,
                _ => Input::Reserved,
            },
            Family::Large => {
                let (bank, low) = (mux >> 5 << 3, mux & 31);
                match low {
                    0..=7 => Input::Pad(bank + low),
                    8..=15 => {
                        let pair = bank + (low >> 2 & 1) * 2;
                        Input::Difference(pair + (low & 1), pair, if low & 2 == 0 { 10.0 } else { 200.0 })
                    }
                    16..=23 => Input::Difference(bank + low - 16, bank + 1, 1.0),
                    24..=29 => Input::Difference(bank + low - 24, bank + 2, 1.0),
                    30 if bank == 0 => Input::Bandgap,
                    31 if bank == 0 => Input::Ground,
                    _ => Input::Reserved,
                }
            }
            Family::Usb => match mux {
                0 | 1 | 4..=7 => Input::Pad(mux),
                9 => Input::Difference(1, 0, 10.0),
                11 => Input::Difference(1, 0, 200.0),
                16 | 20..=23 => Input::Difference(mux - 16, 1, 1.0),
                30 => Input::Bandgap,
                31 => Input::Ground,
                32..=37 => Input::Pad(mux - 24),
                38 => Input::Difference(1, 0, 40.0),
                39 => Input::Temperature,
                40..=47 => Input::Difference(4 + (mux & 3), mux >> 2 & 1, 10.0),
                48..=55 => Input::Difference(4 + (mux & 3), mux >> 2 & 1, 40.0),
                56..=63 => Input::Difference(4 + (mux & 3), mux >> 2 & 1, 200.0),
                _ => Input::Reserved,
            },
            Family::Tiny => match mux {
                0..=3 => Input::Pad(mux),
                4..=7 => Input::Difference(2, 2 + (mux >> 1 & 1), if mux & 1 == 0 { 1.0 } else { 20.0 }),
                8..=11 => Input::Difference(0, mux >> 1 & 1, if mux & 1 == 0 { 1.0 } else { 20.0 }),
                12 => Input::Bandgap,
                13 => Input::Ground,
                15 => Input::Temperature,
                _ => Input::Reserved,
            },
        }
    }
    fn reference(&self, select: u8) -> Reference {
        let refs = select >> 6;
        match (self.family, refs) {
            (Family::Tiny, 0) | (Family::Small | Family::Large | Family::Usb, 1) => Reference::Supply,
            (Family::Tiny, 1) | (Family::Small | Family::Large | Family::Usb, 0) => Reference::Pin,
            // REFS2 is bit 4 there
            (Family::Tiny, 2) => {
                if select & 0x10 != 0 {
                    Reference::Large
                } else {
                    Reference::Bandgap
                }
            }
            (Family::Tiny, _) if select & 0x10 != 0 => Reference::Large,
            (Family::Large, 2) | (Family::Small, 3) => Reference::Bandgap,
            (Family::Large | Family::Usb, 3) => Reference::Large,
            _ => Reference::Reserved,
        }
    }
    /// Millivolts of the temperature sensor: tables "Temperature vs. Sensor Output Voltage".
    fn sensor(&self) -> f64 {
        match self.family {
            // 242, 314 and 380 mV at -45, 25 and 85 C
            Family::Small => 0.314 + (self.celsius - 25.0) * if self.celsius < 25.0 { 0.072 / 70.0 } else { 0.066 / 60.0 },
            // 230, 300 and 370 LSB of 1.1 V / 1024 at -40, 25 and 85 C (Atmel-2586 table 17-2)
            Family::Tiny => (300.0 + (self.celsius - 25.0) * 70.0 / 62.5) * BANDGAP / 1024.0,
            // 242 to 380 mV like the small ones (Atmel-7766 has no table: one LSB of 2.56 V per degree)
            Family::Usb | Family::Large => (298.0 + self.celsius - 25.0) * LARGE / 1024.0,
        }
    }
    /// A bit of noise, up to one step either way, the same in every run.
    fn random(&mut self) -> f64 {
        let mut next = || {
            self.noise ^= self.noise << 13;
            self.noise ^= self.noise >> 7;
            self.noise ^= self.noise << 17;
            (self.noise >> 40) as f64 / f64::from(1 << 24)
        };
        f64::midpoint(next(), next()) - 0.5
    }
}

impl Soc {
    fn adc_on(&self) -> bool {
        self.adc.control != 0 && self.reg(self.adc.control) & ADEN != 0
    }
    /// Cycles of the CPU per cycle of the converter, table "ADC Prescaler Selections".
    fn adc_divider(&self) -> Cycles {
        1 << (self.reg(self.adc.control) & 7).max(1)
    }
    fn adc_mux(&self) -> u8 {
        let select = self.reg(self.adc.select);
        let high = self.chip.register("ADCSRB").map_or(0, |register| register.field("MUX5"));
        let low = select & if matches!(self.adc.family, Family::Small | Family::Tiny) { 15 } else { 31 };
        low | if high != 0 && self.reg(self.adc.trigger) & high != 0 { 32 } else { 0 }
    }
    fn volts(&self, pin: Option<PinId>) -> f64 {
        pin.and_then(|pin| self.fabric.volts(pin)).unwrap_or(0.0)
    }
    fn pad_volts(&self, channel: u8) -> f64 {
        self.volts(self.adc.pads[usize::from(channel & 15)])
    }
    fn reference_volts(&self) -> f64 {
        match self.adc.reference(self.reg(self.adc.select)) {
            Reference::Pin => self.volts(self.adc.aref),
            Reference::Supply | Reference::Reserved => self.volts(self.adc.avcc),
            Reference::Bandgap => BANDGAP,
            Reference::Large => LARGE,
        }
    }
    /// AVCC and the internal references are put on the pin AREF, where their capacitor is.
    fn adc_drive_reference(&mut self) {
        let drive = if !self.adc_on() || self.ports.floating || self.adc.family == Family::Tiny {
            None
        } else {
            match self.adc.reference(self.reg(self.adc.select)) {
                Reference::Pin => Some((0.0, AREF_OHMS)),
                Reference::Reserved => None,
                _ => Some((self.reference_volts(), SWITCH_OHMS)),
            }
        };
        let changed = match (drive, self.adc.driven) {
            (Some((new, ohms)), Some((old, before))) => (new - old).abs() > 0.01 || ohms != before,
            (new, old) => new.is_some() != old.is_some(),
        };
        let Some(pin) = self.adc.aref.filter(|_| changed) else { return };
        self.adc.driven = drive;
        self.fabric.advance_to(self.ns());
        match drive {
            Some((volts, ohms)) => self.fabric.drive(pin, volts, ohms),
            None => self.fabric.release(pin),
        }
        self.pump();
    }

    // ---- registers ---------------------------------------------------------------------------------------
    pub fn adc_control(&mut self, address: u16, value: u8) {
        let old = self.reg(address);
        let running = self.adc.step != Step::Idle;
        let flag = if value & ADIF != 0 { 0 } else { old & ADIF };
        self.set_reg(address, value & !(ADSC | ADIF) | flag | if running { ADSC } else { 0 });
        self.relist(address);
        if (old ^ value) & ADEN != 0 {
            (self.adc.fresh, self.adc.since) = (true, self.now);
            if value & ADEN == 0 {
                self.adc_stop();
            }
            self.adc_drive_reference();
        }
        self.adc_listen();
        if value & ADEN != 0 && value & ADSC != 0 && self.adc.step == Step::Idle {
            self.adc_start(false);
        }
    }
    pub fn adc_select(&mut self, address: u16, value: u8) {
        self.set_reg(address, value);
        self.adc_drive_reference();
        self.adc_listen();
    }
    fn adc_stop(&mut self) {
        self.adc.step = Step::Idle;
        self.events.set(slot::ADC, NEVER);
        if self.adc.control != 0 {
            self.set_reg(self.adc.control, self.reg(self.adc.control) & !ADSC);
        }
    }
    /// The result, as ADLAR wants it.
    pub fn adc_read(&mut self, address: u16) -> u8 {
        let high = self.kinds[usize::from(address)] == Kind::AdcHigh;
        let word = if self.reg(self.adc.select) & 0x20 != 0 { self.adc.result << 6 } else { self.adc.result };
        self.adc.locked = !high;
        word.to_le_bytes()[usize::from(high)]
    }

    // ---- conversions -------------------------------------------------------------------------------------
    /// Conversion time and the moment of sampling: table "ADC Conversion Time".
    fn adc_start(&mut self, triggered: bool) {
        let divider = self.adc_divider();
        let first = std::mem::take(&mut self.adc.fresh);
        // starts with the next edge of the converter's clock; a trigger resets the prescaler instead
        let start = if triggered { self.now } else { self.now + divider - (self.now - self.adc.since) % divider };
        let halves = if first {
            27
        } else if triggered {
            4
        } else {
            3
        };
        self.adc.step = Step::Track;
        self.set_reg(self.adc.control, self.reg(self.adc.control) | ADSC);
        self.events.set(slot::ADC, start + halves * divider / 2);
    }
    pub fn adc_event(&mut self) {
        match self.adc.step {
            Step::Idle => {}
            Step::Track => {
                self.adc.sampled = self.adc_sample();
                self.adc.step = Step::Convert;
                // 13 cycles of which 1.5 are over; 25 after 13.5 the first time
                self.events.set(slot::ADC, self.now + 23 * self.adc_divider() / 2);
            }
            Step::Convert => {
                if !self.adc.locked {
                    self.adc.result = self.adc.sampled;
                }
                self.adc.step = Step::Idle;
                let free_running = self.reg(self.adc.control) & ADATE != 0 && self.adc_trigger_select() == 0;
                if free_running {
                    self.adc.step = Step::Track;
                    self.events.set(slot::ADC, self.now + 3 * self.adc_divider() / 2);
                } else {
                    self.set_reg(self.adc.control, self.reg(self.adc.control) & !ADSC);
                }
                self.raise(self.adc.source);
            }
        }
    }
    fn adc_sample(&mut self) -> u16 {
        let reference = self.reference_volts();
        let noise = self.adc.random();
        let input = self.adc.input(self.adc_mux());
        if let Input::Difference(plus, minus, gain) = input {
            let volts = (self.pad_volts(plus) - self.pad_volts(minus)) * gain;
            // two's complement of ten bits, GAIN 512 / VREF; the ATtiny is unipolar unless BIN is set
            let unipolar = self.adc.family == Family::Tiny && self.reg(self.adc.trigger) & 0x80 == 0;
            let steps = if unipolar { 1024.0 } else { 512.0 };
            let code = (volts / reference.max(0.01) * steps + noise).floor();
            let code = if unipolar { code.clamp(0.0, 1023.0) } else { code.clamp(-512.0, 511.0) };
            return code as i16 as u16 & 0x3FF;
        }
        let volts = match input {
            Input::Pad(channel) => self.pad_volts(channel),
            Input::Bandgap => BANDGAP,
            Input::Temperature => self.adc.sensor(),
            _ => 0.0,
        };
        (volts / reference.max(0.01) * 1024.0 + noise).clamp(0.0, 1023.0) as u16
    }
    /// Entering ADC noise reduction starts a conversion.
    pub fn adc_quiet(&mut self) {
        if self.adc_on() && self.adc.step == Step::Idle {
            self.adc_start(false);
        }
    }

    // ---- triggers ----------------------------------------------------------------------------------------
    fn adc_trigger_select(&self) -> u8 {
        self.reg(self.adc.trigger) & if self.adc.family == Family::Usb { 15 } else { 7 }
    }
    /// Flag that starts a conversion: table "ADC Auto Trigger Source Selections".
    fn adc_trigger_flag(&self) -> Option<(u16, u8)> {
        if self.reg(self.adc.control) & (ADEN | ADATE) != ADEN | ADATE {
            return None;
        }
        let interrupts: &[&str] = match self.adc_trigger_select() {
            1 => &["ANALOG_COMP", "ANA_COMP"],
            2 => &["INT0"],
            3 => &["TIMER0_COMPA"],
            4 => &["TIMER0_OVF"],
            5 if self.adc.family == Family::Tiny => &["TIMER0_COMPB"],
            6 if self.adc.family == Family::Tiny => &["PCINT0"],
            5 => &["TIMER1_COMPB"],
            6 => &["TIMER1_OVF"],
            7 => &["TIMER1_CAPT"],
            _ => return None,
        };
        let number = self.chip.interrupt(interrupts);
        self.source(number).map(|source| self.flag_of(source))
    }
    /// Tells the timers whether one of their flags starts conversions.
    fn adc_listen(&mut self) {
        let flag = self.adc_trigger_flag();
        if self.timers.list.iter().any(|timer| timer.triggers != flag) {
            self.timers.list.iter_mut().for_each(|timer| timer.triggers = flag);
            self.timers_schedule();
        }
    }
    /// This flag has just been set.
    pub fn adc_trigger(&mut self, flag: (u16, u8)) {
        if self.adc.control != 0 && self.adc.step == Step::Idle && self.adc_trigger_flag() == Some(flag) {
            self.adc_start(true);
        }
    }

    // ---- comparator --------------------------------------------------------------------------------------
    fn comparator_out(&self) -> bool {
        let control = self.reg(self.adc.compare);
        let plus = if control & ACBG != 0 { BANDGAP } else { self.volts(self.adc.inputs[0]) };
        let multiplexed = self.reg(self.adc.trigger) & 0x40 != 0 && !self.adc_on();
        let minus = match self.adc.input(self.adc_mux()) {
            Input::Pad(channel) if multiplexed => self.pad_volts(channel),
            _ => self.volts(self.adc.inputs[1]),
        };
        control & ACD == 0 && plus > minus
    }
    pub fn comparator_status(&mut self) -> u8 {
        let out = self.comparator_out();
        self.reg(self.adc.compare) & !ACO | u8::from(out) * ACO
    }
    pub fn comparator_write(&mut self, address: u16, value: u8) {
        let flag = if value & ACI != 0 { 0 } else { self.reg(address) & ACI };
        self.set_reg(address, value & !(ACI | ACO) | flag);
        self.relist(address);
        self.adc.out = self.comparator_out();
        self.comparator_schedule();
    }
    fn comparator_schedule(&mut self) {
        let control = self.reg(self.adc.compare);
        let waited_for = control & ACD == 0 && control & (ACIE | ACIC) != 0;
        self.events.set(slot::COMPARATOR, if waited_for { self.clock.after(self.now, LOOK_NS) } else { NEVER });
    }
    pub fn comparator_event(&mut self) {
        let out = self.comparator_out();
        if out != self.adc.out {
            self.adc.out = out;
            let control = self.reg(self.adc.compare);
            // toggle, falling, rising
            if matches!((control & 3, out), (0, _) | (2, false) | (3, true)) {
                self.raise(self.adc.comparator);
            }
            if control & ACIC != 0 {
                self.timer_capture(1, out);
            }
        }
        self.comparator_schedule();
    }
    pub fn adc_reset(&mut self) {
        self.adc_stop();
        (self.adc.locked, self.adc.result, self.adc.fresh) = (false, 0, true);
        self.adc_drive_reference();
        self.adc_listen();
    }
}
