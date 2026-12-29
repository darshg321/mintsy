//! A u-blox M10 GPS module: UBX and NMEA out, UBX configuration in.
//!
//! Message layouts from the u-blox M10 SPG 5.10 interface description; exercised by Betaflight's `io/gps.c`.
use board::{Ctx, Model, Ns, Part, PartSpec, PinId, SerialByte, Setting};
use kit::uart::{Transmitter, supply_range};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SEND: u32 = 1;
const EPOCH: u32 = 2;

mod class {
    pub const NAV: u8 = 0x01;
    pub const ACK: u8 = 0x05;
    pub const CFG: u8 = 0x06;
    pub const MON: u8 = 0x0A;
    pub const NMEA: u8 = 0xF0;
}
mod id {
    pub const NAV_DOP: u8 = 0x04;
    pub const NAV_PVT: u8 = 0x07;
    pub const NAV_SAT: u8 = 0x35;
    pub const CFG_MSG: u8 = 0x01;
    pub const CFG_RATE: u8 = 0x08;
    pub const CFG_GNSS: u8 = 0x3E;
    pub const CFG_VALSET: u8 = 0x8A;
    pub const CFG_VALGET: u8 = 0x8B;
    pub const MON_VER: u8 = 0x04;
}
/// Configuration keys that change what the model does. The rest is stored and otherwise ignored.
mod key {
    pub const RATE_MEAS: u32 = 0x3021_0001;
    pub const UART1_BAUDRATE: u32 = 0x4052_0001;
    pub const NAV_PVT: u32 = 0x2091_0007;
    pub const NAV_SAT: u32 = 0x2091_0016;
    pub const NAV_DOP: u32 = 0x2091_0039;
    pub const NMEA_GGA: u32 = 0x2091_00BB;
    pub const NMEA_RMC: u32 = 0x2091_00AC;
}

pub(crate) struct GpsUblox {
    supply_range: (f64, f64),
    lat: f64,
    lon: f64,
    altitude: f64,
    /// North, east, down in m/s.
    velocity: [f64; 3],
    satellites: u8,
    fix: bool,
    boot_baud: u32,
    rx: Option<PinId>,
    tx: Transmitter,
    incoming: Vec<u8>,
    config: BTreeMap<u32, u64>,
    epochs: u64,
    configured: u64,
    refused: u64,
    garbled: u64,
}

/// A module that streams faster than its baud rate allows drops whole messages.
const TX_BUFFER: usize = 1024;
/// GPS time of week at power-on: Thursday 1 January 2026, 12:00:00 UTC. A simulation has no wall clock.
const START_DAY: u64 = 4;
const START_SECOND: u64 = 12 * 3600;

pub(crate) fn ubx(class: u8, id: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0xB5, 0x62, class, id];
    bytes.extend((payload.len() as u16).to_le_bytes());
    bytes.extend(payload);
    let (a, b) = checksum(&bytes[2..]);
    bytes.extend([a, b]);
    bytes
}
/// 8 bit Fletcher over class, id, length and payload.
pub(crate) fn checksum(bytes: &[u8]) -> (u8, u8) {
    bytes.iter().fold((0_u8, 0_u8), |(a, b), byte| {
        let a = a.wrapping_add(*byte);
        (a, b.wrapping_add(a))
    })
}
fn nmea(body: &str) -> Vec<u8> {
    let sum = body.bytes().fold(0, |sum, byte| sum ^ byte);
    format!("${body}*{sum:02X}\r\n").into_bytes()
}

/// Bytes a configuration value takes, from the size field in its key.
fn value_size(key: u32) -> Option<usize> {
    match key >> 28 {
        1 | 2 => Some(1),
        3 => Some(2),
        4 => Some(4),
        5 => Some(8),
        _ => None,
    }
}

struct Clock {
    second_of_day: u64,
    millis: u64,
}
impl Clock {
    fn at(now: Ns) -> Self {
        let millis = now / 1_000_000;
        Self { second_of_day: (START_SECOND + millis / 1000) % 86_400, millis: millis % 1000 }
    }
    fn time_of_week(now: Ns) -> u32 {
        ((START_DAY * 86_400 + START_SECOND) * 1000 + now / 1_000_000) as u32
    }
    fn hms(&self) -> [u8; 3] {
        [self.second_of_day / 3600, self.second_of_day / 60 % 60, self.second_of_day % 60].map(|v| v as u8)
    }
}

impl GpsUblox {
    pub fn new(spec: &PartSpec) -> Self {
        let baud = spec.param_f64("baud", 115_200.0) as u32;
        Self {
            // modules carry their own regulator: 3.3 to 5 V
            supply_range: supply_range(spec, 3.0, 5.5),
            lat: spec.param_f64("lat", 37.7749),
            lon: spec.param_f64("lon", -122.4194),
            altitude: spec.param_f64("altitude", 20.0),
            velocity: [0.0; 3],
            satellites: spec.param_f64("sats", 14.0).clamp(0.0, 32.0) as u8,
            fix: true,
            boot_baud: baud,
            rx: None,
            tx: Transmitter::new(baud, SEND),
            incoming: Vec::new(),
            config: BTreeMap::new(),
            epochs: 0,
            configured: 0,
            refused: 0,
            garbled: 0,
        }
    }

    /// Current value of a key, or what the module boots with.
    fn config(&self, key: u32) -> u64 {
        self.config.get(&key).copied().unwrap_or(match key {
            key::RATE_MEAS => 1000,
            key::NMEA_GGA | key::NMEA_RMC => 1,
            _ => 0,
        })
    }
    fn has_fix(&self) -> bool {
        self.fix && self.satellites >= 4
    }

    fn send(&mut self, ctx: &mut Ctx, bytes: Vec<u8>) {
        if self.tx.queued() + bytes.len() <= TX_BUFFER {
            self.tx.send(ctx, bytes);
        }
    }

    /// Next solution one measurement period from now.
    fn restart_epochs(&mut self, ctx: &mut Ctx) {
        ctx.cancel(EPOCH);
        // 25 Hz is the most an M10 does with one constellation
        ctx.after(self.config(key::RATE_MEAS).clamp(40, 10_000) * 1_000_000, EPOCH);
    }

    // ---- navigation output -----------------------------------------------------------------------------
    fn publish(&mut self, ctx: &mut Ctx) {
        let now = ctx.now();
        for (key, class, id) in [
            (key::NMEA_RMC, class::NMEA, 4),
            (key::NMEA_GGA, class::NMEA, 0),
            (key::NAV_DOP, class::NAV, id::NAV_DOP),
            (key::NAV_PVT, class::NAV, id::NAV_PVT),
            (key::NAV_SAT, class::NAV, id::NAV_SAT),
        ] {
            let every = self.config(key);
            if every > 0
                && self.epochs.is_multiple_of(every)
                && let Some(message) = self.message(class, id, now)
            {
                self.send(ctx, message);
            }
        }
        self.epochs += 1;
    }

    fn message(&self, class: u8, id: u8, now: Ns) -> Option<Vec<u8>> {
        Some(match (class, id) {
            (class::NAV, id::NAV_PVT) => ubx(class, id, &self.nav_pvt(now)),
            (class::NAV, id::NAV_SAT) => ubx(class, id, &self.nav_sat(now)),
            (class::NAV, id::NAV_DOP) => {
                let mut payload = Clock::time_of_week(now).to_le_bytes().to_vec();
                for dop in [self.dop() + 40, self.dop(), 60, self.dop() - 30, self.dop() - 60, 50, 50] {
                    payload.extend(dop.to_le_bytes());
                }
                ubx(class, id, &payload)
            }
            (class::NMEA, 0) => nmea(&self.gga(now)),
            (class::NMEA, 4) => nmea(&self.rmc(now)),
            _ => return None,
        })
    }
    /// Position dilution times 100: 1.2 with a good sky, worse with few satellites.
    fn dop(&self) -> u16 {
        if self.has_fix() { 100 + 400 / u16::from(self.satellites) } else { 9999 }
    }

    fn nav_pvt(&self, now: Ns) -> [u8; 92] {
        let mut out = [0; 92];
        let mut put = |at: usize, bytes: &[u8]| out[at..at + bytes.len()].copy_from_slice(bytes);
        let clock = Clock::at(now);
        let fix = self.has_fix();
        put(0, &Clock::time_of_week(now).to_le_bytes());
        put(4, &2026_u16.to_le_bytes());
        put(6, &[1, (1 + (START_SECOND + now / 1_000_000_000) / 86_400) as u8]);
        put(8, &clock.hms());
        put(11, &[0x07]); // date, time and seconds valid
        put(12, &30_u32.to_le_bytes());
        put(16, &((clock.millis * 1_000_000) as i32).to_le_bytes());
        put(20, &[if fix { 3 } else { 0 }, u8::from(fix), 0, self.satellites]);
        put(24, &((self.lon * 1e7).round() as i32).to_le_bytes());
        put(28, &((self.lat * 1e7).round() as i32).to_le_bytes());
        let height = (self.altitude * 1e3).round() as i32;
        put(32, &(height - 32_000).to_le_bytes()); // the geoid lies below the ellipsoid around San Francisco
        put(36, &height.to_le_bytes());
        let accuracy = if fix { u32::from(self.dop()) * 8 } else { u32::MAX };
        put(40, &accuracy.to_le_bytes());
        put(44, &accuracy.saturating_mul(2).to_le_bytes());
        let [north, east, down] = self.velocity;
        for (at, speed) in [(48, north), (52, east), (56, down), (60, north.hypot(east))] {
            put(at, &((speed * 1e3).round() as i32).to_le_bytes());
        }
        let course = if north.hypot(east) > 0.1 { east.atan2(north).to_degrees().rem_euclid(360.0) } else { 0.0 };
        put(64, &((course * 1e5) as i32).to_le_bytes());
        put(68, &200_u32.to_le_bytes());
        put(72, &500_000_u32.to_le_bytes());
        put(76, &self.dop().to_le_bytes());
        put(78, &[u8::from(!fix)]); // invalidLlh
        out
    }

    fn nav_sat(&self, now: Ns) -> Vec<u8> {
        let mut out = Clock::time_of_week(now).to_le_bytes().to_vec();
        out.extend([1, self.satellites, 0, 0]);
        for n in 0..self.satellites {
            // GPS, Galileo, BeiDou and GLONASS in turn, spread over the sky
            let system = [0, 2, 3, 6][usize::from(n % 4)];
            let spread = |step: u16, most: u16| (u16::from(n) * step % most) as u8;
            out.extend([system, n + 1, 28 + spread(7, 20), 15 + spread(11, 70)]);
            out.extend((i16::from(n) * 47 % 360).to_le_bytes());
            out.extend(3_i16.to_le_bytes());
            out.extend(if self.has_fix() { 0x1F_u32 } else { 0x13 }.to_le_bytes()); // tracked, used, healthy
        }
        out
    }

    fn nmea_position(&self) -> String {
        if !self.has_fix() {
            return ",,,".into();
        }
        let angle = |value: f64, width: usize| {
            let minutes = value.abs() * 60.0;
            format!("{:0width$}{:08.5}", (minutes / 60.0) as u32, minutes % 60.0)
        };
        let (ns, ew) = (if self.lat < 0.0 { 'S' } else { 'N' }, if self.lon < 0.0 { 'W' } else { 'E' });
        format!("{},{ns},{},{ew}", angle(self.lat, 2), angle(self.lon, 3))
    }
    fn nmea_time(now: Ns) -> String {
        let clock = Clock::at(now);
        let [h, m, s] = clock.hms();
        format!("{h:02}{m:02}{s:02}.{:02}", clock.millis / 10)
    }
    fn gga(&self, now: Ns) -> String {
        let (time, position, quality) = (Self::nmea_time(now), self.nmea_position(), u8::from(self.has_fix()));
        let (dop, height) = (f64::from(self.dop()) / 100.0, self.altitude);
        format!("GNGGA,{time},{position},{quality},{:02},{dop:.2},{height:.1},M,-32.0,M,,", self.satellites.min(12))
    }
    fn rmc(&self, now: Ns) -> String {
        let status = if self.has_fix() { 'A' } else { 'V' };
        let knots = self.velocity[0].hypot(self.velocity[1]) * 1.943_84;
        format!("GNRMC,{},{status},{},{knots:.3},,010126,,,A,V", Self::nmea_time(now), self.nmea_position())
    }

    // ---- configuration input -----------------------------------------------------------------------------
    fn receive(&mut self, ctx: &mut Ctx, byte: u8) {
        self.incoming.push(byte);
        match self.incoming[0] {
            0xB5 => {
                if self.incoming.len() == 2 && byte != 0x62 {
                    self.incoming.clear();
                }
                if self.incoming.len() < 6 {
                    return;
                }
                let length = usize::from(u16::from_le_bytes([self.incoming[4], self.incoming[5]]));
                if length > 1024 {
                    self.incoming.clear();
                } else if self.incoming.len() == length + 8 {
                    let frame = std::mem::take(&mut self.incoming);
                    let (body, sum) = frame[2..].split_at(length + 4);
                    if checksum(body) == (sum[0], sum[1]) {
                        self.command(ctx, body[0], body[1], &body[4..]);
                    } else {
                        self.garbled += 1;
                    }
                }
            }
            b'$' => {
                if byte == b'\n' || self.incoming.len() > 100 {
                    let line = std::mem::take(&mut self.incoming);
                    self.sentence(ctx, &line);
                }
            }
            _ => self.incoming.clear(),
        }
    }

    /// `$PUBX,41,1,0003,0001,115200,0*1E`: set protocols and speed of the port.
    fn sentence(&mut self, ctx: &mut Ctx, line: &[u8]) {
        let text = String::from_utf8_lossy(line);
        let Some((body, sum)) = text.trim().trim_start_matches('$').split_once('*') else { return };
        let expected = body.bytes().fold(0, |sum, byte| sum ^ byte);
        if u8::from_str_radix(sum, 16) != Ok(expected) {
            self.garbled += 1;
            return;
        }
        let fields: Vec<&str> = body.split(',').collect();
        if let ["PUBX", "41", _, _, _, baud, ..] = fields[..]
            && let Ok(baud) = baud.parse()
        {
            self.set_baud(ctx, baud);
        }
    }
    fn set_baud(&mut self, ctx: &mut Ctx, baud: u32) {
        if (4800..=921_600).contains(&baud) {
            self.configured += 1;
            self.tx.reset(ctx, baud);
        }
    }

    fn command(&mut self, ctx: &mut Ctx, class: u8, id: u8, payload: &[u8]) {
        let done = match (class, id) {
            (class::MON, id::MON_VER) => {
                let answer = version();
                self.send(ctx, ubx(class, id, &answer));
                return; // polls outside the configuration class are not acknowledged
            }
            (class::NAV | class::NMEA, _) if payload.is_empty() => {
                if let Some(message) = self.message(class, id, ctx.now()) {
                    self.send(ctx, message);
                }
                return;
            }
            (class::CFG, id::CFG_VALSET) => self.value_set(ctx, payload),
            (class::CFG, id::CFG_VALGET) => self.value_get(ctx, payload),
            (class::CFG, id::CFG_GNSS) if payload.is_empty() => {
                self.send(ctx, ubx(class, id, &constellations()));
                true
            }
            (class::CFG, id::CFG_GNSS) => payload.len() >= 4 && payload.len() == 4 + 8 * usize::from(payload[3]),
            (class::CFG, id::CFG_RATE) if payload.len() == 6 => {
                self.config.insert(key::RATE_MEAS, u64::from(u16::from_le_bytes([payload[0], payload[1]])));
                self.restart_epochs(ctx);
                true
            }
            (class::CFG, id::CFG_MSG) if payload.len() == 3 => {
                let key = match (payload[0], payload[1]) {
                    (class::NAV, id::NAV_PVT) => key::NAV_PVT,
                    (class::NAV, id::NAV_SAT) => key::NAV_SAT,
                    (class::NAV, id::NAV_DOP) => key::NAV_DOP,
                    (class::NMEA, 0) => key::NMEA_GGA,
                    (class::NMEA, 4) => key::NMEA_RMC,
                    // sentences this model never sends, and older navigation messages that it can only leave off
                    (class::NMEA, _) => 0,
                    (class::NAV, 0x02 | 0x03 | 0x12) if payload[2] == 0 => 0,
                    _ => return self.acknowledge(ctx, class, id, false),
                };
                self.config.insert(key, u64::from(payload[2]));
                true
            }
            _ => false,
        };
        if class == class::CFG {
            self.acknowledge(ctx, class, id, done);
        }
    }
    fn acknowledge(&mut self, ctx: &mut Ctx, class: u8, id: u8, done: bool) {
        *(if done { &mut self.configured } else { &mut self.refused }) += 1;
        self.send(ctx, ubx(class::ACK, u8::from(done), &[class, id]));
    }

    /// All keys of a message are applied, or none.
    fn value_set(&mut self, ctx: &mut Ctx, payload: &[u8]) -> bool {
        let Some(mut rest) = payload.get(4..) else { return false };
        let mut values = Vec::new();
        while !rest.is_empty() {
            let Some((key, tail)) = rest.split_first_chunk::<4>() else { return false };
            let key = u32::from_le_bytes(*key);
            let Some(size) = value_size(key).filter(|size| *size <= tail.len()) else { return false };
            let (value, tail) = tail.split_at(size);
            values.push((key, value.iter().rev().fold(0, |sum, byte| sum << 8 | u64::from(*byte))));
            rest = tail;
        }
        self.config.extend(values.iter().copied());
        if values.iter().any(|(key, _)| *key == key::RATE_MEAS) {
            self.restart_epochs(ctx);
        }
        if let Some((_, baud)) = values.iter().find(|(key, _)| *key == key::UART1_BAUDRATE) {
            self.set_baud(ctx, *baud as u32);
        }
        true
    }
    fn value_get(&mut self, ctx: &mut Ctx, payload: &[u8]) -> bool {
        let Some((keys, [])) = payload.get(4..).map(<[u8]>::as_chunks::<4>) else { return false };
        let mut answer = vec![1, payload[1], payload[2], payload[3]];
        for key in keys {
            let key = u32::from_le_bytes(*key);
            let Some(size) = value_size(key) else { return false };
            answer.extend(key.to_le_bytes());
            answer.extend(&self.config(key).to_le_bytes()[..size]);
        }
        self.send(ctx, ubx(class::CFG, id::CFG_VALGET, &answer));
        true
    }
}

/// MON-VER: software and hardware version, then extensions, as zero-padded strings.
fn version() -> Vec<u8> {
    let mut out = Vec::new();
    for (text, width) in [("ROM SPG 5.10 (7b202e)", 30), ("000A0000", 10), ("FWVER=SPG 5.10", 30), ("PROTVER=34.10", 30)] {
        let mut field = text.as_bytes().to_vec();
        field.resize(width, 0);
        out.extend(field);
    }
    out
}
/// CFG-GNSS: GPS, SBAS, Galileo, `BeiDou`, QZSS and GLONASS blocks, all but SBAS enabled on L1.
fn constellations() -> Vec<u8> {
    let mut out = vec![0, 32, 32, 6];
    for (system, enabled) in [(0, 1), (1, 0), (2, 1), (3, 1), (5, 1), (6, 1)] {
        out.extend([system, 4, 12, 0, enabled, 0, 1, 0]);
    }
    out
}

impl Part for GpsUblox {
    fn start(&mut self, ctx: &mut Ctx) {
        self.tx.attach(ctx.soldered_pin("TX"));
        self.rx = ctx.soldered_pin("RX");
        if let (Some(supply), Some(ground)) = (ctx.pin("VCC"), ctx.pin("GND")) {
            ctx.require_power(supply, ground, self.supply_range.0, self.supply_range.1);
        }
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        // configuration in RAM is lost; Betaflight writes nothing else
        self.config.clear();
        self.incoming.clear();
        self.tx.reset(ctx, self.boot_baud);
        self.epochs = 0;
        ctx.cancel(EPOCH);
        if on {
            if let Some(pin) = ctx.soldered_pin("TX") {
                ctx.drive_logic(pin, true); // idle
            }
            ctx.after(500_000_000, EPOCH);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if token == SEND {
            self.tx.on_timer(ctx);
            return;
        }
        self.restart_epochs(ctx);
        self.publish(ctx);
    }
    fn on_serial(&mut self, ctx: &mut Ctx, pin: PinId, byte: SerialByte) {
        if self.rx != Some(pin) {
            return;
        }
        // Flight controllers try all speeds until the module answers, so a mismatch is not worth a finding.
        if !byte.matches(self.tx.baud, false) {
            self.garbled += 1;
        }
        if let Some(value) = byte.heard_at(self.tx.baud, false) {
            self.receive(ctx, value);
        }
    }
    fn describe(&self) -> Value {
        json!({
            "lat": self.lat, "lon": self.lon, "altitude": self.altitude, "velocity": self.velocity, "satellites": self.satellites,
            "fix": self.has_fix(), "baud": self.tx.baud, "rate_hz": 1000 / self.config(key::RATE_MEAS).max(1),
            "nav_pvt": self.config(key::NAV_PVT) > 0, "settings_accepted": self.configured, "settings_refused": self.refused,
            "garbled": self.garbled,
        })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![
            Setting::number("satellites", "Satellites", [0.0, 32.0], 1.0, ""),
            Setting::number("lat", "Latitude", [-90.0, 90.0], 1e-5, "°"),
            Setting::number("lon", "Longitude", [-180.0, 180.0], 1e-5, "°"),
            Setting::number("altitude", "Altitude", [0.0, 5000.0], 1.0, "m"),
        ]
    }
    /// `lat`, `lon`, `altitude`, `satellites` (or `sats`): numbers. `velocity`: north, east, down in m/s. `fix`: true/false.
    /// `position`: `{"lat": .., "lon": .., "altitude": ..}`, every field optional.
    fn set(&mut self, _ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        let bad = || format!("{value} is no value for {key}");
        let within = |value: &Value, limit: f64| value.as_f64().filter(|v| v.abs() <= limit).ok_or_else(bad);
        match key {
            "lat" => self.lat = within(value, 90.0)?,
            "lon" => self.lon = within(value, 180.0)?,
            "altitude" => self.altitude = within(value, 1e5)?,
            "sats" | "satellites" => self.satellites = kit::values::whole(value, 32).ok_or_else(bad)? as u8,
            "fix" => self.fix = value.as_bool().ok_or_else(bad)?,
            "velocity" => {
                let list: Option<Vec<f64>> = value.as_array().ok_or_else(bad)?.iter().map(Value::as_f64).collect();
                self.velocity = list.and_then(|l| l.try_into().ok()).ok_or_else(bad)?;
            }
            "position" => {
                let field = |name: &str, old: f64, limit| value.get(name).map_or(Ok(old), |v| within(v, limit));
                let place =
                    (field("lat", self.lat, 90.0)?, field("lon", self.lon, 180.0)?, field("altitude", self.altitude, 1e5)?);
                (self.lat, self.lon, self.altitude) = place;
            }
            _ => return Err(format!("no setting named {key}")),
        }
        Ok(())
    }
}

pub const GPSUBLOX: Model =
    Model { name: "GpsUblox", roles: &["VCC", "GND", "TX", "RX"], supplies: &[("VCC", "GND")], outputs: &["TX"], ..Model::PLUG };

board::module! { parts: { &GPSUBLOX => |spec| Some(Box::new(GpsUblox::new(spec))) } }
