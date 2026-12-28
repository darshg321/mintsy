//! An ExpressLRS/Crossfire receiver: RC channels and link statistics to the flight controller, telemetry back.
//!
//! Compared with the specification of the maker, https://github.com/tbs-fpv/tbs-crsf-spec (crsf.md), by the numbers of the frame types.
//! Frame: address or sync byte, length of the rest, type, payload, CRC-8 (polynomial 0xD5) over type and payload.
use board::{Ctx, Model, Ns, Part, PartSpec, PinId, SerialByte, Setting};
use kit::uart::{Transmitter, supply_range};
use serde_json::{Map, Value, json};

/// `ExpressLRS`. The specification says 416666 baud, one percent less, which no receiver of serial data minds.
const BAUD: u32 = 420_000;
const SYNC: u8 = 0xC8;
const TYPE_LINK_STATISTICS: u8 = 0x14;
const TYPE_RC_CHANNELS: u8 = 0x16;
const SEND: u32 = 1;
const FRAME: u32 = 2;
/// From power to the first frame: the receiver has to boot and find its transmitter.
const BOOT_NS: Ns = 200_000_000;

pub(crate) struct CrsfReceiver {
    supply_range: (f64, f64),
    channels: [f64; 16],
    link: bool,
    quality: u8,
    rssi_dbm: u8,
    rate_hz: f64,
    tx: Transmitter,
    rx: Option<PinId>,
    /// Half-received telemetry frame.
    incoming: Vec<u8>,
    telemetry: Map<String, Value>,
    telemetry_frames: u64,
    telemetry_errors: u64,
    frames: u64,
}

pub(crate) fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0, |crc, byte| (0..8).fold(crc ^ byte, |c, _| if c & 0x80 != 0 { c << 1 ^ 0xD5 } else { c << 1 }))
}

pub(crate) fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![SYNC, payload.len() as u8 + 2, kind];
    bytes.extend(payload);
    bytes.push(crc8(&bytes[2..]));
    bytes
}

/// 16 channels of 11 bits, least significant bit first. 992 is centre, 1.6 counts per microsecond.
pub(crate) fn pack_channels(microseconds: &[f64; 16]) -> [u8; 22] {
    let mut bytes = [0; 22];
    for (n, us) in microseconds.iter().enumerate() {
        let ticks = ((us - 1500.0) * 1.6 + 992.0).round().clamp(0.0, 2047.0) as u32;
        for bit in 0..11 {
            let at = n * 11 + bit;
            bytes[at / 8] |= ((ticks >> bit & 1) as u8) << (at % 8);
        }
    }
    bytes
}

impl CrsfReceiver {
    pub fn new(spec: &PartSpec) -> Self {
        let mut channels = [1000.0; 16];
        channels[0] = 1500.0;
        channels[1] = 1500.0;
        channels[3] = 1500.0;
        Self {
            // small ELRS receivers have a 3.3 V regulator behind the 5 V pad and still work from 3.6 V or so
            supply_range: supply_range(spec, 3.5, 6.0),
            channels,
            link: true,
            quality: 100,
            rssi_dbm: 50,
            rate_hz: spec.param_f64("rate_hz", 150.0).clamp(25.0, 1000.0),
            tx: Transmitter::new(BAUD, SEND),
            rx: None,
            incoming: Vec::new(),
            telemetry: Map::new(),
            telemetry_frames: 0,
            telemetry_errors: 0,
            frames: 0,
        }
    }

    fn link_statistics(&self) -> [u8; 10] {
        let (rssi, quality) = if self.link { (self.rssi_dbm, self.quality) } else { (130, 0) };
        let snr = if self.link { 10 } else { 0 };
        // uplink RSSI of both antennas, quality, SNR, active antenna, RF mode (4 = 150 Hz), TX power (3 = 100 mW),
        // then the same for the downlink
        [rssi, rssi, quality, snr, 0, 4, 3, rssi, quality, snr]
    }

    fn receive(&mut self, value: u8) {
        self.incoming.push(value);
        let Some(length) = self.incoming.get(1).copied().map(usize::from) else { return };
        if !(2..=62).contains(&length) {
            self.incoming.remove(0); // not the start of a frame, look at the next byte
            return;
        }
        if self.incoming.len() < length + 2 {
            return;
        }
        let bytes = std::mem::take(&mut self.incoming);
        if crc8(&bytes[2..=length]) != bytes[length + 1] {
            self.telemetry_errors += 1;
            return;
        }
        self.telemetry_frames += 1;
        let payload = &bytes[3..=length];
        let int = |at: usize, size: usize| {
            payload.get(at..at + size).map_or(0, |b| b.iter().fold(0_i64, |v, b| v << 8 | i64::from(*b)))
        };
        let signed = |at: usize, size: usize| {
            let shift = 64 - 8 * size as u32;
            int(at, size) << shift >> shift
        };
        let (name, value) = match bytes[2] {
            0x02 => (
                "gps",
                json!({
                    "lat": signed(0, 4) as f64 / 1e7, "lon": signed(4, 4) as f64 / 1e7, "speed_kmh": int(8, 2) as f64 / 10.0,
                    "heading_deg": int(10, 2) as f64 / 100.0, "altitude_m": int(12, 2) - 1000, "satellites": int(14, 1),
                }),
            ),
            0x08 => (
                "battery",
                json!({ "volts": signed(0, 2) as f64 / 10.0, "amps": signed(2, 2) as f64 / 10.0, "mah": int(4, 3), "percent": int(7, 1) }),
            ),
            0x1E => {
                let degrees = |at| (signed(at, 2) as f64 / 1e4).to_degrees();
                ("attitude", json!({ "pitch_deg": degrees(0), "roll_deg": degrees(2), "yaw_deg": degrees(4) }))
            }
            0x21 => {
                let text: String = payload.iter().take_while(|b| **b != 0).map(|b| char::from(*b)).collect();
                ("flight_mode", json!(text))
            }
            _ => return,
        };
        self.telemetry.insert(name.into(), value);
    }
}

impl Part for CrsfReceiver {
    fn start(&mut self, ctx: &mut Ctx) {
        self.tx.attach(ctx.soldered_pin("TX"));
        self.rx = ctx.soldered_pin("RX");
        if let (Some(supply), Some(ground)) = (ctx.pin("VCC"), ctx.pin("GND")) {
            ctx.require_power(supply, ground, self.supply_range.0, self.supply_range.1);
            for pin in ["TX", "RX"].iter().filter_map(|n| ctx.pin(n)).collect::<Vec<_>>() {
                ctx.limit_volts(pin, -0.3, 3.9);
            }
        }
        if let Some(rx) = self.rx {
            ctx.listen(rx, BAUD, false);
        }
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.tx.reset(ctx, BAUD);
        self.incoming.clear();
        self.telemetry.clear();
        ctx.cancel(FRAME);
        if on {
            if let Some(pin) = ctx.soldered_pin("TX") {
                ctx.drive_logic(pin, true); // idle
            }
            ctx.after(BOOT_NS, FRAME);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if token == SEND {
            self.tx.on_timer(ctx);
            return;
        }
        ctx.after((1e9 / self.rate_hz) as Ns, FRAME);
        if self.tx.queued() > 0 {
            return;
        }
        self.frames += 1;
        // without a link the receiver stops sending channels, which is what triggers the failsafe
        if self.link {
            self.tx.send(ctx, frame(TYPE_RC_CHANNELS, &pack_channels(&self.channels)));
        }
        if self.frames.is_multiple_of((self.rate_hz / 10.0).max(1.0) as u64) {
            self.tx.send(ctx, frame(TYPE_LINK_STATISTICS, &self.link_statistics()));
        }
    }
    fn on_serial(&mut self, _ctx: &mut Ctx, pin: PinId, byte: SerialByte) {
        if self.rx == Some(pin) {
            self.receive(byte.value);
        }
    }
    fn describe(&self) -> Value {
        let stick = |channel: usize| ((self.channels[channel] - 1500.0) / 5.0).round() / 100.0;
        let is_on = |aux: usize| self.channels[aux + 3] > 1500.0;
        json!({
            "roll": stick(0), "pitch": stick(1), "throttle": (self.channels[2] - 1000.0) / 1000.0, "yaw": stick(3),
            "aux1": is_on(1), "aux2": is_on(2), "aux3": is_on(3), "aux4": is_on(4),
            "channels": self.channels, "link": self.link, "quality": self.quality, "rate_hz": self.rate_hz, "frames": self.frames,
            "telemetry": self.telemetry, "telemetry_frames": self.telemetry_frames, "telemetry_errors": self.telemetry_errors,
        })
    }
    fn settings(&self) -> Vec<Setting> {
        let stick = |key: &'static str, name: &'static str| Setting::number(key, name, [-1.0, 1.0], 0.01, "");
        vec![
            Setting::switch("link", "Radio link"),
            stick("roll", "Stick: roll"),
            stick("pitch", "Stick: pitch"),
            Setting::number("throttle", "Stick: throttle", [0.0, 1.0], 0.01, ""),
            stick("yaw", "Stick: yaw"),
            Setting::switch("aux1", "Switch aux1"),
            Setting::switch("aux2", "Switch aux2"),
            Setting::switch("aux3", "Switch aux3"),
            Setting::switch("aux4", "Switch aux4"),
        ]
    }
    /// `channels`: list in microseconds. `roll`, `pitch`, `yaw`: -1 to 1, `throttle`: 0 to 1 (channel order AETR).
    /// `aux1`..`aux12`: microseconds, or true/false for a switch. `link`: true/false, or `{"quality": 0-100, "rssi_dbm": -50}`.
    fn set(&mut self, _ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        let number = value.as_f64().or(value.as_bool().map(|b| if b { 2000.0 } else { 1000.0 }));
        let bad = || format!("{value} is no value for {key}");
        let stick = |low: f64| value.as_f64().filter(|v| (low..=1.0).contains(v)).ok_or_else(bad);
        match key {
            "channels" => {
                let list = value.as_array().filter(|l| l.len() <= 16).ok_or_else(bad)?;
                let list: Option<Vec<f64>> = list.iter().map(|v| v.as_f64().filter(|v| (800.0..=2200.0).contains(v))).collect();
                for (channel, us) in self.channels.iter_mut().zip(list.ok_or_else(bad)?) {
                    *channel = us;
                }
            }
            "roll" => self.channels[0] = 1500.0 + 500.0 * stick(-1.0)?,
            "pitch" => self.channels[1] = 1500.0 + 500.0 * stick(-1.0)?,
            "throttle" => self.channels[2] = 1000.0 + 1000.0 * stick(0.0)?,
            "yaw" => self.channels[3] = 1500.0 + 500.0 * stick(-1.0)?,
            "rate_hz" => self.rate_hz = value.as_f64().filter(|v| (25.0..=1000.0).contains(v)).ok_or_else(bad)?,
            "link" => {
                if let Some(link) = value.as_bool() {
                    self.link = link;
                } else {
                    let field = |name| value.get(name).and_then(Value::as_f64);
                    let quality = field("quality").filter(|q| (0.0..=100.0).contains(q)).ok_or_else(bad)?;
                    (self.link, self.quality) = (quality > 0.0, quality as u8);
                    if let Some(dbm) = field("rssi_dbm") {
                        self.rssi_dbm = dbm.abs().min(130.0) as u8;
                    }
                }
            }
            _ => {
                let aux = key.strip_prefix("aux").and_then(|n| n.parse::<usize>().ok()).filter(|n| (1..=12).contains(n));
                let aux = aux.ok_or_else(|| format!("no setting named {key}"))?;
                self.channels[aux + 3] = number.filter(|v| (800.0..=2200.0).contains(v)).ok_or_else(bad)?;
            }
        }
        Ok(())
    }
}

pub const CRSFRECEIVER: Model = Model {
    name: "CrsfReceiver",
    roles: &["VCC", "GND", "TX", "RX"],
    supplies: &[("VCC", "GND")],
    outputs: &["TX"],
    ..Model::PLUG
};

board::module! { parts: { &CRSFRECEIVER => |spec| Some(Box::new(CrsfReceiver::new(spec))) } }
