//! What a working Mini-Air does. Every fact looks at what the firmware says and, where there is one, at what the chip
//! model saw, so that neither side can pass alone.
use crate::boards;
use board::{Finding, Severity};
use e2e::{FirmwareView, Outcome, SLIDERS, TILT_DEG};
use serde_json::Value;

type Fact = (&'static str, fn(&Outcome) -> bool);

pub const FACTS: &[Fact] = &[
    ("5 V rail", |o| within(o.volts("+5V"), 4.5, 5.25)),
    ("3.3 V rail", |o| within(o.volts("+3.3V"), 3.2, 3.4)),
    ("gyro supply", |o| within(o.volts("/ICM_3V3"), 3.2, 3.4)),
    ("runs from flash", |o| o.mcu["boot"] == "flash" && o.state() == "running" && o.lockup.is_none()),
    ("168 MHz from the crystal", |o| {
        o.mcu["clock"]["hse_hz"] == 8_000_000 && o.mcu["hclk_hz"] == 168_000_000 && says(o, "status", "CLK=168MHz (PLLP-HSE)")
    }),
    ("answers over USB", |o| firmware(o, |f| f.variant == "BTFL" && f.board.board == "MINIAIR")),
    ("gyro", |o| {
        let chip = o.part("U2");
        let set_up = chip["gyro_odr_hz"] == 8000.0 && chip["gyro_range_dps"] == 2000.0 && chip["samples"].as_u64() > Some(1000);
        set_up
            && firmware(o, |f| {
                f.gyro() == "ICM42688P" && f.sensors.acc_name() == "ICM42688P" && !f.blockers().contains(&"NOGYRO")
            })
    }),
    ("gyro interrupt", |o| line(o, "GYRO:").is_some_and(|l| l.contains("locked"))),
    ("attitude", |o| {
        let roll = |view: &Option<FirmwareView>| view.as_ref().map(|f| f64::from(f.attitude.roll_deg).abs());
        within(roll(&o.firmware), 0.0, 1.0) && within(roll(&o.stirred), TILT_DEG - 2.0, TILT_DEG + 2.0)
    }),
    ("barometer", |o| {
        let climb = o.stirred.as_ref().zip(o.firmware.as_ref()).map(|(b, a)| b.altitude.altitude_cm - a.altitude.altitude_cm);
        o.part("U1")["measurements"].as_u64() > Some(50)
            && climb > Some(3000)
            && firmware(o, |f| f.sensors.baro_name() == "BMP280")
    }),
    ("compass", |o| {
        o.part("MAG1")["reads"].as_u64() > Some(100) && firmware(o, |f| f.sensors.mag_name() == "QMC5883L" && f.imu.mag != [0; 3])
    }),
    ("blackbox flash", |o| {
        o.part("U7")["jedec_id"] == "EF4018" && says(o, "flash_info", "totalSize=16777216 JEDEC ID=0x00ef4018")
    }),
    ("OSD chip", |o| o.part("U6")["osd_on"] == true && line(o, "OSD:").is_some_and(|l| l.contains("MAX7456 (30 x 13)"))),
    ("OSD text in the video", |o| {
        let video = &o.part("VTX1")["transmitting"];
        video["source"] == "CAM1" && video["overlays"] == serde_json::json!(["U6"]) && !osd_text(o).trim().is_empty()
    }),
    ("battery voltage", |o| {
        let real = o.part("BAT1")["terminal_volts"].as_f64();
        real.is_some_and(|v| v > 1.0 && firmware(o, |f| (f64::from(f.analog.volts) - v).abs() <= 0.02 * v))
    }),
    ("receiver", |o| {
        let roll = |view: &Option<FirmwareView>| view.as_ref().and_then(|f| f.channels.first().copied());
        roll(&o.firmware).is_some_and(|us| us.abs_diff(1500) <= 2) && roll(&o.stirred).is_some_and(|us| us.abs_diff(1750) <= 2)
    }),
    ("telemetry to the receiver", |o| {
        o.part("RX1")["telemetry_errors"] == 0 && o.part("RX1")["telemetry_frames"].as_u64() > Some(100)
    }),
    ("GPS", |o| {
        let (lat, lon) = (o.part("GPS1")["lat"].as_f64().unwrap_or(0.0), o.part("GPS1")["lon"].as_f64().unwrap_or(0.0));
        let near = |raw: i32, real: f64| (f64::from(raw) * 1e-7 - real).abs() < 1e-5;
        firmware(o, |f| f.gps.fix && f.gps.satellites >= 10 && near(f.gps.latitude, lat) && near(f.gps.longitude, lon))
    }),
    ("motors", |o| {
        // DShot values run from 48 to 2047 for 1000 to 2000 us
        let wanted = |slider: u16| f64::from(slider - 1000) / 1000.0;
        let turns = |n: usize, slider: u16| {
            let motor = &o.esc_driven["motors"][n];
            let clean = motor["checksum_errors"] == 0 && motor["shape_errors"] == 0;
            clean && motor["throttle"].as_f64().is_some_and(|t| (t - wanted(slider)).abs() < 0.005)
        };
        let resting = |n: usize| o.part("ESC1")["motors"][n]["value"] == 0;
        SLIDERS.iter().enumerate().all(|(n, slider)| resting(n) && turns(n, *slider))
    }),
    ("VTX control", |o| o.part("VTX1")["commands"].as_u64() > Some(0) && o.part("VTX1")["errors"] == 0),
];

pub fn within(value: Option<f64>, low: f64, high: f64) -> bool {
    value.is_some_and(|v| (low..=high).contains(&v))
}
fn firmware(o: &Outcome, holds: impl Fn(&FirmwareView) -> bool) -> bool {
    o.firmware.as_ref().is_some_and(holds)
}
fn says(o: &Outcome, command: &str, text: &str) -> bool {
    o.cli.get(command).is_some_and(|answer| answer.contains(text))
}
/// The line of `status` that starts like this.
pub fn line<'a>(o: &'a Outcome, start: &str) -> Option<&'a str> {
    o.cli.get("status")?.lines().find(|line| line.starts_with(start))
}
/// What the OSD chip draws, as far as it is letters.
pub fn osd_text(o: &Outcome) -> String {
    let rows = o.part("U6")["text"].as_array().cloned().unwrap_or_default();
    rows.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")
}

/// The board can do everything except `lost`, and those it cannot do.
pub fn assert_lost(o: &Outcome, lost: &[&str]) {
    for name in lost {
        assert!(FACTS.iter().any(|(fact, _)| fact == name), "no fact called '{name}'");
    }
    let broken: Vec<&str> = FACTS.iter().filter(|(_, holds)| !holds(o)).map(|(name, _)| *name).collect();
    let wanted: Vec<&str> = FACTS.iter().map(|(name, _)| *name).filter(|name| lost.contains(name)).collect();
    assert_eq!(broken, wanted, "left: what does not work; right: what this fault should break\n{}", o.page());
}

/// Warnings and errors this board has and the healthy one has not.
pub fn new_findings(o: &Outcome) -> Vec<&Finding> {
    let healthy = boards::healthy().unwrap();
    let known = |f: &Finding| healthy.checks.iter().chain(&healthy.findings).any(|k| k.code == f.code && k.refs == f.refs);
    o.checks.iter().chain(&o.findings).filter(|f| f.severity > Severity::Info && !known(f)).collect()
}

/// Somebody reading the new findings is led to `culprit`, in these words, and to nothing else.
pub fn assert_blamed(o: &Outcome, culprits: &[&str], words: &[&str]) {
    let new = new_findings(o);
    let list: Vec<String> = new.iter().map(|f| format!("{:?} {} {:?}: {}", f.severity, f.code, f.refs, f.message)).collect();
    let names = |f: &Finding, name: &str| f.refs.iter().any(|r| r == name) && f.message.contains(name);
    let explained = new.iter().any(|f| names(f, culprits[0]) && words.iter().all(|w| f.message.contains(w)));
    assert!(explained, "no finding names {} with the words {words:?}: {list:#?}", culprits[0]);
    let stray: Vec<_> =
        new.iter().zip(&list).filter(|(f, _)| !culprits.iter().any(|c| names(f, c))).map(|(_, text)| text).collect();
    assert!(stray.is_empty(), "findings that blame something else than {culprits:?}: {stray:#?}");
}
