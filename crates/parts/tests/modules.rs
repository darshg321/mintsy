//! Plug-in modules on a real fabric, talked to the way Betaflight does.
mod common;
use board::{Fabric, I2cResult, Ns, Wave};
use common::betaflight::{
    bitbang_wave, crsf_channels, crsf_frame, crsf_frames, decode_samples, erpm, frame_wave, sample_step, tramp, ubx, ubx_frames,
    valset,
};
use common::{Uart, board, codes, message, pin, powered, state};
use serde_json::{Value, json};

const MS: Ns = 1_000_000;

// ---- ESC ---------------------------------------------------------------------------------------------------
const QUAD: [&str; 3] = [
    "U4 MCU VSS=GND PC6=/MTR1 PC7=/MTR2 PC8=/MTR3 PC9=/MTR4 PA2=/CURR",
    "BAT1 Battery POS=/V_ESC NEG=GND volts:7.4 ohms:0.02",
    "ESC1 Esc4in1 VBAT=/V_ESC GND=GND M1=/MTR1 M2=/MTR2 M3=/MTR3 M4=/MTR4 CURR=/CURR pole_pairs:6 kv:8000 amps_scale:0.04",
];
const MOTORS: [&str; 4] = ["PC6", "PC7", "PC8", "PC9"];

/// One loop of a bidirectional `DShot600` flight controller: send, let go of the pins, sample the answers.
fn motor_loop(fabric: &mut Fabric, values: [u16; 4]) -> [Option<u16>; 4] {
    let start = fabric.now();
    let pins = MOTORS.map(|m| pin(fabric, m));
    for (pin, value) in pins.iter().zip(values) {
        fabric.send_wave(*pin, bitbang_wave(start, value, 600));
    }
    // the output DMA ends with the 17th symbol; its interrupt turns the port around
    let listening = start + 28_333 + 1_500;
    fabric.advance_to(listening);
    for pin in pins {
        fabric.drive(pin, 3.3, 40e3);
    }
    let answers = pins.map(|pin| {
        let sample = |n: usize| listening + (n as f64 * sample_step(600)) as Ns;
        let one_by_one = decode_samples(|n| fabric.sample(pin, sample(n)) == board::Level::High);
        let burst = fabric.wave_between(pin, sample(0), sample(140));
        assert_eq!(burst.and_then(|w: std::rc::Rc<Wave>| decode_samples(|n| w.level_at(sample(n)))), one_by_one);
        one_by_one
    });
    fabric.advance_to(start + 125_000);
    answers
}
fn motors(fabric: &Fabric) -> Vec<Value> {
    state(fabric, "ESC1")["motors"].as_array().expect("motors").clone()
}

#[test]
fn bidirectional_dshot_reports_the_real_speed() {
    let mut fabric = board(&QUAD);
    assert!(motor_loop(&mut fabric, [1000; 4]).iter().all(|a| *a == Some(0xFFF)), "answers at once, standing still");
    for _ in 0..800 {
        motor_loop(&mut fabric, [1000; 4]);
    }
    assert_eq!(motors(&fabric)[0]["rpm"], json!(0.0), "not armed: it never saw zero throttle");
    for _ in 0..8 * 350 {
        motor_loop(&mut fabric, [0; 4]);
    }
    assert_eq!(state(&fabric, "ESC1")["armed"], json!(true));
    let mut answers = [None; 4];
    for _ in 0..8 * 400 {
        answers = motor_loop(&mut fabric, [100, 500, 1047, 2047]);
    }
    let mut last = 0.0;
    for (n, (motor, answer)) in motors(&fabric).iter().zip(answers).enumerate() {
        let rpm = motor["rpm"].as_f64().expect("rpm");
        let measured = f64::from(erpm(answer.expect("telemetry"))) / 6.0;
        assert!((measured - rpm).abs() <= rpm * 0.01 + 20.0, "motor {}: {measured} vs {rpm}", n + 1);
        assert!(rpm > last, "more throttle, more speed");
        last = rpm;
        assert_eq!((&motor["checksum_errors"], &motor["shape_errors"]), (&json!(0), &json!(0)));
    }
    let amps = state(&fabric, "ESC1")["amps"].as_f64().expect("amps");
    assert!(last > 35_000.0 && last < 47_000.0 && amps > 5.0, "{last} rpm, {amps} A");
    let sense = fabric.volts(pin(&fabric, "PA2")).expect("current sense");
    assert!((sense - amps * 0.04).abs() < 0.01, "{sense} V at {amps} A");
    assert!(fabric.volts(pin(&fabric, "PC6")).is_some());
    let battery = state(&fabric, "BAT1");
    assert!((battery["amps"].as_f64().expect("amps") - amps).abs() < 0.3, "the battery delivers it: {battery}");
    // the signal goes away: motors stop
    fabric.advance_to(fabric.now() + 600 * MS);
    assert_eq!(motors(&fabric)[3]["rpm"], json!(0.0));
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
}

#[test]
fn commands_reverse_a_motor_and_switch_on_extended_telemetry() {
    let mut fabric = board(&QUAD);
    for _ in 0..8 * 350 {
        motor_loop(&mut fabric, [0; 4]);
    }
    for _ in 0..5 {
        motor_loop(&mut fabric, [21, 0, 0, 0]);
    }
    assert_eq!(motors(&fabric)[0]["reversed"], json!(false), "five times is not enough");
    for _ in 0..6 {
        motor_loop(&mut fabric, [21, 0, 0, 0]);
    }
    let reversed: Vec<Value> = motors(&fabric).iter().map(|m| m["reversed"].clone()).collect();
    assert_eq!(reversed, [true, false, false, false]);
    // Betaflight sends the request ten times and looks for exactly 0xE00 while doing so
    let answers: Vec<_> = (0..10).map(|_| motor_loop(&mut fabric, [13; 4])[0]).collect();
    assert_eq!(answers.last(), Some(&Some(0xE00)), "{answers:03X?}");
    let mut seen = Vec::new();
    for _ in 0..410 {
        let value = motor_loop(&mut fabric, [0; 4])[2].expect("telemetry");
        if value & 0x100 == 0 {
            seen.push(value >> 8);
        }
    }
    seen.sort_unstable();
    assert_eq!(seen, [0x2, 0x4, 0x6, 0xE], "temperature, voltage, current, state");
}

#[test]
fn a_plain_esc_signal_works_and_noise_is_counted() {
    let mut fabric = board(&QUAD);
    let motor = pin(&fabric, "PC6");
    for n in 0..400_u64 {
        fabric.advance_to(n * MS);
        fabric.send_wave(motor, frame_wave(n * MS, 0, false, 300, false));
    }
    assert_eq!(motors(&fabric)[0]["signal"], json!("DShot300"));
    assert_eq!(motors(&fabric)[0]["replies"], json!(0));
    fabric.send_wave(motor, Wave { start: 0, length: 1_000_000, idle_high: false, edges: vec![(0, true), (500_000, false)] });
    assert_eq!(motors(&fabric)[0]["shape_errors"], json!(1));
    assert!(message(&fabric, "signal").contains("M1"));
}

#[test]
fn a_module_on_the_wrong_supply_stays_off() {
    let camera = |range: &str| {
        let camera = format!("CAM1 AnalogCamera VCC=+BATT GND=GND VIDEO=/V {range}");
        board(&["U4 MCU VSS=GND", "P1 Battery POS=+BATT NEG=GND volts:8", &camera])
    };
    assert!(powered(&camera(""), "CAM1"));
    let five_volts_only = camera("volts_min:4.5 volts_max:5.5");
    assert!(!powered(&five_volts_only, "CAM1"));
    assert!(message(&five_volts_only, "limits").contains("CAM1.VCC"));
}

#[test]
fn an_esc_without_battery_stays_silent() {
    let mut fabric = board(&QUAD);
    fabric.set("BAT1", "connected", &json!(false)).expect("setting");
    assert_eq!(motor_loop(&mut fabric, [0; 4]), [None; 4]);
    assert_eq!(codes(&fabric), ["silent"]);
}

// ---- receiver ----------------------------------------------------------------------------------------------
const RECEIVER: [&str; 3] = [
    "U4 MCU VSS=GND PC12=/RECEIVER_RX PD2=/RECEIVER_TX",
    "P1 Battery POS=+5V NEG=GND volts:5",
    "RX1 CrsfReceiver VCC=+5V GND=GND TX=/RECEIVER_TX RX=/RECEIVER_RX",
];

#[test]
fn sticks_arrive_as_crsf_channels() {
    let mut fabric = board(&RECEIVER);
    let uart = Uart::new(&mut fabric, "PC12", "PD2", 420_000);
    fabric.set("RX1", "roll", &json!(-1)).expect("setting");
    fabric.set("RX1", "throttle", &json!(0.25)).expect("setting");
    fabric.set("RX1", "aux1", &json!(true)).expect("setting");
    fabric.set("RX1", "aux12", &json!(1234)).expect("setting");
    uart.listen(&mut fabric, 200 * MS);
    let frames = crsf_frames(&uart.listen(&mut fabric, 1000 * MS));
    let channels: Vec<_> = frames.iter().filter(|f| f.0 == 0x16).collect();
    assert!((149..=151).contains(&channels.len()), "{} frames in a second", channels.len());
    let us = crsf_channels(&channels[0].1);
    for (n, expected) in [(0, 1000.0), (1, 1500.0), (2, 1250.0), (3, 1500.0), (4, 2000.0), (5, 1000.0), (15, 1234.0)] {
        assert!((us[n] - expected).abs() < 1.5, "channel {}: {} us", n + 1, us[n]);
    }
    let link = &frames.iter().find(|f| f.0 == 0x14).expect("link statistics").1;
    assert_eq!((link.len(), link[0], link[2]), (10, 50, 100));

    fabric.set("RX1", "link", &json!(false)).expect("setting");
    uart.listen(&mut fabric, 10 * MS);
    let frames = crsf_frames(&uart.listen(&mut fabric, 500 * MS));
    assert!(frames.iter().all(|f| f.0 == 0x14 && f.1[2] == 0), "no channels without a link: {frames:?}");
    assert!((4..=6).contains(&frames.len()), "{frames:?}");
    assert!(fabric.set("RX1", "roll", &json!(7)).is_err() && fabric.set("RX1", "aux13", &json!(1500)).is_err());
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
}

#[test]
fn telemetry_reaches_the_radio() {
    let mut fabric = board(&RECEIVER);
    let uart = Uart::new(&mut fabric, "PC12", "PD2", 420_000);
    // battery: 7.4 V, 1.5 A, 300 mAh, 80 percent
    uart.send(&mut fabric, &crsf_frame(0x08, &[0, 74, 0, 15, 0, 0x01, 0x2C, 80]));
    uart.send(&mut fabric, &crsf_frame(0x21, b"ANGL\0"));
    let half_a_radian = 5000_i16.to_be_bytes();
    uart.send(&mut fabric, &crsf_frame(0x1E, &[0xEC, 0x78, half_a_radian[0], half_a_radian[1], 0, 0]));
    let telemetry = state(&fabric, "RX1")["telemetry"].clone();
    assert_eq!(telemetry["battery"], json!({ "volts": 7.4, "amps": 1.5, "mah": 300, "percent": 80 }));
    assert_eq!(telemetry["flight_mode"], json!("ANGL"));
    // charging: the current is a signed number
    uart.send(&mut fabric, &crsf_frame(0x08, &[0, 74, 0xFF, 0xF6, 0, 0, 0, 80]));
    assert_eq!(state(&fabric, "RX1")["telemetry"]["battery"]["amps"], json!(-1.0));
    let roll = telemetry["attitude"]["roll_deg"].as_f64().expect("roll");
    assert!((roll - 28.65).abs() < 0.01 && telemetry["attitude"]["pitch_deg"].as_f64().expect("pitch") < 0.0);
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
}

#[test]
fn receiver_wiring_mistakes_are_explained() {
    let swapped = "RX1 CrsfReceiver VCC=+5V GND=GND TX=/RECEIVER_RX RX=/RECEIVER_TX";
    let mut fabric = board(&[RECEIVER[0], RECEIVER[1], swapped]);
    let uart = Uart::new(&mut fabric, "PC12", "PD2", 420_000);
    assert_eq!(uart.listen(&mut fabric, 300 * MS), [0_u8; 0]);
    let text = message(&fabric, "conflict");
    assert!(text.contains("RX1.TX") && text.contains("PC12"), "{text}");

    let mut fabric = board(&RECEIVER);
    let uart = Uart::new(&mut fabric, "PC12", "PD2", 115_200);
    uart.send(&mut fabric, &crsf_frame(0x21, b"ACRO\0"));
    assert!(message(&fabric, "signal").contains("420000"));
    assert_eq!(state(&fabric, "RX1")["telemetry"], json!({}));
}

// ---- GPS ---------------------------------------------------------------------------------------------------
/// `gpsConfigureUblox` for an M10: find the baud rate, change it, configure with VALSET, poll and set CFG-GNSS.
/// Returns the UART at the final speed.
fn configure_gps(fabric: &mut Fabric, wanted: u32) -> Uart {
    let version = |fabric: &mut Fabric, uart: &Uart| {
        uart.send(fabric, &ubx(0x0A, 0x04, &[]));
        let frames = ubx_frames(&uart.listen(fabric, 330 * MS));
        frames.into_iter().find(|f| (f.0, f.1) == (0x0A, 0x04)).map(|f| f.2)
    };
    let mut uart = Uart::new(fabric, "PB6", "PB7", wanted);
    let mut answer = None;
    for baud in [wanted, 9600, 19200, 38400, 57600, 115_200, 230_400] {
        uart.baud = baud;
        answer = (0..3).find_map(|_| version(fabric, &uart));
        if answer.is_some() {
            break;
        }
    }
    let answer = answer.expect("the module answers at one of the speeds");
    let hardware = std::str::from_utf8(&answer[30..38]).expect("text");
    assert_eq!(u32::from_str_radix(hardware, 16), Ok(0x000A_0000), "M10 in ubloxVersionMap");
    uart.send(
        fabric,
        match wanted {
            230_400 => b"$PUBX,41,1,0003,0001,230400,0*1C\r\n",
            115_200 => b"$PUBX,41,1,0003,0001,115200,0*1E\r\n",
            _ => panic!("no sentence for {wanted}"),
        },
    );
    uart.baud = wanted;
    uart.listen(fabric, 1000 * MS);
    let acknowledged = |fabric: &mut Fabric, uart: &Uart, frame: &[u8]| {
        uart.send(fabric, frame);
        let frames = ubx_frames(&uart.listen(fabric, 100 * MS));
        assert!(frames.contains(&(0x05, 0x01, vec![frame[2], frame[3]])), "no ACK for {frame:02X?} in {frames:02X?}");
        frames
    };
    let rate = |hz: u16| valset(&[(0x3021_0001, &(1000 / hz).to_le_bytes()), (0x3021_0002, &[1, 0]), (0x2021_0003, &[1])]);
    acknowledged(fabric, &uart, &rate(1));
    let quiet = [0x2091_00BB, 0x2091_00B1, 0x2091_00C5, 0x2091_00CA, 0x2091_00C0, 0x2091_00AC_u32];
    acknowledged(fabric, &uart, &valset(&quiet.map(|key| (key, &[0_u8][..]))));
    acknowledged(fabric, &uart, &valset(&[(0x2011_0021, &[8]), (0x2011_001C, &[0])]));
    let sbas: [(u32, &[u8]); 4] = [(0x1036_0002, &[1]), (0x1036_0003, &[1]), (0x1036_0004, &[1]), (0x5036_0006, &[0; 8])];
    acknowledged(fabric, &uart, &valset(&sbas));
    acknowledged(fabric, &uart, &valset(&[(0x2091_0007, &[1])]));
    for old in [0x02, 0x03, 0x12] {
        acknowledged(fabric, &uart, &ubx(0x06, 0x01, &[0x01, old, 0])); // POSLLH, STATUS and VELNED off
    }
    acknowledged(fabric, &uart, &valset(&[(0x2091_0016, &[5])]));
    acknowledged(fabric, &uart, &rate(10));
    let frames = acknowledged(fabric, &uart, &ubx(0x06, 0x3E, &[]));
    let blocks = &frames.iter().find(|f| (f.0, f.1) == (0x06, 0x3E)).expect("constellations").2;
    assert_eq!(blocks.len(), 4 + 8 * usize::from(blocks[3]));
    acknowledged(fabric, &uart, &ubx(0x06, 0x3E, blocks));
    uart
}
const GPS: [&str; 3] = [
    "U4 MCU VSS=GND PB6=/GPS_RX PB7=/GPS_TX",
    "P1 Battery POS=+5V NEG=GND volts:5",
    "GPS1 GpsUblox VCC=+5V GND=GND TX=/GPS_TX RX=/GPS_RX lat:51.4779 lon:-0.0015 sats:12",
];

#[test]
fn the_gps_goes_through_betaflights_setup_and_reports_position() {
    for wanted in [115_200, 230_400] {
        let mut fabric = board(&GPS);
        let uart = configure_gps(&mut fabric, wanted);
        fabric.set("GPS1", "velocity", &json!([3.0, -4.0, 0.5])).expect("setting");
        uart.listen(&mut fabric, 20 * MS);
        let frames = ubx_frames(&uart.listen(&mut fabric, 1000 * MS));
        let solutions: Vec<_> = frames.iter().filter(|f| (f.0, f.1) == (0x01, 0x07)).map(|f| &f.2).collect();
        assert!((9..=11).contains(&solutions.len()), "{} solutions in a second at {wanted} baud", solutions.len());
        let sats: Vec<_> = frames.iter().filter(|f| (f.0, f.1) == (0x01, 0x35)).collect();
        assert!(sats.len() == 2 && sats[0].2.len() == 8 + 12 * 12, "{}", sats.len());
        let pvt = solutions[5];
        let int = |at: usize| i32::from_le_bytes(pvt[at..at + 4].try_into().expect("4 bytes"));
        assert_eq!((pvt.len(), pvt[20], pvt[21] & 1, pvt[23]), (92, 3, 1, 12), "3D fix with 12 satellites");
        assert_eq!((int(24), int(28), int(36)), (-15_000, 514_779_000, 20_000));
        assert_eq!((int(48), int(52), int(56), int(60)), (3000, -4000, 500, 5000));
        assert_eq!(int(64) / 100_000, 306, "course over ground");
        assert_eq!(int(0) - i32::from_le_bytes(solutions[4][0..4].try_into().expect("4 bytes")), 100, "10 Hz");
        fabric.set("GPS1", "sats", &json!(3)).expect("setting");
        uart.listen(&mut fabric, 200 * MS);
        let frames = ubx_frames(&uart.listen(&mut fabric, 200 * MS));
        assert!(frames.iter().filter(|f| f.1 == 0x07).all(|f| f.2[20] == 0), "three satellites are no fix");
        // as many as the setting allows, all of them over the horizon
        fabric.set("GPS1", "sats", &json!(32)).expect("setting");
        let frames = ubx_frames(&uart.listen(&mut fabric, 1000 * MS));
        let sky = &frames.iter().rfind(|f| f.1 == 0x35 && f.2[5] == 32).expect("a list of all").2;
        assert!((0..32).all(|n| (15..85).contains(&sky[8 + 12 * n + 3])), "{sky:?}");
        assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
    }
}

#[test]
fn a_fresh_gps_speaks_nmea_and_refuses_nonsense() {
    let mut fabric = board(&GPS);
    let uart = Uart::new(&mut fabric, "PB6", "PB7", 115_200);
    let text = String::from_utf8(uart.listen(&mut fabric, 1200 * MS)).expect("plain text");
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with("$GNRMC,120000.50,A,5128.67400,N,00000.09000,W,"), "{lines:?}");
    assert!(lines[1].starts_with("$GNGGA,120000.50,5128.67400,N,00000.09000,W,1,12,"), "{lines:?}");
    for line in lines {
        let (body, sum) = line.trim_start_matches('$').split_once('*').expect("checksum");
        assert_eq!(format!("{:02X}", body.bytes().fold(0, |s, b| s ^ b)), sum);
    }
    uart.send(&mut fabric, &ubx(0x06, 0x24, &[0; 36]));
    let frames = ubx_frames(&uart.listen(&mut fabric, 100 * MS));
    assert_eq!(frames, [(0x05, 0x00, vec![0x06, 0x24])], "an M10 has no CFG-NAV5");
}

// ---- compass -----------------------------------------------------------------------------------------------
#[test]
fn the_compass_answers_betaflights_driver() {
    let mut fabric = board(&[
        "U4 MCU VSS=GND PB10=/SCL PB11=/SDA",
        "P1 Battery POS=+3.3V NEG=GND volts:3.3",
        "R19 Resistor 1=+3.3V 2=/SCL ohms:2200",
        "R20 Resistor 1=+3.3V 2=/SDA ohms:2200",
        "MAG1 Qmc5883l VCC=+3.3V GND=GND SCL=/SCL SDA=/SDA heading:90",
    ]);
    let [scl, sda] = ["PB10", "PB11"].map(|n| Some(pin(&fabric, n)));
    let write = |fabric: &mut Fabric, register: u8, value: u8| {
        assert_eq!(fabric.i2c_start(scl, sda, 0x0D, false), I2cResult::Ack);
        assert!(fabric.i2c_write(scl, register) && fabric.i2c_write(scl, value));
        fabric.i2c_stop(scl);
    };
    let read = |fabric: &mut Fabric, register: u8, count: usize| -> Vec<u8> {
        assert_eq!(fabric.i2c_start(scl, sda, 0x0D, false), I2cResult::Ack);
        fabric.i2c_write(scl, register);
        assert_eq!(fabric.i2c_start(scl, sda, 0x0D, true), I2cResult::Ack);
        let bytes = (0..count).map(|_| fabric.i2c_read(scl)).collect();
        fabric.i2c_stop(scl);
        bytes
    };
    // qmc5883lDetect: soft reset, chip id, standby
    write(&mut fabric, 0x0A, 0x80);
    fabric.advance_to(20 * MS);
    assert_eq!((read(&mut fabric, 0x0D, 1), read(&mut fabric, 0x09, 1)), (vec![0xFF], vec![0]));
    // qmc5883Init: continuous, 200 Hz, 8 G
    write(&mut fabric, 0x0B, 0x01);
    write(&mut fabric, 0x09, 0x1D);
    assert_eq!(read(&mut fabric, 0x06, 1), [0], "no sample yet");
    fabric.advance_to(26 * MS);
    assert_eq!(read(&mut fabric, 0x06, 1), [1], "data ready after 5 ms, nothing skipped");
    let data = read(&mut fabric, 0x00, 6);
    let axis = |n: usize| i16::from_le_bytes([data[2 * n], data[2 * n + 1]]);
    // the names of its settings are those of every magnetometer (DESIGN.md, "Settings of sensors")
    fabric.set("MAG1", "field_ut", &json!([0, 0, 50])).expect("setting");
    fabric.set("MAG1", "heading", &json!(90)).expect("setting");
    // facing east, north is to the left: 20 uT = 0.2 G = 600 counts
    assert!(axis(0).abs() < 5 && (axis(1) - 600).abs() < 5 && (axis(2) + 1350).abs() < 5, "{data:?}");
    assert_eq!(read(&mut fabric, 0x06, 1), [0], "reading clears data ready");
    // DOR, table 15: a sample was lost because nobody read the one before it
    fabric.advance_to(46 * MS);
    assert_eq!(read(&mut fabric, 0x06, 1), [5]);
    read(&mut fabric, 0x00, 6);
    assert_eq!(read(&mut fabric, 0x06, 1), [0]);
    assert_eq!(fabric.i2c_start(scl, sda, 0x1E, false), I2cResult::Nack, "that would be a HMC5883L");
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
}

// ---- video -------------------------------------------------------------------------------------------------
/// Camera, OSD chip and transmitter as on the Mini-Air.
const VIDEO: [&str; 13] = [
    "U4 MCU VSS=GND PA0=/VTX_RX PB0=/OSD_CS PC10=/OSD_SCK PB5=/OSD_SDI PB4=/OSD_SDO",
    "P1 Battery POS=+5V NEG=GND volts:5",
    "CAM1 AnalogCamera VCC=+5V GND=GND VIDEO=/CAM_VID pal:true",
    "R11 Resistor 1=/CAM_VID 2=GND ohms:75",
    "C17 Capacitor 1=/VIN 2=/CAM_VID farads:1e-7",
    "U6 AT7456E DVDD=+5V AVDD=+5V PVDD=+5V DGND=GND AGND=GND PGND=GND CS=/OSD_CS SCLK=/OSD_SCK SDIN=/OSD_SDI SDOUT=/OSD_SDO \
     RESET=+5V VIN=/VIN VOUT=/VOUT CLKIN=/X1 XFB=/X2",
    "X1 Crystal OSC1=/X1 OSC2=/X2 hz:27e6",
    "C16 Capacitor 1=/OUT_AC 2=/VOUT farads:22e-6",
    "R10 Resistor 1=/OSD_VID 2=/OUT_AC ohms:75",
    "VTX1 VtxTramp VCC=+5V GND=GND VIDEO=/OSD_VID DATA=/VTX_RX",
    "R70 Resistor 1=/OSD_CS 2=+5V ohms:10e3",
    "R71 Resistor 1=/OSD_SCK 2=GND ohms:10e3",
    "R72 Resistor 1=/OSD_SDI 2=GND ohms:10e3",
];

#[test]
fn the_picture_can_be_followed_from_the_lens_to_the_air() {
    let mut fabric = board(&VIDEO);
    fabric.advance_to(100 * MS);
    let picture = state(&fabric, "VTX1")["transmitting"].clone();
    assert_eq!((&picture["source"], &picture["pal"]), (&json!("CAM1"), &json!(true)), "{picture}");
    let path: Vec<&str> = picture["path"].as_array().expect("path").iter().filter_map(Value::as_str).collect();
    let hops = [
        "CAM1.VIDEO",
        "/CAM_VID",
        "C17",
        "/VIN",
        "U6.VIN",
        "U6.VOUT",
        "/VOUT",
        "C16",
        "/OUT_AC",
        "R10",
        "/OSD_VID",
        "VTX1.VIDEO",
    ];
    assert_eq!(path, hops);
    fabric.set("CAM1", "pal", &json!(false)).expect("setting");
    assert_eq!(state(&fabric, "VTX1")["transmitting"]["pal"], json!(false));
}

#[test]
fn the_video_transmitter_speaks_tramp_on_one_wire() {
    let mut fabric = board(&VIDEO);
    let wire = Uart::new(&mut fabric, "PA0", "PA0", 9600);
    let ask = |fabric: &mut Fabric, command: u8, parameter: u16| -> Vec<u8> {
        wire.send(fabric, &tramp(command, parameter));
        wire.listen(fabric, 200 * MS)
    };
    let word = |frame: &[u8], at: usize| u16::from_le_bytes([frame[at], frame[at + 1]]);
    let limits = ask(&mut fabric, b'r', 0);
    assert_eq!((limits.len(), limits[1], limits[14]), (16, b'r', tramp_sum(&limits)));
    assert!(word(&limits, 2) >= 5000 && word(&limits, 4) <= 6000 && word(&limits, 6) == 600);
    assert_eq!(ask(&mut fabric, b'F', 5740), [0_u8; 0], "commands are not answered");
    ask(&mut fabric, b'P', 200);
    ask(&mut fabric, b'I', 1);
    let status = ask(&mut fabric, b'v', 0);
    assert_eq!((word(&status, 2), word(&status, 4), status[7], word(&status, 8)), (5740, 200, 0, 200));
    ask(&mut fabric, b'I', 0);
    let status = ask(&mut fabric, b'v', 0);
    assert_eq!((status[7], word(&status, 8)), (1, 0), "pit mode");
    assert_ne!(word(&ask(&mut fabric, b's', 0), 6), 0, "a temperature of zero would read as an echo");
    let mut broken = tramp(b'F', 5800);
    broken[14] ^= 1;
    wire.send(&mut fabric, &broken);
    assert_eq!(state(&fabric, "VTX1")["frequency_mhz"], json!(5740));
    assert_eq!(codes(&fabric), ["signal"]);
    assert!(powered(&fabric, "VTX1"));
}
fn tramp_sum(frame: &[u8]) -> u8 {
    frame[1..14].iter().fold(0, |sum, b| sum.wrapping_add(*b))
}
