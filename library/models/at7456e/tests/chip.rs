//! AT7456E driven like Betaflight's `max7456.c`.
#![allow(clippy::unwrap_used)]
use board::{Level, PartSpec};
use serde_json::{Value, json};
use testbench::{Bench, MS, US, part, resistor};

const PINS: [(&str, &str); 16] = [
    ("DVDD", "+5V"),
    ("DGND", "GND"),
    ("AVDD", "+5V"),
    ("AGND", "GND"),
    ("PVDD", "+5V"),
    ("PGND", "GND"),
    ("CS", "CS"),
    ("SCLK", "SCK"),
    ("SDIN", "MOSI"),
    ("SDOUT", "MISO"),
    ("RESET", "NRST"),
    ("VIN", "VIN"),
    ("VOUT", "VOUT"),
    ("LOS", "LOS"),
    ("CLKIN", "X1"),
    ("XFB", "X2"),
];

fn board(pins: &[(&str, &str)], hz: f64, pal: bool) -> Vec<PartSpec> {
    vec![
        part("U6", "AT7456E", "AT7456E", json!({}), pins),
        part("X1", "Crystal", "", json!({ "hz": hz }), &[("OSC1", "X1"), ("OSC2", "X2")]),
        part("CAM1", "Camera", "", json!({ "pal": pal }), &[("VIDEO", "CAM")]),
        part("C1", "Capacitor", "", json!({ "farads": 1e-7 }), &[("1", "CAM"), ("2", "VIN")]),
        part("SCREEN", "Screen", "", json!({}), &[("VIDEO", "VOUT")]),
        resistor("R1", 1e3, "LOS", "+3V3"),
        resistor("R2", 10e3, "NRST", "+5V"),
    ]
}
fn bench_with(parts: Vec<PartSpec>) -> Bench {
    let mut bench = Bench::new(parts);
    bench.drive("+3V3", 3.3);
    bench.drive("+5V", 5.0);
    bench.fabric.set("CAM1", "on", &json!(true)).unwrap();
    bench.wait(60 * MS); // max7456HardwareReset waits 50 ms, plus boot
    bench
}
fn bench(pal: bool) -> Bench {
    bench_with(board(&PINS, 27e6, pal))
}

const OSD_ON: u8 = 0x08;

/// `max7456Init` and `max7456ReInit`; returns VM0.
fn betaflight_init(b: &mut Bench) -> u8 {
    b.transfer(&[0xFF]);
    assert_eq!(b.read_reg(0x0C), 0x1B, "OSDM identifies the chip");
    b.write_reg(0x0A, 1 << 6);
    assert_eq!(b.read_reg(0x0A) & 0x40, 0x40, "CA[8] marks an AT7456E");
    b.write_reg(0x00, 0x02);
    b.wait(200 * US);
    assert_eq!(b.read_reg(0x00) & 0x02, 0);
    let status = b.read_reg(0xA0);
    let mode = if status & 4 == 0 && status & 2 != 0 { 0 } else { 0x40 } | OSD_ON;
    let rows: Vec<u8> = (0x10..=0x1F).flat_map(|row| [row, 0x01]).collect();
    b.transfer(&rows);
    b.write_reg(0x00, mode);
    b.write_reg(0x02, 32 - 2);
    b.write_reg(0x03, 16 + 3);
    b.write_reg(0x01, 0x47);
    mode
}

/// `max7456DrawScreen` for one changed run of text: one transaction, auto-increment, ended by `FFh`.
fn draw(b: &mut Bench, position: u16, text: &[u8], mode: u8) {
    let [high, low] = position.to_be_bytes();
    let mut buffer = vec![0x04, mode | 1, 0x05, high, 0x06, low];
    buffer.extend(text.iter().flat_map(|c| [0x07, *c]));
    buffer.extend([0x07, 0xFF, 0x04, mode]);
    b.transfer(&buffer);
}

#[test]
fn betaflight_puts_text_on_the_picture() {
    let mut b = bench(true);
    let mode = betaflight_init(&mut b);
    assert_eq!(mode, 0x48);
    draw(&mut b, 0, &[0x20; 100], 0);
    draw(&mut b, 31, b"ARMED", 0);
    draw(&mut b, 15 * 30 + 26, b"12.4", 0);
    draw(&mut b, 3 * 30, b"LOW BAT", 0x08 | 0x10); // inverted and blinking
    let state = b.state("U6");
    assert_eq!(state["text"][1], " ARMED");
    assert_eq!(state["text"][3], "LOW BAT");
    assert_eq!(state["text"][15].as_str().unwrap().trim(), "12.4");
    assert_eq!((&state["rows"], &state["columns"], &state["standard"]), (&json!(16), &json!(30), &json!("pal")));
    assert_eq!(state["attributes"][90], json!(0x60));
    assert_eq!(state["attributes"][31], json!(0));
    assert_eq!((&state["offset_x"], &state["offset_y"]), (&json!(-2), &json!(3)));
    assert_eq!(state["brightness"][0], json!([0, 100]));
    assert_eq!((&state["blink_on_ms"], &state["blink_off_ms"]), (&json!(240), &json!(80)));
    assert_eq!(state["font"].as_str().unwrap().len(), 512 * 72);
    // the once-a-second stall check
    b.transfer(&[0xFF]);
    assert_eq!(b.read_reg(0x00), mode);
    assert!(b.fabric.findings().iter().all(|f| !f.kind.name().starts_with("osd")), "{:?}", b.fabric.findings());
}

#[test]
fn single_character_without_auto_increment() {
    let mut b = bench(true);
    betaflight_init(&mut b);
    b.transfer(&[0x04, 0, 0x05, 1, 0x06, 0x10, 0x07, b'X', 0x04, 0]);
    assert_eq!(b.state("U6")["chars"][0x110], json!(b'X'));
    // figure 20: character, then attributes one bit lower
    b.transfer(&[0x04, 0x20]);
    b.transfer(&[0x07, b'Y']);
    assert_eq!(b.transfer(&[0xB0, 0, 0])[1..], [b'Y', 0x40]);
}

#[test]
fn eight_bit_mode_and_byte_streams() {
    let mut b = bench(true);
    betaflight_init(&mut b);
    // the data sheet's own procedure: address, then auto-increment, then single bytes
    b.write_reg(0x05, 0x02); // attribute bytes
    b.write_reg(0x06, 5);
    b.write_reg(0x04, 0x41);
    for byte in [0x80, 0x50, 0xFF] {
        b.transfer(&[byte]);
    }
    assert_eq!(b.read_reg(0x04), 0x40, "FFh ends auto-increment");
    b.write_reg(0x05, 0);
    b.write_reg(0x06, 5);
    b.write_reg(0x07, b'Q');
    let state = b.state("U6");
    assert_eq!((&state["attributes"][5], &state["attributes"][6]), (&json!(0x80), &json!(0x50)));
    assert_eq!(state["chars"][5], json!(b'Q'));
    assert_eq!(b.read_reg(0xB0), b'Q');
}

#[test]
fn clearing_the_display_takes_time() {
    let mut b = bench(true);
    betaflight_init(&mut b);
    draw(&mut b, 0, b"HELLO", 0);
    b.write_reg(0x04, 0x04);
    assert_eq!(b.read_reg(0x04), 0x04);
    b.write_reg(0x07, b'X'); // ignored while clearing
    b.wait(40 * US);
    assert_eq!(b.read_reg(0x04), 0);
    assert_eq!(b.state("U6")["text"][0], "");
    draw(&mut b, 0, b"HELLO", 0);
    b.write_reg(0x04, 0x06); // at the next vertical sync
    assert_eq!(b.state("U6")["text"][0], "HELLO");
    b.wait(21 * MS);
    assert_eq!(b.state("U6")["text"][0], "");
    assert_eq!(b.read_reg(0x04), 0);
}

/// `max7456WriteNvm`, then a read back through the shadow RAM.
#[test]
fn font_upload() {
    let mut b = bench(true);
    betaflight_init(&mut b);
    let before = b.state("U6");
    b.write_reg(0x08, 0xA0);
    assert!(b.found("signal"), "the OSD is still on");
    b.write_reg(0x00, 0);
    let glyph: Vec<u8> = (0..54).map(|v| v * 3).collect();
    b.write_reg(0x09, 0x41);
    for (index, byte) in glyph.iter().enumerate() {
        b.write_reg(0x0A, index as u8);
        b.write_reg(0x0B, *byte);
    }
    b.write_reg(0x08, 0xA0);
    let start = b.fabric.now();
    while b.read_reg(0xA0) & 0x20 != 0 {
        b.wait(50 * US);
    }
    assert!((4 * MS..5 * MS).contains(&(b.fabric.now() - start)));
    let after = b.state("U6");
    assert_eq!(after["font_version"].as_u64().unwrap(), before["font_version"].as_u64().unwrap() + 1);
    let slice = |state: &Value, i: usize| state["font"].as_str().unwrap()[i * 72..(i + 1) * 72].to_string();
    assert_ne!(slice(&after, 0x41), slice(&before, 0x41));
    assert_eq!(slice(&after, 0x42), slice(&before, 0x42));
    assert_eq!(slice(&after, 0x141), slice(&before, 0x141), "the upper half is separate");
    // another character through the shadow, then back
    for (character, expected) in [(0x20, 0x55), (0x41, glyph[7])] {
        b.write_reg(0x09, character);
        b.write_reg(0x0A, 7);
        b.write_reg(0x08, 0x50);
        b.wait(30 * US);
        assert_eq!(b.read_reg(0xC0), expected);
    }
    // it survives a power cycle
    b.drive("+5V", 0.0);
    b.drive("+5V", 5.0);
    assert_eq!(slice(&b.state("U6"), 0x41), slice(&after, 0x41));
}

/// AT7456E only: DMM[7] streams the 54 bytes.
#[test]
fn font_upload_with_auto_increment() {
    let mut b = bench(true);
    b.write_reg(0x09, 0x05);
    b.write_reg(0x0A, 0x40); // character 105h
    b.write_reg(0x04, 0x80);
    for value in 0..54 {
        b.transfer(&[value]);
    }
    assert_eq!(b.read_reg(0x04), 0);
    b.write_reg(0x08, 0xA0);
    b.wait(5 * MS);
    let state = b.state("U6");
    assert_eq!(&state["font"].as_str().unwrap()[0x105 * 72..0x105 * 72 + 8], "AAECAwQF");
}

#[test]
fn a_max7456_has_256_characters() {
    let mut parts = board(&PINS, 27e6, true);
    parts[0].value = "MAX7456EUI+".into();
    let mut b = bench_with(parts);
    b.write_reg(0x0A, 1 << 6);
    assert_eq!(b.read_reg(0x0A), 0);
    assert_eq!(b.state("U6")["font"].as_str().unwrap().len(), 256 * 72);
}

#[test]
fn video_path_and_sync_status() {
    let mut b = bench(false);
    assert_eq!(b.read_reg(0xA0) & 0x67, 0x02, "NTSC, in sync, not busy");
    assert_eq!(b.level("LOS"), Level::Low);
    let seen = |b: &Bench| b.state("SCREEN");
    // OSD off: the picture passes untouched
    assert_eq!(seen(&b)["source"], "CAM1");
    assert_eq!(seen(&b)["overlays"], json!([]));
    assert_eq!(betaflight_init(&mut b), OSD_ON);
    assert_eq!(b.state("U6")["rows"], json!(13));
    assert_eq!(seen(&b)["overlays"], json!(["U6"]));
    let path = seen(&b)["path"].to_string();
    assert!(path.contains("CAM1.VIDEO") && path.contains("U6.VIN") && path.contains("U6.VOUT"), "{path}");
    // camera unplugged: after 32 lines the chip makes its own picture
    b.fabric.set("CAM1", "on", &json!(false)).unwrap();
    assert_eq!(seen(&b), Value::Null);
    b.wait(3 * MS);
    assert_eq!(b.read_reg(0xA0) & 0x07, 0x04);
    assert_eq!(b.level("LOS"), Level::High);
    assert_eq!((&seen(&b)["source"], &seen(&b)["overlays"]), (&json!("U6"), &json!(["U6"])));
    // VM0 bit 0 switches the output buffer off
    b.write_reg(0x00, 0x01);
    assert_eq!(seen(&b), Value::Null);
}

#[test]
fn vsync_runs_at_field_rate() {
    for (pal, fields) in [(true, 50), (false, 60)] {
        let mut pins = PINS.to_vec();
        pins.push(("VSYNC", "VSYNC"));
        let mut parts = board(&pins, 27e6, pal);
        parts.push(resistor("R3", 1e3, "VSYNC", "+3V3"));
        let mut b = bench_with(parts);
        b.edges("VSYNC", Level::Low);
        b.wait(1000 * MS);
        assert_eq!(b.edges("VSYNC", Level::Low).abs_diff(fields), 0);
    }
}

#[test]
fn reset_pin() {
    let mut b = bench(true);
    betaflight_init(&mut b);
    b.drive("NRST", 0.0);
    b.wait(MS);
    assert_eq!(b.read_reg(0x0C), 0);
    assert_eq!(b.state("U6")["state"], "held in reset");
    b.release("NRST");
    b.wait(20 * MS);
    assert_eq!((b.read_reg(0x0C), b.read_reg(0xA0) & 0x40), (0, 0x40));
    assert!(b.found("silent"));
    b.wait(31 * MS);
    assert_eq!((b.read_reg(0x0C), b.read_reg(0x00), b.read_reg(0x02)), (0x1B, 0, 0x20));
}

#[test]
fn missing_supply_or_clock() {
    let screen = |b: &Bench| b.state("SCREEN");
    let mut pins = PINS;
    pins[2].1 = "+5VA"; // AVDD on a rail nobody drives
    let mut b = bench_with(board(&pins, 27e6, true));
    assert_eq!((b.read_reg(0x0C), screen(&b)), (0xFF, Value::Null));

    let mut parts = board(&PINS, 27e6, true);
    parts.remove(1);
    let mut b = bench_with(parts);
    assert_eq!((b.read_reg(0x0C), screen(&b)), (0, Value::Null));
    assert!(b.found("silent"));

    let mut b = bench_with(board(&PINS, 8e6, true));
    betaflight_init(&mut b);
    assert!(b.found("signal"));
    assert_eq!((&screen(&b)["source"], &screen(&b)["overlays"]), (&json!("CAM1"), &json!([])));

    let mut b = bench(true);
    b.drive("+5V", 0.0);
    assert_eq!(screen(&b), Value::Null, "power loss kills the picture");
}

#[test]
fn wiring_faults_silence_it() {
    let osdm = |pins: &[(&str, &str)]| bench_with(board(pins, 27e6, true)).read_reg(0x0C);
    assert_eq!(osdm(&PINS), 0x1B);
    let mut pins = PINS;
    pins[6].1 = "";
    assert_eq!(osdm(&pins), 0xFF, "CS open");
    let mut pins = PINS;
    (pins[7].1, pins[8].1) = ("MOSI", "SCK");
    assert_eq!(osdm(&pins), 0xFF, "clock and data swapped");
}

/// `VM0` bit 2: the text appears and disappears with the next vertical sync, not in the middle of a field.
#[test]
fn text_can_wait_for_the_next_field() {
    let mut b = bench(true);
    let overlays = |b: &Bench| b.state("SCREEN")["overlays"].clone();
    b.write_reg(0x00, 0x40 | 0x04 | OSD_ON);
    assert_eq!((overlays(&b), &b.state("U6")["osd_on"]), (json!([]), &json!(false)));
    b.wait(21 * MS);
    assert_eq!((overlays(&b), &b.state("U6")["osd_on"]), (json!(["U6"]), &json!(true)));
    b.write_reg(0x00, 0x40 | 0x04);
    assert_eq!(overlays(&b), json!(["U6"]));
    b.wait(21 * MS);
    assert_eq!(overlays(&b), json!([]));
    b.write_reg(0x00, 0x40 | OSD_ON);
    assert_eq!(overlays(&b), json!(["U6"]), "without bit 2 at once");
}

/// The MAX7456 needs 4.75 V on every supply, the AT7456E 3.15 V.
#[test]
fn a_max7456_does_not_run_from_3v3() {
    let osdm = |value: &str, volts: f64| {
        let mut parts = board(&PINS, 27e6, true);
        parts[0].value = value.into();
        let mut b = Bench::new(parts);
        b.drive("+5V", volts);
        b.wait(60 * MS);
        b.read_reg(0x0C)
    };
    assert_eq!([osdm("AT7456E", 3.3), osdm("AT7456E", 3.0)], [0x1B, 0xFF]);
    assert_eq!([osdm("MAX7456EUI+", 5.0), osdm("MAX7456EUI+", 4.6), osdm("MAX7456EUI+", 3.3)], [0x1B, 0xFF, 0xFF]);
}

#[test]
fn analog_mistakes_are_reported() {
    let mut pins = PINS.to_vec();
    pins.push(("SAG", "VOUT"));
    assert!(bench_with(board(&pins, 27e6, true)).fabric.findings().is_empty());
    pins[16].1 = "";
    assert!(bench_with(board(&pins, 27e6, true)).found("signal"));
    // the wrong crystal on top of that: two mistakes, two findings
    let bench = bench_with(board(&pins, 8e6, true));
    let said = |what: &str| bench.fabric.findings().iter().any(|finding| finding.message.contains(what));
    assert!(said("SAG is open") && said("runs from 8.000 MHz"), "{:#?}", bench.fabric.findings());
    // camera soldered straight to VIN
    let mut pins = PINS;
    pins[11].1 = "CAM";
    assert!(bench_with(board(&pins, 27e6, true)).found("signal"));
}

/// Pin description: data in on the rising edge, out on the falling edge.
#[test]
fn the_wrong_spi_mode_reads_garbage() {
    let osdm = |mode| {
        let mut b = bench(true);
        b.mode = mode;
        b.read_reg(0x0C)
    };
    assert_eq!([osdm(0), osdm(3)], [0x1B; 2]);
    assert!(osdm(1) != 0x1B && osdm(2) != 0x1B);
}

/// The picture on a screen behind the chip: the letters of its font over the grey of the camera.
#[test]
fn the_picture_shows_the_letters() {
    let mut b = bench(true);
    betaflight_init(&mut b);
    draw(&mut b, 0, &[0x20; 480], 0);
    draw(&mut b, 2 * 30 + 3, b"I", 0);
    draw(&mut b, 2 * 30 + 5, b"I", 0x08); // inverted
    let state = b.state("U6");
    let font = state["font"].as_str().unwrap().as_bytes().to_vec();
    let screen = b.fabric.screen("U6").unwrap().clone();
    // 30 x 16 characters of 12 x 18 pixels
    assert_eq!((screen.width, screen.height), (360, 288));
    let pixel = |cell_x: usize, x: usize, y: usize| screen.rgb[((2 * 18 + y) * 360 + cell_x * 12 + x) * 3];
    // two bits per pixel, so three pixels per letter of the base64 text
    let value = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let mut kinds = [0; 4];
    for y in 0..18 {
        for x in 0..12 {
            let letter = font[usize::from(b'I') * 72 + (y * 12 + x) / 3];
            let kind = value(letter) >> (4 - 2 * ((y * 12 + x) % 3)) & 3;
            kinds[usize::from(kind)] += 1;
            let (plain, inverted) = [(0, 255), (96, 96), (255, 0), (96, 96)][usize::from(kind)];
            assert_eq!((pixel(3, x, y), pixel(5, x, y)), (plain, inverted), "{x}, {y}");
        }
    }
    assert!(kinds[0] > 10 && kinds[2] > 10, "black and white: {kinds:?}");
    assert_eq!(pixel(4, 6, 9), 96, "between them is the camera");
}
