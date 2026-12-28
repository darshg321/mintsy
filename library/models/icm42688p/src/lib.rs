//! ICM-42688-P gyro and accelerometer. Section numbers refer to `InvenSense` DS-000347 rev 1.2.
//!
//! Registers live in plain arrays so a bus read is one array access. Everything derived from them (scales, ODR,
//! interrupt pin set-up) is recomputed when a register is written, which is rare.
mod interrupts;
mod registers;

use board::{Ctx, Figures, I2cTarget, Kind, Lanes, Level, Model, Ns, Part, PartSpec, PinId, Setting, Severity, SpiTarget};
use interrupts::IntLine;
use kit::electrical::Appetite;
use kit::fifo::{Fifo, Layout, Packet, Stored};
use kit::noise::{Noise, noise_factor};
use registers::{
    ACCEL_CONFIG0, ACCEL_DATA_X1, DATA_READY, DEFAULTS, DEVICE_CONFIG, FIFO_CONFIG, FIFO_CONFIG1, FIFO_CONFIG2, FIFO_CONFIG3,
    FIFO_COUNTH, FIFO_COUNTL, FIFO_DATA, FIFO_FULL, FIFO_LOST_PKT0, FIFO_LOST_PKT1, FIFO_THRESHOLD, GYRO_ACCEL_CONFIG0,
    GYRO_CONFIG0, GYRO_DATA_Z0, INT_STATUS, INT_STATUS3, INTF_CONFIG0, INTF_CONFIG4, PWR_MGMT0, REG_BANK_SEL, RESET_DONE,
    SIGNAL_PATH_RESET, TEMP_DATA1, TMST_CONFIG, TMSTVAL0, WHO_AM_I, bandwidth, not_simulated, odr_period, twelve_bits,
    unsupported_rate,
};
use serde_json::{Value, json};

const US: Ns = 1_000;
const MS: Ns = 1_000_000;

const FIFO_TEMPERATURE_LSB: f64 = 2.07;

const LIVE_BYTES: usize = 14;

// Timer tokens
const RESET_END: u32 = 0;
const SAMPLE: u32 = 1;
const PULSE_END: u32 = 2; // and 3 for INT2

#[derive(Clone, Copy)]
struct Pins {
    vdd: PinId,
    vddio: PinId,
    gnd: PinId,
    cs: PinId,
    sclk: PinId,
    sdi: PinId,
    sdo: PinId,
}

impl Pins {
    fn find(ctx: &Ctx) -> Option<Self> {
        Some(Self {
            vdd: ctx.pin("VDD")?,
            vddio: ctx.pin("VDDIO")?,
            gnd: ctx.pin("GND")?,
            cs: ctx.pin("CS")?,
            sclk: ctx.pin("SCLK")?,
            sdi: ctx.pin("SDI")?,
            sdo: ctx.pin("SDO")?,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Address,
    Read,
    Write,
    /// SPI has single writes only (9.6), further bytes do nothing.
    Written,
}

/// Output timing of one sensor.
#[derive(Clone, Copy)]
struct Clocked {
    on: bool,
    period: Ns,
    valid_from: Ns,
    next: Ns,
}

impl Clocked {
    fn shortest(&self, other: &Self) -> Ns {
        [self, other].into_iter().filter(|sensor| sensor.on).map(|sensor| sensor.period).min().unwrap_or(0)
    }
}

const STOPPED: Clocked = Clocked { on: false, period: MS, valid_from: 0, next: Ns::MAX };

/// The figures of its entry in `library/`, times in nanoseconds. Noise is per root hertz.
#[derive(Debug, Clone, Copy)]
struct Sheet {
    supply: [f64; 2],
    supply_max: f64,
    signal_headroom: f64,
    input_levels: [f64; 2],
    spi_max_hz: u32,
    addresses: [u8; 2],
    reset: Ns,
    gyro_start: Ns,
    accel_start: Ns,
    mode_settle: Ns,
    gyro_min_on: Ns,
    gyro_noise: f64,
    accel_noise: [f64; 3],
    temperature_lsb: f64,
}

impl Sheet {
    fn read(spec: &PartSpec) -> Self {
        let figures = Figures::new(&spec.params);
        Self {
            supply: figures.range("supply"),
            supply_max: figures.number("supply_max"),
            signal_headroom: figures.number("signal_headroom"),
            input_levels: figures.range("input_levels"),
            spi_max_hz: figures.number("spi_max_hz") as u32,
            addresses: figures.range("i2c_addresses").map(|address| address as u8),
            reset: figures.micros("reset_us"),
            gyro_start: figures.micros("gyro_start_us"),
            accel_start: figures.micros("accel_start_us"),
            mode_settle: figures.micros("mode_settle_us"),
            gyro_min_on: figures.micros("gyro_min_on_us"),
            gyro_noise: figures.number("gyro_noise_dps"),
            accel_noise: <[f64; 3]>::try_from(figures.list("accel_noise_g")).unwrap_or_default(),
            temperature_lsb: figures.number("temperature_lsb"),
        }
    }
}

pub struct Icm42688p {
    sheet: Sheet,
    appetite: Appetite,
    reference: String,
    pins: Option<Pins>,
    /// `REG_BANK_SEL` can select 0 to 7; 3 and 5 to 7 hold nothing.
    banks: [[u8; 128]; 8],
    bank: usize,
    ready: bool,
    phase: Phase,
    address: u8,
    /// `UI_SIFS_CFG` "disable SPI": deaf on SPI until a reset by other means.
    spi_off: bool,
    /// Three-wire mode answers on SDI and leaves SDO floating.
    sdo_drives: bool,
    /// Newest temperature, accel and gyro bytes; copied to the registers between bursts so a burst is coherent.
    live: [u8; LIVE_BYTES],
    fresh: bool,

    gyro_dps: [f64; 3],
    accel_g: [f64; 3],
    temperature_c: f64,
    noise: Noise,
    noise_factor: f64,

    gyro: Clocked,
    accel: Clocked,
    /// Both sensors divide one clock, so their samples line up.
    clock_origin: Ns,
    writes_allowed_from: Ns,
    gyro_lsb: f64,
    accel_lsb: f64,
    gyro_offset: [f64; 3],
    accel_offset: [f64; 3],
    gyro_sigma: f64,
    accel_bandwidth_root: f64,
    raw: [i16; 7],
    /// The same accel and gyro sample in the 20 bits of high-resolution FIFO packets.
    fine: [i32; 6],
    samples: u64,

    lines: [IntLine; 2],
    /// Either interrupt pin latches, so data reads may have to clear it.
    latched: bool,
    async_reset_reported: bool,
    fifo: Fifo,
}

pub fn new(spec: &PartSpec) -> Box<dyn Part> {
    Box::new(Icm42688p {
        sheet: Sheet::read(spec),
        appetite: Appetite::new(&spec.params),
        reference: spec.reference.clone(),
        pins: None,
        banks: [[0; 128]; 8],
        bank: 0,
        ready: false,
        phase: Phase::Address,
        address: 0,
        spi_off: false,
        sdo_drives: true,
        live: [0; LIVE_BYTES],
        fresh: false,
        gyro_dps: [0.0; 3],
        accel_g: [0.0, 0.0, 1.0], // 4.7: lying flat reads +1 g on Z
        temperature_c: 25.0,
        noise: Noise::new(&spec.reference),
        noise_factor: noise_factor(spec.params.get("noise")),
        gyro: STOPPED,
        accel: STOPPED,
        clock_origin: 0,
        writes_allowed_from: 0,
        gyro_lsb: 0.0,
        accel_lsb: 0.0,
        gyro_offset: [0.0; 3],
        accel_offset: [0.0; 3],
        gyro_sigma: 0.0,
        accel_bandwidth_root: 0.0,
        raw: [0; 7],
        fine: [0; 6],
        samples: 0,
        lines: [IntLine::default(); 2],
        latched: false,
        async_reset_reported: false,
        fifo: Fifo::default(),
    })
}

impl Icm42688p {
    // ---- reset and configuration ------------------------------------------------------------------------
    fn reset(&mut self, ctx: &mut Ctx) {
        for token in [RESET_END, SAMPLE, PULSE_END, PULSE_END + 1] {
            ctx.cancel(token);
        }
        self.banks = [[0; 128]; 8];
        for (bank, address, value) in DEFAULTS {
            self.banks[bank][address as usize] = value;
        }
        self.bank = 0;
        self.ready = false;
        self.phase = Phase::Address;
        self.live.copy_from_slice(&self.banks[0][TEMP_DATA1 as usize..=GYRO_DATA_Z0 as usize]);
        self.fresh = false;
        self.raw = [i16::MIN; 7];
        self.gyro = STOPPED;
        self.accel = STOPPED;
        self.fifo = Fifo::default();
        self.lines.iter_mut().for_each(IntLine::reset);
        self.configure(ctx);
        ctx.after(self.sheet.reset, RESET_END);
    }

    fn register(&self, address: u8) -> u8 {
        self.banks[0][address as usize]
    }

    /// Recompute everything that depends on configuration registers.
    fn configure(&mut self, ctx: &mut Ctx) {
        // Full scale is 2^15; the datasheet's 16.4 LSB per dps is 32768 / 2000 rounded.
        self.gyro_lsb = 32768.0 / 2000.0 * f64::from(1_u32 << (self.register(GYRO_CONFIG0) >> 5));
        self.accel_lsb = 32768.0 / 16.0 * f64::from(1_u32 << (self.register(ACCEL_CONFIG0) >> 5 & 3));
        let power = self.register(PWR_MGMT0);
        let gyro_on = power >> 2 & 3 == 3;
        let accel_on = power & 3 >= 2;
        self.clock(ctx, gyro_on, accel_on);
        let mode = match (gyro_on, accel_on) {
            (true, true) => "six_axes",
            (true, false) => "gyro",
            (false, true) => "accel",
            (false, false) => "sleep",
        };
        self.appetite.set(ctx, &[(mode, 1.0)]);

        let filters = self.register(GYRO_ACCEL_CONFIG0);
        let gyro_bandwidth = bandwidth(self.gyro.period, filters, self.banks[1][0x0C], self.banks[1][0x0B] & 2 != 0);
        let accel_bandwidth = bandwidth(self.accel.period, filters >> 4, self.banks[2][3] >> 1, self.banks[2][3] & 1 != 0);
        self.gyro_sigma = self.sheet.gyro_noise * gyro_bandwidth.sqrt();
        self.accel_bandwidth_root = accel_bandwidth.sqrt();

        // 5.4: 1/32 dps and 0.5 mg per step
        let user = &self.banks[4][0x77..=0x7F];
        let gyro = [twelve_bits(user[1], user[0]), twelve_bits(user[1] >> 4, user[2]), twelve_bits(user[4], user[3])];
        let accel = [twelve_bits(user[4] >> 4, user[5]), twelve_bits(user[7], user[6]), twelve_bits(user[7] >> 4, user[8])];
        self.gyro_offset = gyro.map(|v| v / 32.0);
        self.accel_offset = accel.map(|v| v * 0.5e-3);

        self.spi_off = self.register(INTF_CONFIG0) & 3 == 2; // 14.34
        self.sdo_drives = self.banks[1][INTF_CONFIG4] & 2 != 0; // 15.17
        if let Some(problem) = unsupported_rate(power, self.register(GYRO_CONFIG0), self.register(ACCEL_CONFIG0)) {
            let name = &self.reference;
            ctx.report(Severity::Warning, Kind::Signal, &[name], || {
                format!("{name}: {problem}, which the datasheet does not support")
            });
        }

        self.configure_lines(ctx);
    }

    /// Start, stop or re-time the sample clock.
    fn clock(&mut self, ctx: &mut Ctx, gyro_on: bool, accel_on: bool) {
        let now = ctx.now();
        let wanted = [
            (gyro_on, odr_period(self.register(GYRO_CONFIG0)), self.sheet.gyro_start),
            (accel_on, odr_period(self.register(ACCEL_CONFIG0)), self.sheet.accel_start),
        ];
        if !self.gyro.on && !self.accel.on {
            self.clock_origin = now;
        }
        let origin = self.clock_origin;
        let mut changed = false;
        for (sensor, (on, period, start_up)) in [&mut self.gyro, &mut self.accel].into_iter().zip(wanted) {
            if on == sensor.on && period == sensor.period {
                continue;
            }
            changed = true;
            if sensor.on
                && !on
                && start_up == self.sheet.gyro_start
                && now < sensor.valid_from - self.sheet.gyro_start + self.sheet.gyro_min_on
            {
                let name = &self.reference;
                ctx.report(Severity::Warning, Kind::Signal, &[name], || {
                    format!("{name}: the gyro was switched off within 45 ms of switching it on; the datasheet forbids it")
                });
            }
            if on && !sensor.on {
                sensor.valid_from = now + start_up;
                self.writes_allowed_from = now + self.sheet.mode_settle;
            }
            sensor.on = on;
            sensor.period = period;
            let earliest = sensor.valid_from.max(now + 1);
            sensor.next = if on { origin + (earliest - origin).div_ceil(period) * period } else { Ns::MAX };
        }
        if changed {
            ctx.cancel(SAMPLE);
            self.schedule_sample(ctx);
        }
    }

    fn schedule_sample(&self, ctx: &mut Ctx) {
        let next = self.gyro.next.min(self.accel.next);
        if next != Ns::MAX {
            ctx.after(next.saturating_sub(ctx.now()), SAMPLE);
        }
    }

    // ---- sampling ---------------------------------------------------------------------------------------
    fn sample(&mut self, ctx: &mut Ctx) {
        let now = ctx.now();
        let gyro_due = self.gyro.on && self.gyro.next <= now;
        let accel_due = self.accel.on && self.accel.next <= now;
        let mut gyro = self.gyro_dps;
        let mut accel = self.accel_g;
        for axis in 0..3 {
            gyro[axis] += self.gyro_offset[axis];
            accel[axis] += self.accel_offset[axis];
            if self.noise_factor > 0.0 {
                gyro[axis] += self.noise.gauss() * self.gyro_sigma * self.noise_factor;
                accel[axis] += self.noise.gauss() * self.sheet.accel_noise[axis] * self.accel_bandwidth_root * self.noise_factor;
            }
        }
        // 14.34: -32768 marks "no data", so good samples stop at -32766 unless the hold mode is on
        let lowest = if self.register(INTF_CONFIG0) & 0x80 == 0 { -32766.0 } else { -32768.0 };
        let word = |value: f64| value.round().clamp(lowest, 32767.0) as i16;
        if self.register(PWR_MGMT0) & 0x20 == 0 {
            self.raw[0] = word((self.temperature_c - 25.0) * self.sheet.temperature_lsb);
        }
        for axis in 0..3 {
            if accel_due {
                self.raw[1 + axis] = word(accel[axis] * self.accel_lsb);
            }
            if gyro_due {
                self.raw[4 + axis] = word(gyro[axis] * self.gyro_lsb);
            }
            // 6.1 (page 36): always 16 g and 2000 dps. 18 bits of accelerometer at 8192 LSB/g and 19 of gyro at 131 LSB/dps
            // lie at the top of the 20 bits, so that full scale is 2^19 for both (12.8, page 58).
            if accel_due {
                self.fine[axis] = (accel[axis] * 8192.0).round().clamp(lowest * 4.0, 131_071.0) as i32 * 4;
            }
            if gyro_due {
                self.fine[3 + axis] = (gyro[axis] * 131.072).round().clamp(lowest * 8.0, 262_143.0) as i32 * 2;
            }
        }
        let big_endian = self.register(INTF_CONFIG0) & 0x10 != 0;
        for (bytes, value) in self.live.as_chunks_mut::<2>().0.iter_mut().zip(self.raw) {
            *bytes = if big_endian { value.to_be_bytes() } else { value.to_le_bytes() };
        }
        self.fresh = true;
        self.samples += 1;

        for sensor in [&mut self.gyro, &mut self.accel] {
            if sensor.on && sensor.next <= now {
                sensor.next += sensor.period;
            }
        }
        self.schedule_sample(ctx);
        let events = DATA_READY | self.fill_fifo(now, gyro_due, accel_due);
        self.raise(ctx, events);
    }

    // ---- FIFO (chapter 6) ---------------------------------------------------------------------------------
    /// 12.7: the counter runs at 30/32 of real time. In delta mode it restarts with every sample (14.42).
    fn timestamp(&self, now: Ns) -> u32 {
        let config = self.register(TMST_CONFIG);
        let time = match config & 5 {
            1 => now,
            5 => self.gyro.shortest(&self.accel),
            _ => return 0,
        };
        let ticks = time * 30 / 32 / US;
        (if config & 8 != 0 { ticks / 16 } else { ticks }) as u32 & 0xF_FFFF
    }

    /// Queue one packet. Returns the interrupt bits it causes.
    fn fill_fifo(&mut self, now: Ns, gyro_due: bool, accel_due: bool) -> u8 {
        let mode = self.register(FIFO_CONFIG) >> 6;
        let config = self.register(FIFO_CONFIG1);
        let Some(layout) = Layout::new(config) else { return 0 };
        if mode == 0 || !((layout.accel && accel_due) || (layout.gyro && gyro_due)) {
            return 0;
        }
        let interface = self.register(INTF_CONFIG0);
        let hold = interface & 0x80 != 0;
        let invalid = if layout.fine { -524_288 } else { i32::from(i16::MIN) }; // 14.34
        let axes = std::array::from_fn(|n| match if n < 3 { accel_due } else { gyro_due } {
            false if !hold => invalid,
            _ if layout.fine => self.fine[n],
            _ => i32::from(self.raw[1 + n]),
        });
        let lsb = if layout.fine { self.sheet.temperature_lsb } else { FIFO_TEMPERATURE_LSB };
        let temperature = ((self.temperature_c - 25.0) * lsb).round() as i32;
        let packet = Packet { axes, temperature, timestamp: self.timestamp(now) as u16 };

        let before = self.fifo.len();
        let stored = self.fifo.push(&packet, layout, interface & 0x10 != 0, mode >= 2);
        if !matches!(stored, Stored::Yes) {
            let lost = self.fifo.lost.to_le_bytes(); // 14.55 and 14.56 (page 86): the low byte comes first
            self.banks[0][FIFO_LOST_PKT0 as usize..=FIFO_LOST_PKT1 as usize].copy_from_slice(&lost);
        }
        if matches!(stored, Stored::Refused) {
            return FIFO_FULL;
        }
        let unit = if interface & 0x40 != 0 { layout.size } else { 1 };
        let watermark = usize::from(self.register(FIFO_CONFIG3) & 0x0F) << 8 | usize::from(self.register(FIFO_CONFIG2));
        let reached = |bytes: usize| watermark > 0 && bytes / unit >= watermark;
        let repeat = config & 0x20 != 0; // FIFO_WM_GT_TH
        let threshold = reached(self.fifo.len()) && (repeat || !reached(before));
        (u8::from(threshold) * FIFO_THRESHOLD) | (u8::from(self.fifo.is_full(layout)) * FIFO_FULL)
    }

    // ---- register access --------------------------------------------------------------------------------
    /// Start of a burst: take a coherent copy of the sample and of the FIFO count (14.22).
    fn begin(&mut self, address: u8) {
        self.address = address & 0x7F;
        self.fifo.begin_read(self.register(FIFO_CONFIG1) & 0x40 != 0);
        if self.fresh {
            self.fresh = false;
            self.banks[0][TEMP_DATA1 as usize..=GYRO_DATA_Z0 as usize].copy_from_slice(&self.live);
        }
        if (INT_STATUS..=FIFO_COUNTL).contains(&self.address) {
            let interface = self.register(INTF_CONFIG0);
            let size = Layout::new(self.register(FIFO_CONFIG1)).map_or(1, |layout| layout.size);
            let unit = if interface & 0x40 != 0 { size } else { 1 };
            let count = (self.fifo.len() / unit) as u16;
            let bytes = if interface & 0x20 != 0 { count.to_be_bytes() } else { count.to_le_bytes() };
            self.banks[0][FIFO_COUNTH as usize..=FIFO_COUNTL as usize].copy_from_slice(&bytes);
        }
    }

    fn read_next(&mut self, ctx: &mut Ctx) -> u8 {
        if !self.ready {
            return 0;
        }
        let address = self.address;
        if self.bank == 0 && address == FIFO_DATA {
            let value = self.fifo.read(); // the address stays here in a burst
            self.clear_interrupts(ctx, &[(FIFO_THRESHOLD, 2), (FIFO_FULL, 0)], false);
            return value;
        }
        self.address = (address + 1) & 0x7F;
        let value = self.banks[self.bank][address as usize];
        if self.bank == 0 && address == INT_STATUS {
            self.banks[0][INT_STATUS as usize] = 0;
            self.clear_interrupts(ctx, &[(DATA_READY, 4), (FIFO_THRESHOLD, 2), (FIFO_FULL, 0)], true);
        } else if self.latched && (ACCEL_DATA_X1..=GYRO_DATA_Z0).contains(&address) && self.bank == 0 {
            self.clear_interrupts(ctx, &[(DATA_READY, 4)], false);
        }
        value
    }

    fn write_register(&mut self, ctx: &mut Ctx, value: u8) {
        if !self.ready {
            return;
        }
        let address = self.address;
        if address == REG_BANK_SEL {
            for bank in &mut self.banks {
                bank[REG_BANK_SEL as usize] = value & 7;
            }
            self.bank = usize::from(value & 7);
            return;
        }
        if ctx.now() < self.writes_allowed_from {
            let name = &self.reference;
            ctx.report(Severity::Warning, Kind::Signal, &[name], || {
                format!("{name}: a register was written within 200 us of switching a sensor on; the datasheet forbids it")
            });
        }
        if let Some(feature) = not_simulated(self.bank, address, value) {
            let name = &self.reference;
            ctx.report(Severity::Info, Kind::Library, &[name, feature], || {
                format!("the firmware uses {feature} of {name}, which this simulator leaves out")
            });
        }
        match (self.bank, address) {
            (0, DEVICE_CONFIG) if value & 1 != 0 => return self.reset(ctx),
            (0, DEVICE_CONFIG) => self.banks[0][DEVICE_CONFIG as usize] = value & 0x10,
            (0, TEMP_DATA1..=INT_STATUS3 | FIFO_LOST_PKT0 | FIFO_LOST_PKT1 | WHO_AM_I) => return,
            (0, SIGNAL_PATH_RESET) => {
                if value & 2 != 0 {
                    self.fifo.clear();
                }
                if value & 4 != 0 && self.register(TMST_CONFIG) & 0x10 != 0 {
                    let time = self.timestamp(ctx.now()).to_le_bytes();
                    self.banks[1][TMSTVAL0..TMSTVAL0 + 3].copy_from_slice(&time[..3]);
                }
                return;
            }
            (0, FIFO_CONFIG) => {
                if value >> 6 == 0 {
                    self.fifo.clear();
                }
                self.banks[0][address as usize] = value;
            }
            _ => self.banks[self.bank][address as usize] = value,
        }
        self.configure(ctx);
    }

    fn limit_signals(&self, ctx: &mut Ctx, pins: Pins, vddio: f64) {
        let signals = [Some(pins.cs), Some(pins.sclk), Some(pins.sdi), Some(pins.sdo), self.lines[0].pin, self.lines[1].pin];
        signals.into_iter().flatten().for_each(|pin| ctx.limit_volts(pin, -0.5, vddio + self.sheet.signal_headroom));
    }

    /// Out of the hot path: somebody talks to a chip that is still starting.
    #[cold]
    fn too_early(&self, ctx: &mut Ctx) {
        let name = &self.reference;
        ctx.report(Severity::Warning, Kind::Silent, &[name], || {
            format!("{name} was addressed within 1 ms of power-up or a reset, when it does not answer yet")
        });
    }

    fn i2c_address(&self, ctx: &mut Ctx, pins: Pins) -> Option<u8> {
        match ctx.level(pins.sdo) {
            Level::Low => Some(self.sheet.addresses[0]),
            Level::High => Some(self.sheet.addresses[1]),
            Level::Floating => {
                let name = &self.reference;
                ctx.report(Severity::Error, Kind::Level, &[name], || {
                    format!("{name}: AP_AD0 (SDO) floats, so its I2C address is undefined")
                });
                None
            }
        }
    }
}

impl Part for Icm42688p {
    fn start(&mut self, ctx: &mut Ctx) {
        let Some(pins) = Pins::find(ctx) else {
            let name = &self.reference;
            ctx.report(Severity::Error, Kind::Library, &[name], || format!("{name}: supply or bus pins are not identified"));
            return;
        };
        // Runs from the lowest operating voltage up to the absolute maximum (tables 3 and 8).
        for supply in [pins.vdd, pins.vddio] {
            ctx.require_power(supply, pins.gnd, self.sheet.supply[0], self.sheet.supply_max);
            ctx.limit_volts(supply, -0.5, self.sheet.supply_max);
        }
        ctx.feed_rest(pins.vddio);
        self.appetite.at(Some(pins.vdd));
        self.lines[0].pin = ctx.pin("INT1");
        self.lines[1].pin = ctx.pin("INT2");
        self.pins = Some(pins);
        self.limit_signals(ctx, pins, self.sheet.supply[1]);
    }

    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        let Some(pins) = self.pins else { return };
        if !on {
            self.ready = false;
            for token in [RESET_END, SAMPLE, PULSE_END, PULSE_END + 1] {
                ctx.cancel(token);
            }
            self.appetite.forget();
            return;
        }
        let volts = ctx.volts(pins.vddio).unwrap_or(3.3);
        let [low, high] = self.sheet.input_levels;
        ctx.set_io(volts, low * volts, high * volts);
        if volts.max(ctx.volts(pins.vdd).unwrap_or(0.0)) > self.sheet.supply[1] + 0.05 {
            let (name, limit) = (&self.reference, self.sheet.supply[1]);
            ctx.report(Severity::Error, Kind::Limits, &[name], || {
                format!("{name} runs above its {limit:.1} V limit and may be damaged")
            });
        }
        self.limit_signals(ctx, pins, volts);
        for pin in ctx.pins_named("RESV") {
            // Table 9: "Connect to GND" or "No Connect"
            if ctx.volts(pin).is_some_and(|v| v.abs() > 0.3) {
                let (name, label, net) = (&self.reference, ctx.pin_label(pin), ctx.net_name(pin));
                ctx.report(Severity::Error, Kind::Conflict, &[name, &label], || {
                    format!("{label} is reserved and may only go to GND or nowhere, but it is on {net}")
                });
            }
        }
        self.writes_allowed_from = 0;
        self.reset(ctx);
    }

    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        match token {
            RESET_END => {
                self.ready = true;
                self.raise(ctx, RESET_DONE);
            }
            SAMPLE => self.sample(ctx),
            _ => self.end_pulse(ctx, (token - PULSE_END) as usize & 1),
        }
    }

    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        self.pins.is_some().then_some(self as &mut dyn SpiTarget)
    }
    fn i2c(&mut self) -> Option<&mut dyn I2cTarget> {
        self.pins.is_some().then_some(self as &mut dyn I2cTarget)
    }

    fn describe(&self) -> Value {
        let rate = |sensor: &Clocked| if sensor.on { 1e9 / sensor.period as f64 } else { 0.0 };
        json!({
            "ready": self.ready,
            "gyro_dps": self.gyro_dps,
            "accel_g": self.accel_g,
            "temperature_c": self.temperature_c,
            "noise": self.noise_factor,
            "gyro_odr_hz": rate(&self.gyro),
            "accel_odr_hz": rate(&self.accel),
            "gyro_range_dps": (32768.0 / self.gyro_lsb.max(1.0)).round(),
            "accel_range_g": (32768.0 / self.accel_lsb.max(1.0)).round(),
            "raw": { "temperature": self.raw[0], "accel": self.raw[1..4], "gyro": self.raw[4..7] },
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
    fn set(&mut self, _ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        let vector = || -> Result<[f64; 3], String> {
            let numbers: Vec<f64> = value.as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
            numbers.try_into().map_err(|_| format!("{key} needs three numbers [x, y, z]"))
        };
        match key {
            "gyro_dps" => self.gyro_dps = vector()?,
            "accel_g" => self.accel_g = vector()?,
            "temperature_c" => self.temperature_c = value.as_f64().ok_or("temperature_c needs a number")?,
            "noise" => self.noise_factor = noise_factor(Some(value)),
            _ => return Err(format!("no setting named {key}")),
        }
        Ok(())
    }
}

impl SpiTarget for Icm42688p {
    fn pins(&self) -> [PinId; 4] {
        self.pins.map_or([PinId(u32::MAX); 4], |p| [p.cs, p.sclk, p.sdi, p.sdo])
    }
    fn max_hz(&self) -> u32 {
        self.sheet.spi_max_hz
    }
    fn supports_mode(&self, mode: u8) -> bool {
        let shifted = self.register(DEVICE_CONFIG) & 0x10 != 0; // 14.1 SPI_MODE
        if shifted { matches!(mode, 1 | 2) } else { matches!(mode, 0 | 3) }
    }
    fn select(&mut self, _ctx: &mut Ctx, _selected: bool) {
        self.phase = Phase::Address;
    }
    fn exchange(&mut self, ctx: &mut Ctx, mosi: u8) -> u8 {
        if self.spi_off {
            return 0xFF;
        }
        match self.phase {
            Phase::Read => return self.read_next(ctx),
            Phase::Address => {
                if !self.ready {
                    self.too_early(ctx);
                }
                self.begin(mosi);
                self.phase = if mosi & 0x80 != 0 { Phase::Read } else { Phase::Write };
            }
            Phase::Write => {
                self.phase = Phase::Written;
                self.write_register(ctx, mosi);
            }
            Phase::Written => {}
        }
        0xFF
    }
    fn next_out(&self, _ctx: &Ctx) -> u8 {
        if self.spi_off || self.phase != Phase::Read {
            0xFF
        } else if !self.ready {
            0
        } else if self.bank == 0 && self.address == FIFO_DATA {
            self.fifo.peek()
        } else {
            self.banks[self.bank][usize::from(self.address)]
        }
    }
    /// Three-wire mode (15.17) answers on SDI.
    fn lanes(&self) -> Lanes {
        Lanes { count: 1, reads: self.sdo_drives || self.spi_off || self.phase != Phase::Read }
    }
}

impl I2cTarget for Icm42688p {
    fn pins(&self) -> [PinId; 2] {
        self.pins.map_or([PinId(u32::MAX); 2], |p| [p.sclk, p.sdi])
    }
    fn start(&mut self, ctx: &mut Ctx, address: u8, read: bool) -> bool {
        let Some(pins) = self.pins else { return false };
        // I2C needs CS high (table 9) and the interface not switched off (14.34).
        if !self.sheet.addresses.contains(&address) || self.register(INTF_CONFIG0) & 3 == 3 || ctx.level(pins.cs) != Level::High {
            return false;
        }
        if self.i2c_address(ctx, pins) != Some(address) {
            return false;
        }
        if !self.ready {
            self.too_early(ctx);
            return false;
        }
        if read {
            self.begin(self.address);
        }
        self.phase = if read { Phase::Read } else { Phase::Address };
        true
    }
    fn write(&mut self, ctx: &mut Ctx, value: u8) -> bool {
        if self.phase == Phase::Address {
            self.begin(value);
            self.phase = Phase::Write;
        } else {
            self.write_register(ctx, value);
            self.address = (self.address + 1) & 0x7F;
        }
        self.ready
    }
    fn read(&mut self, ctx: &mut Ctx) -> u8 {
        self.read_next(ctx)
    }
    fn stop(&mut self, _ctx: &mut Ctx) {
        self.phase = Phase::Address;
    }
}

pub const ICM42688P: Model = Model {
    name: "ICM42688P",
    roles: &["VDD", "VDDIO", "GND", "CS", "SCLK", "SDI", "SDO", "INT1", "INT2", "RESV"],
    required: &["VDD", "VDDIO", "GND", "CS", "SCLK", "SDI", "SDO"],
    supplies: &[("VDD", "GND"), ("VDDIO", "GND")],
    shared_output: Some(("SDO", "CS")),
    needs: &[
        "supply",
        "supply_max",
        "signal_headroom",
        "input_levels",
        "spi_max_hz",
        "i2c_addresses",
        "reset_us",
        "gyro_start_us",
        "accel_start_us",
        "mode_settle_us",
        "gyro_min_on_us",
        "gyro_noise_dps",
        "accel_noise_g",
        "temperature_lsb",
    ],
    ..Model::CHIP
};

board::module! { parts: { &ICM42688P => |spec| Some(new(spec)) } }
