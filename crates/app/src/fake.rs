//! A stand-in board for work on the page: plausible voltages, video, motors and bus traffic without a CPU.
use crate::signal_path::wired_path;
use crate::sim::Sim;
use crate::video::{CHAR_BYTES, COLUMNS};
use board::{BoardSpec, Level, NetId, Ns, PartId, PartSpec, SerialByte, TraceEvent, VideoSignal, Wave};
use serde_json::{Map, Value, json};
use std::rc::Rc;

pub struct FakeSim {
    spec: BoardSpec,
    now: Ns,
    settings: Map<String, Value>,
    usb: Vec<u8>,
    trace: Option<Vec<TraceEvent>>,
}

impl FakeSim {
    pub fn new(spec: BoardSpec) -> Self {
        Self { spec, now: 0, settings: Map::new(), usb: Vec::new(), trace: None }
    }
    fn setting(&self, part: &str, key: &str) -> Option<&Value> {
        self.settings.get(&format!("{part}.{key}"))
    }
    fn model(&self, model: &str) -> Option<&PartSpec> {
        self.spec.parts.iter().find(|p| p.model == model)
    }
    fn battery(&self) -> f64 {
        let Some(battery) = self.model("Battery") else { return 0.0 };
        if self.setting(&battery.reference, "connected") == Some(&json!(false)) {
            return 0.0;
        }
        self.setting(&battery.reference, "volts").and_then(Value::as_f64).unwrap_or(7.4)
    }
    fn usb_volts(&self) -> f64 {
        let plugged = self.model("UsbHost").is_some_and(|u| self.setting(&u.reference, "connected") != Some(&json!(false)));
        if plugged { 5.0 } else { 0.0 }
    }
    fn five_volts(&self) -> f64 {
        if self.battery() > 6.5 { 5.0 } else { (self.usb_volts() - 0.4).max(0.0) }
    }
    fn is_on(&self) -> bool {
        self.five_volts() > 3.5
    }
    fn net_volts(&self, net: &str) -> Option<f64> {
        let high = |on: bool| if on { 3.3 } else { 0.0 };
        let name = net.trim_start_matches('/');
        let blink = self.now / 500_000_000 % 2 == 0;
        match name {
            "GND" => Some(0.0),
            "+BATT" => Some(self.battery()),
            "VBUS" => Some(self.usb_volts()),
            "+5V" => Some(self.five_volts()),
            _ if !self.is_on() || name.starts_with("unconnected") => None,
            _ if name.starts_with("+3") => Some(3.3),
            "LED1" => Some(high(blink)),
            _ if name.ends_with("_CS") || matches!(name, "SCL" | "SDA" | "NRST") || name.ends_with("TX") => Some(3.3),
            _ if name.starts_with("ADC") => Some(1.2),
            _ if name.starts_with("Net-") => Some(1.6),
            _ => Some(0.0),
        }
    }
    fn state_of(&self, part: &PartSpec) -> Value {
        let seconds = self.now as f64 / 1e9;
        let video = VideoSignal {
            source: self.model("AnalogCamera").map_or_default(|c| c.reference.clone()),
            pal: true,
            overlays: self.model("AT7456E").map(|c| c.reference.clone()).into_iter().collect(),
            path: Vec::new(),
        };
        let wired = wired_path(&self.spec).is_some_and(|p| p.stops_at.is_none());
        match part.model.as_str() {
            "ICM42688P" => json!({
                "gyro_dps": self.setting(&part.reference, "gyro_dps"),
                "accel_g": self.setting(&part.reference, "accel_g"),
                "odr_hz": 8000,
            }),
            "AT7456E" => json!({
                "state": "ready", "chars": screen(seconds), "attributes": vec![0; 480], "font": base64(&font()),
                "blink_on_ms": 500, "blink_off_ms": 500, "background_percent": 0,
            }),
            "VtxTramp" => {
                json!({ "transmitting": (self.is_on() && wired).then_some(video), "frequency_mhz": 5800, "power_mw": 25 })
            }
            "Esc4in1" => {
                let motors: Vec<Value> = (0..4)
                    .map(|m| {
                        let throttle = 0.05 + 0.02 * (seconds + f64::from(m)).sin();
                        json!({ "throttle": throttle, "rpm": (throttle * 50_000.0).round() })
                    })
                    .collect();
                json!({ "motors": motors })
            }
            "Battery" => {
                json!({ "volts": self.setting(&part.reference, "volts").and_then(Value::as_f64).unwrap_or(7.4), "connected": self.battery() > 0.0 })
            }
            "UsbHost" => json!({ "connected": self.usb_volts() > 0.0 }),
            "CrsfReceiver" => json!({
                "channels": self.setting(&part.reference, "channels").cloned().unwrap_or(json!(vec![1500; 16])),
                "link": self.setting(&part.reference, "link").cloned().unwrap_or(json!(true)),
            }),
            "Led" => json!({ "lit": self.is_on() && self.now / 500_000_000 % 2 == 0 }),
            "Switch" => json!({ "closed": self.setting(&part.reference, "closed").cloned().unwrap_or(json!(false)) }),
            _ => json!({}),
        }
    }
    fn net(&self, name: &str) -> Option<NetId> {
        self.spec.nets.iter().position(|n| n.trim_start_matches('/') == name).map(|i| NetId(i as u32))
    }

    /// One gyro read per 125 us, a motor frame, and receiver bytes now and then.
    fn record(&mut self, until: Ns) {
        let mut events = Vec::new();
        let gyro = self.spec.parts.iter().position(|p| p.model == "ICM42688P").map(|i| PartId(i as u32));
        let (select, motor, receiver) = (self.net("ICM_CS"), self.net("MTR1"), self.net("RECEIVER_TX"));
        for start in (self.now.next_multiple_of(125_000)..until).step_by(125_000) {
            if let (Some(gyro), Some(select)) = (gyro, select) {
                events.push(TraceEvent::Level { ns: start, net: select, level: Level::Low });
                for byte in 0..13_u64 {
                    let miso = if byte == 0 { 0 } else { (start / 1000 + byte * 37) as u8 };
                    events.push(TraceEvent::Spi {
                        ns: start + 500 + byte * 800,
                        part: gyro,
                        mosi: if byte == 0 { 0x9F } else { 0xFF },
                        miso,
                    });
                }
                events.push(TraceEvent::Level { ns: start + 500 + 13 * 800, net: select, level: Level::High });
            }
            if let Some(net) = motor.filter(|_| start % 250_000 == 0) {
                // DShot600: 16 bits of 1.67 us
                let edges = (0..16_u32).flat_map(|bit| {
                    [(bit * 1670, true), (bit * 1670 + if 0x8C31 >> (15 - bit) & 1 == 1 { 1250 } else { 625 }, false)]
                });
                let wave = Rc::new(Wave { start, length: 26_720, idle_high: false, edges: edges.collect() });
                events.push(TraceEvent::Wave { ns: start, net, wave });
            }
            if let Some(net) = receiver.filter(|_| start % 4_000_000 == 0) {
                let frame = [0xC8, 0x18, 0x16, 0xE0, 0x03, 0x1F, 0x58, 0xC0];
                events.extend(frame.iter().enumerate().map(|(i, byte)| TraceEvent::Serial {
                    ns: start + i as Ns * 23_810,
                    net,
                    byte: SerialByte::new(*byte, 420_000),
                }));
            }
        }
        if let Some(trace) = &mut self.trace {
            trace.extend(events);
        }
    }
}

impl Sim for FakeSim {
    fn run_for(&mut self, ns: Ns) -> Result<(), String> {
        if self.trace.is_some() {
            self.record(self.now + ns);
        }
        self.now += ns;
        Ok(())
    }
    fn now(&self) -> Ns {
        self.now
    }
    fn describe(&mut self) -> Value {
        let nets: Map<_, _> = self.spec.nets.iter().map(|n| (n.clone(), json!({ "volts": self.net_volts(n) }))).collect();
        let parts: Map<_, _> = self
            .spec
            .parts
            .iter()
            .map(|p| {
                let needs_power = p.reference.starts_with('U') || p.external;
                let part = json!({ "model": p.model, "external": p.external, "powered": !needs_power || self.is_on(), "state": self.state_of(p) });
                (p.reference.clone(), part)
            })
            .collect();
        let findings = json!([
            { "severity": "error", "code": "gate-overvoltage", "refs": ["Q1"], "first_ns": 0, "count": 1,
              "message": "Q1 has its gate tied to ground, so the full battery voltage sits between gate and source. Above 12 V it is destroyed: never connect more than two cells." },
            { "severity": "warning", "code": "capacitor-voltage", "refs": ["C11", "+BATT"], "first_ns": 0, "count": 1,
              "message": "C11 is rated 6.3 V and sits across +BATT at 7.4 V. It can fail short across the battery." },
            { "severity": "info", "code": "no-model", "refs": ["X1"], "first_ns": 0, "count": 3, "message": "X1 has no simulation model; its pins float." },
        ]);
        json!({ "name": self.spec.name, "time_ns": self.now, "nets": nets, "parts": parts, "findings": findings })
    }
    fn status(&self) -> Value {
        let status = json!({ "state": "running", "hclk_hz": 168_000_000, "vdd": 3.3, "boot": "flash", "resets": { "PowerOn": 1 }, "firmware": "none, made-up values" });
        self.spec.processors.iter().map(|name| (name.clone(), status.clone())).collect()
    }
    fn set(&mut self, part: &str, key: &str, value: &Value) -> Result<(), String> {
        if !self.spec.parts.iter().any(|p| p.reference == part) {
            return Err(format!("no part {part}"));
        }
        self.settings.insert(format!("{part}.{key}"), value.clone());
        Ok(())
    }
    fn usb_send(&mut self, data: &[u8]) {
        self.usb.extend_from_slice(data); // answers with an echo
    }
    fn usb_take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.usb)
    }
    fn usb_ready(&mut self) -> bool {
        self.is_on() && self.usb_volts() > 4.0
    }
    fn set_trace(&mut self, on: bool) {
        self.trace = on.then(Vec::new);
    }
    fn take_trace(&mut self) -> Vec<TraceEvent> {
        self.trace.as_mut().map_or_default(std::mem::take)
    }
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    // The font is a multiple of three bytes, so no padding is needed.
    let word = |c: &[u8]| c.iter().fold(0_u32, |word, byte| word << 8 | u32::from(*byte));
    bytes.chunks(3).flat_map(|c| [18, 12, 6, 0].map(|shift| DIGITS[(word(c) >> shift & 63) as usize] as char)).collect()
}

/// A few flight values, as text in the display memory.
fn screen(seconds: f64) -> Vec<u8> {
    let mut screen = vec![b' '; 16 * COLUMNS];
    let mut put = |row: usize, column: usize, text: &str| {
        let at = row * COLUMNS + column;
        screen[at..at + text.len()].copy_from_slice(text.as_bytes());
    };
    put(1, 2, "7.4V");
    put(1, 22, "LQ 99");
    put(7, 13, "-+-");
    put(8, 11, "DISARMED");
    put(14, 2, &format!("{:02}:{:02}", seconds as u64 / 60, seconds as u64 % 60));
    put(14, 21, "SAT 12");
    screen
}

/// 5 by 7 letters doubled to 10 by 14, white with a black outline.
fn font() -> Vec<u8> {
    const GLYPHS: &[(char, [u8; 7])] = &[
        ('0', [14, 17, 19, 21, 25, 17, 14]),
        ('1', [4, 12, 4, 4, 4, 4, 14]),
        ('2', [14, 17, 1, 2, 4, 8, 31]),
        ('3', [31, 2, 4, 2, 1, 17, 14]),
        ('4', [2, 6, 10, 18, 31, 2, 2]),
        ('5', [31, 16, 30, 1, 1, 17, 14]),
        ('6', [6, 8, 16, 30, 17, 17, 14]),
        ('7', [31, 1, 2, 4, 8, 8, 8]),
        ('8', [14, 17, 17, 14, 17, 17, 14]),
        ('9', [14, 17, 17, 15, 1, 2, 12]),
        ('A', [14, 17, 17, 31, 17, 17, 17]),
        ('D', [28, 18, 17, 17, 17, 18, 28]),
        ('E', [31, 16, 16, 30, 16, 16, 31]),
        ('I', [14, 4, 4, 4, 4, 4, 14]),
        ('L', [16, 16, 16, 16, 16, 16, 31]),
        ('M', [17, 27, 21, 21, 17, 17, 17]),
        ('Q', [14, 17, 17, 17, 21, 18, 13]),
        ('R', [30, 17, 17, 30, 20, 18, 17]),
        ('S', [15, 16, 16, 14, 1, 1, 30]),
        ('T', [31, 4, 4, 4, 4, 4, 4]),
        ('V', [17, 17, 17, 17, 17, 10, 4]),
        ('.', [0, 0, 0, 0, 0, 12, 12]),
        (':', [0, 12, 12, 0, 12, 12, 0]),
        ('-', [0, 0, 0, 31, 0, 0, 0]),
        ('+', [0, 4, 4, 31, 4, 4, 0]),
    ];
    let mut font = vec![0x55; 256 * CHAR_BYTES];
    for (character, rows) in GLYPHS {
        let ink = |x: i32, y: i32| {
            let (column, row) = ((x - 1).div_euclid(2), (y - 2).div_euclid(2));
            (0..5).contains(&column) && (0..7).contains(&row) && rows[row as usize] >> (4 - column) & 1 == 1
        };
        for y in 0..18_i32 {
            for x in 0..12_i32 {
                let near = (-1..=1).any(|dx| (-1..=1).any(|dy| ink(x + dx, y + dy)));
                let pair = if ink(x, y) { 0b10 } else { u8::from(!near) };
                let at = *character as usize * CHAR_BYTES + (y * 3 + x / 4) as usize;
                let shift = 6 - x % 4 * 2;
                font[at] = font[at] & !(3 << shift) | pair << shift;
            }
        }
    }
    font
}
