//! ICM-45605 and ICM-45686 gyro and accelerometer. Section and table numbers refer to `InvenSense` DS-000576 revision 1.0
//! (ICM-45605). The ICM-45686 has the same registers and two wider ranges.
//!
//! The motion functions of the chip run on a small processor inside it (eDMP). That program is not simulated: its memory
//! can be written and read, and switching a function on is reported.
use board::{Figures, Kind, Model, Ns, Part, PartSpec, Setting, Severity};
use kit::bus::I2C;
use kit::bus::shell::{self, Device, Framing, Io, REGISTERS};
use kit::bus::{Line, number_in, unknown, vector};
use kit::fifo::{Fifo, Layout, Packet, Stored};
use kit::noise::{Noise, noise_factor};
use serde_json::{Value, json};

// Bank 0, section 16.1
const ACCEL_DATA: usize = 0x00;
const LAST_DATA: usize = 0x0D;
const PWR_MGMT0: usize = 0x10;
const FIFO_COUNT: usize = 0x12;
const FIFO_DATA: usize = 0x14;
/// `INT1_CONFIG0`; its status follows three registers later, and INT2 has the same block at 0x56.
const INT_BLOCKS: [usize; 2] = [0x16, 0x56];
const ACCEL_CONFIG0: usize = 0x1B;
const GYRO_CONFIG0: usize = 0x1C;
const FIFO_CONFIG0: usize = 0x1D;
const FIFO_CONFIG1: usize = 0x1E;
const FIFO_CONFIG2: usize = 0x20;
const FIFO_CONFIG3: usize = 0x21;
const FIFO_CONFIG4: usize = 0x22;
const TMST_WOM_CONFIG: usize = 0x23;
const ODR_DECIMATE: usize = 0x28;
const EDMP_APEX_EN0: usize = 0x29;
const EDMP_APEX_EN1: usize = 0x2A;
const INTF_CONFIG1_OVRD: usize = 0x2D;
const WHO_AM_I: usize = 0x72;
const IREG_ADDR_HIGH: usize = 0x7C;
const IREG_ADDR_LOW: usize = 0x7D;
const IREG_DATA: usize = 0x7E;
const REG_MISC2: usize = 0x7F;

// Indirect registers with their base addresses, 14.4 and 16.4 to 16.6
const I2CM_CONTROL: u16 = 0xA216;
const SMC_CONTROL_0: u16 = 0xA258;
const SREG_CTRL: u16 = 0xA267;
const INT_PULSE_ON: u16 = 0xA269;
const WOM_THRESHOLD: u16 = 0xA27E;
const SELFTEST: u16 = 0xA290;
const GYRO_OFFSETS: [u16; 3] = [0xA42A, 0xA438, 0xA446];
const GYRO_BANDWIDTH: u16 = 0xA4AC;
const ACCEL_OFFSETS: [u16; 3] = [0xA518, 0xA520, 0xA528];
const ACCEL_BANDWIDTH: u16 = 0xA583;
const SRAM_BYTES: usize = 0x2400;

// INT1_STATUS0 and INT1_STATUS1 as one word (17.24, 17.25)
const FIFO_FULL: u16 = 0x0001;
const FIFO_THRESHOLD: u16 = 0x0002;
const DATA_READY: u16 = 0x0004;
const RESET_DONE: u16 = 0x0080;
const WAKE_ON_MOTION: [u16; 3] = [0x0200, 0x0400, 0x0800];

const INVALID: i16 = i16::MIN;

const SAMPLE: u32 = 0;
const PULSE_END: u32 = 1; // and 2 for INT2

/// 14.3: time between two indirect accesses.
const IREG_GAP: Ns = 4_000;

/// Gyro or accelerometer.
#[derive(Clone, Copy, Default)]
struct Sensor {
    on: bool,
    period: Ns,
    next: Ns,
    /// Results since it was switched on, for the FIFO decimation.
    count: u64,
    changed: bool,
}

/// Bits 0 to 3 of `ACCEL_CONFIG0` and `GYRO_CONFIG0`: 6.4 kHz and halves of it.
fn odr_period(code: u8) -> Option<Ns> {
    (code >= 3).then(|| 156_250 << (code - 3))
}

struct Interrupt {
    line: Line,
    active: bool,
}

struct Icm456xx {
    chip_id: u8,
    /// Range code 0 exists (32 g and 4000 dps).
    wide: bool,
    gyro_start: Ns,
    accel_start: Ns,
    /// Noise densities per root hertz, in the widest range that the entry names and in the others.
    gyro_noise: f64,
    accel_noise: f64,

    bank: [u8; 128],
    sram: Vec<u8>,
    /// The banks at 0xA000 to 0xA5FF.
    indirect: [[u8; 256]; 6],
    /// Value fetched for `IREG_DATA`, and until when the last access runs.
    fetched: u8,
    ireg_busy_until: Ns,
    address_written: bool,

    gyro_dps: [f64; 3],
    accel_g: [f64; 3],
    temperature_c: f64,
    noise: Noise,
    noise_factor: f64,

    /// Accelerometer, gyro.
    sensors: [Sensor; 2],
    origin: Ns,
    raw: [i16; 7],
    /// The same sample in the 20 bits of high-resolution packets.
    fine: [i32; 6],
    live: [u8; 14],
    fresh: bool,
    samples: u64,
    motion_reference: Option<[f64; 3]>,

    interrupts: [Interrupt; 2],
    fifo: Fifo,
}

pub fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let figures = Figures::new(&spec.params);
    let interrupt = || Interrupt { line: Line::default(), active: false };
    let device = Icm456xx {
        chip_id: figures.number("chip_id") as u8,
        wide: figures.value("wide_ranges").and_then(Value::as_bool).unwrap_or(false),
        gyro_start: figures.micros("gyro_start_us"),
        accel_start: figures.micros("accel_start_us"),
        gyro_noise: figures.number("gyro_noise_dps"),
        accel_noise: figures.number("accel_noise_g"),
        bank: [0; 128],
        sram: vec![0; SRAM_BYTES],
        indirect: [[0; 256]; 6],
        fetched: 0,
        ireg_busy_until: 0,
        address_written: false,
        gyro_dps: [0.0; 3],
        accel_g: [0.0, 0.0, 1.0], // 4.8: lying flat reads +1 g on Z
        temperature_c: 25.0,
        noise: Noise::new(&spec.reference),
        noise_factor: noise_factor(spec.params.get("noise")),
        sensors: [Sensor::default(); 2],
        origin: 0,
        raw: [0; 7],
        fine: [0; 6],
        live: [0; 14],
        fresh: false,
        samples: 0,
        motion_reference: None,
        interrupts: [interrupt(), interrupt()],
        fifo: Fifo::new(2048, 0, 0x7F), // 17.20: the data port rests at 0x7F
    };
    shell::part(spec, &ICM456XX, device)
}

impl Icm456xx {
    // ---- indirect registers (chapter 14) ------------------------------------------------------------------
    fn indirect_cell(&mut self, address: u16) -> Option<&mut u8> {
        match address {
            0xA000..=0xA5FF => Some(&mut self.indirect[usize::from(address >> 8) - 0xA0][usize::from(address & 0xFF)]),
            _ => self.sram.get_mut(usize::from(address)),
        }
    }
    fn indirect(&self, address: u16) -> u8 {
        self.indirect[usize::from(address >> 8) - 0xA0][usize::from(address & 0xFF)]
    }
    fn indirect_address(&self) -> u16 {
        u16::from_be_bytes([self.bank[IREG_ADDR_HIGH], self.bank[IREG_ADDR_LOW]])
    }
    fn next_indirect(&mut self) {
        let [high, low] = self.indirect_address().wrapping_add(1).to_be_bytes();
        (self.bank[IREG_ADDR_HIGH], self.bank[IREG_ADDR_LOW]) = (high, low);
    }
    /// True if the chip was still busy with the access before.
    fn access_indirect(&mut self, io: &mut Io) -> bool {
        let busy = io.now() < self.ireg_busy_until;
        if busy {
            io.warn(Kind::Signal, |name| {
                format!("{name}: two accesses to indirect registers need 4 us between them; this one got lost")
            });
        } else {
            self.ireg_busy_until = io.now() + IREG_GAP;
        }
        busy
    }
    fn fetch(&mut self, io: &mut Io) {
        if !self.access_indirect(io) {
            let address = self.indirect_address();
            self.fetched = self.indirect_cell(address).map_or(0, |cell| *cell);
        }
    }
    fn write_indirect(&mut self, io: &mut Io, value: u8) {
        if self.access_indirect(io) {
            return;
        }
        let address = self.indirect_address();
        if let Some(cell) = self.indirect_cell(address) {
            *cell = value;
        }
        self.next_indirect();
        match address {
            I2CM_CONTROL if value & 1 != 0 => Self::leaves_out(io, "the I2C master for external sensors"),
            SELFTEST if value & 0x3F != 0 => Self::leaves_out(io, "the self-test"),
            _ => {}
        }
    }

    fn leaves_out(io: &mut Io, feature: &'static str) {
        let name = io.reference();
        io.report(Severity::Info, Kind::Library, &[&name, feature], || {
            format!("the firmware uses {feature} of {name}, which this simulator leaves out")
        });
    }

    fn big_endian(&self) -> bool {
        self.indirect(SREG_CTRL) & 2 != 0
    }

    // ---- sampling -----------------------------------------------------------------------------------------
    /// The mode or a rate changed: start, stop or re-time the sensors.
    fn configure(&mut self, io: &mut Io) {
        let now = io.now();
        let power = self.bank[PWR_MGMT0];
        let wanted = [
            (power & 3 >= 2, power & 3 == 2, self.bank[ACCEL_CONFIG0] & 0x0F, self.accel_start),
            (power >> 2 & 3 >= 2, power >> 2 & 3 == 2, self.bank[GYRO_CONFIG0] & 0x0F, self.gyro_start),
        ];
        if self.sensors.iter().all(|sensor| !sensor.on) {
            self.origin = now;
        }
        for (sensor, (on, low_power, rate, start)) in self.sensors.iter_mut().zip(wanted) {
            let period = odr_period(rate);
            // 17.26: 6.4 kHz to 800 Hz need the low-noise mode, 6.25 Hz and less the low-power mode
            let fits = if low_power { rate >= 7 } else { (3..=12).contains(&rate) };
            if on && !fits {
                io.warn(Kind::Signal, |name| {
                    format!("{name}: the output rate with code {rate} does not exist in the power mode that is set")
                });
            }
            let period = period.unwrap_or(156_250);
            if !on {
                sensor.on = false;
            } else if !sensor.on || sensor.period != period {
                let earliest = if sensor.on { now + 1 } else { now + start };
                let next = self.origin + (earliest - self.origin).div_ceil(period) * period;
                *sensor = Sensor { on, period, next, count: 0, changed: sensor.on };
            }
        }
        io.cancel(SAMPLE);
        self.schedule(io);
    }

    fn schedule(&self, io: &mut Io) {
        if let Some(next) = self.sensors.iter().filter(|sensor| sensor.on).map(|sensor| sensor.next).min() {
            let now = io.now();
            io.after(next.saturating_sub(now), SAMPLE);
        }
    }

    /// LSB per g and per dps. Code 0 is 32 g and 4000 dps, each further one half of that.
    fn scales(&self) -> [f64; 2] {
        let accel = 1024.0 * f64::from(1_u32 << (self.bank[ACCEL_CONFIG0] >> 4 & 7).min(4));
        let gyro = 32768.0 / 4000.0 * f64::from(1_u32 << (self.bank[GYRO_CONFIG0] >> 4).min(8));
        [accel, gyro]
    }

    /// 21.1 and 22.1: 14 bits signed, up to 1 g and 62.5 dps.
    fn offset(&self, address: u16, span: f64) -> f64 {
        let word = u16::from_le_bytes([self.indirect(address), self.indirect(address + 1)]);
        f64::from((word << 2) as i16 >> 2) / 8192.0 * span
    }

    /// Accelerometer and gyro as the chip feels them now, with offsets and noise.
    fn measure(&mut self) -> [f64; 6] {
        // 21.9 and 22.9: bypass, or a fraction of the output rate
        let bandwidth = |sensor: &Sensor, code: u8| {
            let share = if code == 0 { 2.0 } else { f64::from(2_u32 << code.min(6)) };
            (1e9 / sensor.period.max(1) as f64 / share).sqrt()
        };
        let accel_noise = self.accel_noise * bandwidth(&self.sensors[0], self.indirect(ACCEL_BANDWIDTH) & 7);
        let gyro_noise = self.gyro_noise * bandwidth(&self.sensors[1], self.indirect(GYRO_BANDWIDTH) & 7);
        std::array::from_fn(|n| {
            let axis = n % 3;
            let (value, offset, sigma) = if n < 3 {
                (self.accel_g[axis], self.offset(ACCEL_OFFSETS[axis], 1.0), accel_noise)
            } else {
                (self.gyro_dps[axis], self.offset(GYRO_OFFSETS[axis], 62.5), gyro_noise)
            };
            let noise = if self.noise_factor > 0.0 { self.noise.gauss() * sigma * self.noise_factor } else { 0.0 };
            value + offset + noise
        })
    }

    fn sample(&mut self, io: &mut Io) {
        let now = io.now();
        let due = self.sensors.map(|sensor| sensor.on && sensor.next <= now);
        let values = self.measure();
        let [accel_lsb, gyro_lsb] = self.scales();
        let word = |value: f64| value.round().clamp(-32767.0, 32767.0) as i16;
        for (n, value) in values.into_iter().enumerate().filter(|(n, _)| due[n / 3]) {
            self.raw[n] = word(value * if n < 3 { accel_lsb } else { gyro_lsb });
            // chapter 6: always 32 g in 19 bits and 4000 dps in 20 bits
            self.fine[n] = if n < 3 {
                (value.clamp(-32.0, 31.99) * 8192.0).round() as i32 * 2
            } else {
                (value.clamp(-4000.0, 3999.9) * 131.072).round() as i32
            };
        }
        if self.indirect(SMC_CONTROL_0) & 0x08 == 0 {
            self.raw[6] = word((self.temperature_c - 25.0) * 128.0);
        }
        let big = self.big_endian();
        for (bytes, value) in self.live.as_chunks_mut::<2>().0.iter_mut().zip(self.raw) {
            *bytes = if big { value.to_be_bytes() } else { value.to_le_bytes() };
        }
        self.fresh = true;
        self.samples += 1;

        let events = DATA_READY | self.store(now, due) | if due[0] { self.wake_on_motion() } else { 0 };
        for (sensor, due) in self.sensors.iter_mut().zip(due) {
            if due {
                sensor.next += sensor.period;
                sensor.count += 1;
            }
        }
        self.schedule(io);
        self.raise(io, events);
    }

    /// 17.34: each axis against its threshold, 1/256 g per step.
    fn wake_on_motion(&mut self) -> u16 {
        let config = self.bank[TMST_WOM_CONFIG];
        if config & 0x10 == 0 {
            self.motion_reference = None;
            return 0;
        }
        let reference = *self.motion_reference.get_or_insert(self.accel_g);
        if config & 0x08 != 0 {
            self.motion_reference = Some(self.accel_g);
        }
        let over = |axis: usize| {
            let threshold = f64::from(self.indirect(WOM_THRESHOLD + axis as u16)) / 256.0;
            (self.accel_g[axis] - reference[axis]).abs() > threshold
        };
        let events = (0..3).filter(|axis| over(*axis)).fold(0, |events, axis| events | WAKE_ON_MOTION[axis]);
        if config & 0x04 != 0 { events } else { 0 }
    }

    // ---- FIFO (chapter 6) ---------------------------------------------------------------------------------
    fn layout(&self) -> Option<Layout> {
        let config = self.bank[FIFO_CONFIG3];
        let stamped = self.bank[FIFO_CONFIG4] & 2 != 0;
        Layout::of_sensors([config & 2 != 0, config & 4 != 0], config & 8 != 0, stamped)
    }

    /// Store a packet if one is due. Returns the interrupts it causes.
    fn store(&mut self, now: Ns, due: [bool; 2]) -> u16 {
        let mode = self.bank[FIFO_CONFIG0] >> 6;
        let decimate = self.bank[ODR_DECIMATE];
        let wanted = |n: usize| due[n] && self.sensors[n].count.is_multiple_of(1 << (decimate >> (4 * n) & 0x0F).min(12));
        let wanted = [wanted(0), wanted(1)];
        let Some(layout) = self.layout() else { return 0 };
        let used = [layout.accel, layout.gyro];
        if !matches!(mode, 1 | 2) || self.bank[FIFO_CONFIG3] & 1 == 0 || !(0..2).any(|n| used[n] && wanted[n]) {
            return 0;
        }
        let axes = std::array::from_fn(|n| match (wanted[n / 3], layout.fine) {
            (false, true) => i32::from(INVALID) * 16,
            (false, false) => i32::from(INVALID),
            (true, true) => self.fine[n],
            (true, false) => i32::from(self.raw[n]),
        });
        let lsb = if layout.fine { 128.0 } else { 2.0 };
        let temperature = ((self.temperature_c - 25.0) * lsb).round() as i32;
        let stamped = self.bank[FIFO_CONFIG4] & 2 != 0 && self.indirect(SMC_CONTROL_0) & 1 != 0;
        let config = self.bank[TMST_WOM_CONFIG];
        let time =
            if config & 0x40 != 0 { self.sensors.iter().filter(|s| s.on).map(|s| s.period).min().unwrap_or(0) } else { now };
        let ticks = time / if config & 0x20 != 0 { 16_000 } else { 1_000 };
        let packet = Packet { axes, temperature, timestamp: if stamped { ticks as u16 } else { 0 } };
        let changed = [self.sensors[0].changed && used[0], self.sensors[1].changed && used[1]];
        let stored = self.fifo.push(&packet, layout.with_flags(changed), self.big_endian(), mode == 2);
        self.sensors.iter_mut().for_each(|sensor| sensor.changed = false);
        if matches!(stored, Stored::Refused) {
            return FIFO_FULL;
        }
        let count = self.packets(layout);
        let watermark = usize::from(u16::from_le_bytes([self.bank[FIFO_CONFIG1], self.bank[FIFO_CONFIG1 + 1]]));
        let or_more = self.bank[FIFO_CONFIG2] & 8 != 0;
        let reached = watermark > 0 && (count == watermark || (or_more && count > watermark));
        let full = self.fifo.is_full(layout);
        (if reached { FIFO_THRESHOLD } else { 0 }) | (if full { FIFO_FULL } else { 0 })
    }
    fn packets(&self, layout: Layout) -> usize {
        self.fifo.len() / layout.size
    }

    // ---- interrupts (chapter 7) ---------------------------------------------------------------------------
    /// 17.21: a status bit only appears if it is enabled for its pin.
    fn raise(&mut self, io: &mut Io, events: u16) {
        for (index, block) in INT_BLOCKS.into_iter().enumerate() {
            let enabled = u16::from_le_bytes([self.bank[block], self.bank[block + 1]]);
            let [low, high] = (events & enabled).to_le_bytes();
            if low == 0 && high == 0 {
                continue;
            }
            self.bank[block + 3] |= low;
            self.bank[block + 4] |= high;
            if std::mem::replace(&mut self.interrupts[index].active, true) {
                continue;
            }
            self.show(io, index);
            if self.bank[block + 2] & 2 == 0 {
                let short = self.indirect(INT_PULSE_ON + index as u16) & 7 != 0;
                io.after(if short { 8_000 } else { 100_000 }, PULSE_END + index as u32);
            }
        }
    }
    fn show(&self, io: &mut Io, index: usize) {
        let Interrupt { line, active } = self.interrupts[index];
        let config = self.bank[INT_BLOCKS[index] + 2];
        line.show(io, active == (config & 1 != 0), config & 4 == 0);
    }
    fn release(&mut self, io: &mut Io, index: usize) {
        self.interrupts[index].active = false;
        self.show(io, index);
    }

    fn defaults(&mut self) {
        self.bank = [0; 128];
        // reset values of chapter 17
        for (register, value) in [
            (0x16, 0x80),
            (0x18, 0x04),
            (ACCEL_CONFIG0, 0x06),
            (GYRO_CONFIG0, 0x06),
            (FIFO_CONFIG2, 0x20),
            (0x27, 0x01), // DMP_EXT_SEN_ODR_CFG
            (0x2C, 0x9A),
            (INTF_CONFIG1_OVRD, 0x0C),
            (0x2F, 0x09), // IOC_PAD_SCENARIO, then DRIVE_CONFIG0 to 2
            (0x32, 0x6C),
            (0x33, 0x36),
            (0x34, 0x06),
            (0x56, 0x80),
            (0x58, 0x04),
            (WHO_AM_I, self.chip_id),
            (IREG_ADDR_HIGH, 0xAF),
            (IREG_ADDR_LOW, 0x06),
            (REG_MISC2, 0x01),
        ] {
            self.bank[register] = value;
        }
        // chapters 19 to 22
        self.indirect = [[0; 256]; 6];
        for (address, value) in [
            (0xA039, 0x33), // the pull resistors of the pads
            (0xA03A, 0xD9),
            (0xA03B, 0xB6),
            (0xA03C, 0x6D),
            (0xA03D, 0xBB),
            (0xA03E, 0x06),
            (0xA21A, 0x0F),
            (SMC_CONTROL_0, 0x60),
            (0xA259, 0x04),
            (0xA268, 0x23),
            (0xA271, 0x3F), // no status bit wakes the eDMP
            (0xA272, 0x3F),
            (0xA273, 0x3F),
            (INT_PULSE_ON, 1),
            (INT_PULSE_ON + 1, 1),
            (INT_PULSE_ON + 2, 1),
            (INT_PULSE_ON + 3, 1),
            (0xA297, 0x02), // the eDMP is idle
            (0xA4A6, 0x1B),
            (0xA4AA, 0x0A),
            (GYRO_BANDWIDTH, 0x80),
            (0xA57B, 0x14),
            (0xA581, 0x02),
        ] {
            self.indirect[usize::from(address >> 8) - 0xA0][usize::from(address & 0xFF)] = value;
        }
        if self.wide {
            // only in the ICM-45686, with its second host interface (DS-000489)
            (self.bank[0x26], self.bank[0x2E]) = (0x03, 0x02);
            (self.indirect[4][0xA8], self.indirect[4][0xAB], self.indirect[5][0x84]) = (0x02, 0x09, 0x03);
        }
        self.fetched = 0x02;
    }
}

impl Device for Icm456xx {
    const ADDRESS_PINS: &'static [&'static str] = &["SDO"];
    const SPI_MODES: &'static [u8] = &[0, 3];
    const ANALOG_PINS: &'static [&'static str] = &["RESV"];
    const FRAMING: Option<Framing> = Some(REGISTERS);

    fn attach(&mut self, io: &mut Io) {
        self.interrupts[0].line = Line::find(io, "INT1");
        self.interrupts[1].line = Line::find(io, "INT2");
    }

    fn reset(&mut self, io: &mut Io) {
        for token in [SAMPLE, PULSE_END, PULSE_END + 1] {
            io.cancel(token);
        }
        self.defaults();
        self.sensors = [Sensor::default(); 2];
        (self.raw, self.fine, self.live, self.fresh) = ([0; 7], [0; 6], [0; 14], false);
        (self.ireg_busy_until, self.address_written, self.motion_reference) = (0, false, None);
        self.fifo.resize(2048);
        for index in 0..2 {
            self.interrupts[index].active = false;
            self.show(io, index);
        }
    }
    fn ready(&mut self, io: &mut Io) {
        self.raise(io, RESET_DONE);
    }

    fn next(&self, address: u16) -> u16 {
        if usize::from(address) == FIFO_DATA { address } else { (address + 1) & 0x7F }
    }
    fn latch(&mut self, _io: &mut Io, _address: u16) {
        if std::mem::take(&mut self.fresh) {
            self.bank[ACCEL_DATA..=LAST_DATA].copy_from_slice(&self.live);
        }
        let count = self.layout().map_or(0, |layout| self.packets(layout)) as u16;
        let bytes = if self.big_endian() { count.to_be_bytes() } else { count.to_le_bytes() };
        self.bank[FIFO_COUNT..FIFO_COUNT + 2].copy_from_slice(&bytes);
    }
    fn peek(&self, address: u16) -> u8 {
        match usize::from(address & 0x7F) {
            FIFO_DATA => self.fifo.peek(),
            IREG_DATA => self.fetched,
            register => self.bank[register],
        }
    }

    fn taken(&mut self, io: &mut Io, address: u16) {
        let address = usize::from(address & 0x7F);
        match address {
            FIFO_DATA => {
                self.fifo.read();
            }
            // 14.5: reading fetches the next one
            IREG_DATA => {
                self.next_indirect();
                self.fetch(io);
            }
            _ => {}
        }
        for (index, block) in INT_BLOCKS.into_iter().enumerate() {
            if address == block + 3 || address == block + 4 {
                self.bank[address] = 0;
                let latched = self.bank[block + 2] & 2 != 0;
                if latched && self.bank[block + 3] == 0 && self.bank[block + 4] == 0 {
                    self.release(io, index);
                }
            }
        }
    }

    fn poke(&mut self, io: &mut Io, address: u16, value: u8) -> bool {
        let register = usize::from(address & 0x7F);
        match register {
            ACCEL_DATA..=0x0F | FIFO_COUNT..=FIFO_DATA | 0x19 | 0x1A | 0x3B | 0x3C | 0x59 | 0x5A | WHO_AM_I => {}
            IREG_ADDR_HIGH | IREG_ADDR_LOW => {
                self.bank[register] = value;
                self.address_written = true;
            }
            IREG_DATA => {
                self.address_written = false; // 14.4: a write in the same burst needs no fetch
                self.write_indirect(io, value);
            }
            REG_MISC2 => {
                if value & 2 != 0 {
                    let time = io.start_up();
                    self.reset(io);
                    io.restart(time);
                }
            }
            _ => {
                self.bank[register] = value;
                self.apply(io, register, value);
            }
        }
        true
    }

    /// 14.5: the end of the transfer that set the address fetches the value.
    fn end(&mut self, io: &mut Io) {
        if std::mem::take(&mut self.address_written) {
            self.fetch(io);
        }
    }

    fn timer(&mut self, io: &mut Io, token: u32) {
        match token {
            SAMPLE => self.sample(io),
            _ => self.release(io, (token - PULSE_END) as usize & 1),
        }
    }

    fn drawing(&self) -> [(&'static str, f64); 2] {
        let mode = match self.sensors.map(|sensor| sensor.on) {
            [true, true] => "six_axes",
            [true, false] => "accel",
            [false, true] => "gyro",
            [false, false] => "sleep",
        };
        [(mode, 1.0), ("", 0.0)]
    }
    fn describe(&self) -> Value {
        let rate = |sensor: &Sensor| if sensor.on { 1e9 / sensor.period as f64 } else { 0.0 };
        let [accel_lsb, gyro_lsb] = self.scales();
        json!({
            "gyro_dps": self.gyro_dps,
            "accel_g": self.accel_g,
            "temperature_c": self.temperature_c,
            "noise": self.noise_factor,
            "accel_odr_hz": rate(&self.sensors[0]),
            "gyro_odr_hz": rate(&self.sensors[1]),
            "accel_range_g": (32768.0 / accel_lsb).round(),
            "gyro_range_dps": 32768.0 / gyro_lsb,
            "raw": { "accel": self.raw[..3], "gyro": self.raw[3..6], "temperature": self.raw[6] },
            "samples": self.samples,
            "fifo_bytes": self.fifo.len(),
        })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![
            Setting::vector("gyro_dps", "Rotation", 2000.0, 1.0, "°/s"),
            Setting::vector("accel_g", "Acceleration", 4.0, 0.01, "g"),
            Setting::number("temperature_c", "Temperature", [-40.0, 85.0], 0.1, "°C"),
        ]
    }
    fn set(&mut self, _io: &mut Io, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "gyro_dps" => self.gyro_dps = vector(key, value)?,
            "accel_g" => self.accel_g = vector(key, value)?,
            "temperature_c" => self.temperature_c = number_in(key, value, -100.0, 200.0)?,
            "noise" => self.noise_factor = noise_factor(Some(value)),
            _ => return unknown(key),
        }
        Ok(())
    }
}

impl Icm456xx {
    /// Consequences of a register of bank 0.
    fn apply(&mut self, io: &mut Io, register: usize, value: u8) {
        match register {
            PWR_MGMT0 | ACCEL_CONFIG0 | GYRO_CONFIG0 => {
                let reserved = |code: u8, last: u8| code > last || (code == 0 && !self.wide);
                let power = self.bank[PWR_MGMT0];
                let accel = power & 3 >= 2 && reserved(self.bank[ACCEL_CONFIG0] >> 4 & 7, 4);
                let gyro = power >> 2 & 3 >= 2 && reserved(self.bank[GYRO_CONFIG0] >> 4, 8);
                if register == PWR_MGMT0 && (accel || gyro) {
                    let which = if accel { "accelerometer" } else { "gyro" };
                    io.warn(Kind::Signal, |name| {
                        format!("{name}: the {which} is switched on with a range code that does not exist")
                    });
                }
                self.configure(io);
            }
            _ if register == INT_BLOCKS[0] + 2 => self.show(io, 0),
            _ if register == INT_BLOCKS[1] + 2 => self.show(io, 1),
            FIFO_CONFIG0 => {
                if value >> 6 == 0 {
                    self.fifo.resize(if value & 0x3F == 0x1F { 8192 } else { 2048 });
                }
            }
            FIFO_CONFIG2 if value & 0x80 != 0 => {
                self.fifo.clear();
                self.bank[FIFO_CONFIG2] &= 0x7F;
            }
            FIFO_CONFIG3 if value & 0x30 != 0 => Self::leaves_out(io, "external sensors in the FIFO"),
            FIFO_CONFIG4 if value & 4 != 0 => Self::leaves_out(io, "FIFO compression"),
            EDMP_APEX_EN0 if value != 0 => Self::leaves_out(io, "a motion function (APEX)"),
            EDMP_APEX_EN1 if value & 0x40 != 0 => Self::leaves_out(io, "the motion processor (eDMP)"),
            INTF_CONFIG1_OVRD if value & 0x0C == 0x08 || value & 3 == 3 => {
                Self::leaves_out(io, "3-wire SPI or SPI modes 1 and 2");
            }
            _ => {}
        }
    }
}

pub const ICM456XX: Model = Model {
    name: "ICM456xx",
    roles: &["VDD", "VDDIO", "GND", "CS", "SCL", "SDA", "SDO", "INT1", "INT2", "RESV"],
    required: &["VDD", "VDDIO", "GND", "CS", "SCL", "SDA", "SDO"],
    supplies: &[("VDD", "GND"), ("VDDIO", "GND")],
    shared_output: Some(("SDO", "CS")),
    needs: &[
        "supply",
        "supply_vddio",
        "supply_max",
        "signal_headroom",
        "input_levels",
        "i2c_addresses",
        "spi_max_hz",
        "start_up_us",
        "chip_id",
        "gyro_start_us",
        "accel_start_us",
        "gyro_noise_dps",
        "accel_noise_g",
    ],
    ..I2C
};

board::module! { parts: { &ICM456XX => new } }
