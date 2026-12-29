//! Bytes as edges and edges as bytes where the two worlds meet: several data lines, shift registers and buffers on the
//! bus of a hardware SPI port, characters made of edges and the other way round, and wiring mistakes.
#![allow(clippy::unwrap_used)]
use board::{Level, Ns, PinEvent, PinId, SerialByte};
use serde_json::json;
use std::fmt::Write;
use testbench::{Bench, MS, part, resistor};

const FLASH: [(&str, &str); 8] = [
    ("VCC", "+3V3"),
    ("GND", "GND"),
    ("CS", "CS"),
    ("CLK", "SCK"),
    ("DI", "MOSI"),
    ("DO", "MISO"),
    ("WP", "IO2"),
    ("HOLD", "IO3"),
];
const LINES: [&str; 4] = ["MOSI", "MISO", "IO2", "IO3"];

fn set(b: &mut Bench, net: &str, high: bool) {
    let pin = b.pin(net);
    b.fabric.drive(pin, if high { 3.3 } else { 0.0 }, 30.0);
}
/// Mode 0 at 20 MHz over one, two or four lines, most significant bit on the highest line.
fn send(b: &mut Bench, byte: u8, lines: usize) {
    for group in 0..8 / lines {
        for (lane, net) in LINES.iter().enumerate().take(lines) {
            set(b, net, byte >> (8 - (group + 1) * lines + lane) & 1 != 0);
        }
        b.wait(25);
        set(b, "SCK", true);
        b.wait(25);
        set(b, "SCK", false);
    }
}
fn receive(b: &mut Bench, lines: usize) -> u8 {
    // with one line the chip answers on the second
    let nets = if lines == 1 { &LINES[1..2] } else { &LINES[..lines] };
    for net in nets {
        b.release(net);
    }
    let mut byte = 0;
    for _ in 0..8 / lines {
        b.wait(25);
        for net in nets.iter().rev() {
            assert_ne!(b.level(net), Level::Floating, "nobody drives {net}");
            byte = byte << 1 | u8::from(b.level(net) == Level::High);
        }
        set(b, "SCK", true);
        b.wait(25);
        set(b, "SCK", false);
    }
    byte
}

fn flash(contents: &[u8]) -> Bench {
    let mut b = Bench::new(vec![part("U3", "W25Q128", "W25Q128JVSIQ", json!({}), &FLASH)]);
    b.fabric.contents("U3").unwrap()[0x1200..0x1200 + contents.len()].copy_from_slice(contents);
    b.drive("+3V3", 3.3);
    b.wait(20 * MS);
    set(&mut b, "SCK", false);
    b
}

/// The timing diagrams of 8.2 in the data sheet: instruction, address, dummy clocks and data, each on its number of lines.
#[test]
fn a_flash_answers_on_two_and_four_lines() {
    let data = [0xA5, 0x3C, 0x01, 0xFE, 0x80];
    let mut b = flash(&data);
    // instruction, lines for address and mode, bytes after the address, lines for data
    for (opcode, address_lines, more, data_lines) in
        [(0x03, 1, 0, 1), (0x0B, 1, 1, 1), (0x3B, 1, 1, 2), (0x6B, 1, 1, 4), (0xBB, 2, 1, 2), (0xEB, 4, 3, 4)]
    {
        b.drive("CS", 0.0);
        send(&mut b, opcode, 1);
        for byte in [0x00, 0x12, 0x00].into_iter().chain([0xF0, 0, 0].into_iter().take(more)) {
            send(&mut b, byte, address_lines);
        }
        for net in LINES {
            b.release(net);
        }
        let got: Vec<u8> = data.iter().map(|_| receive(&mut b, data_lines)).collect();
        b.drive("CS", 3.3);
        assert_eq!(got, data, "{opcode:02X}h");
        b.wait(100);
    }
    assert!(b.fabric.findings().is_empty(), "{:?}", b.fabric.findings());
}

/// The same from an SPI port that has four data lines and sends whole bytes, as an ESP32 does.
#[test]
fn a_quad_port_reads_a_flash() {
    let data = [0xA5, 0x3C, 0x01, 0xFE, 0x80];
    let mut b = flash(&data);
    let sck = Some(b.pin("SCK"));
    let lines = LINES.map(|net| Some(b.pin(net)));
    let read = |b: &mut Bench, lines: [Option<PinId>; 4], data_lanes: u8| -> Vec<u8> {
        b.drive("CS", 0.0);
        b.fabric.spi_transfer(sck, lines[0], lines[1], 0xEB, 40_000_000, 0);
        for byte in [0x00, 0x12, 0x00, 0xF0] {
            b.fabric.spi_lanes(sck, lines, byte, 4, false, 40_000_000, 0);
        }
        b.fabric.spi_clocks(sck, lines, 1, 40_000_000, 0);
        b.fabric.spi_clocks(sck, lines, 3, 40_000_000, 0);
        let got = data.iter().map(|_| b.fabric.spi_lanes(sck, lines, 0, data_lanes, true, 40_000_000, 0)).collect();
        b.drive("CS", 3.3);
        got
    };
    assert_eq!(read(&mut b, lines, 4), data);
    assert!(b.fabric.findings().is_empty(), "{:?}", b.fabric.findings());
    assert_ne!(read(&mut b, lines, 2), data, "the chip sends on four");
    let finding = b.fabric.findings().iter().find(|f| f.kind.name() == "signal").unwrap().text();
    assert!(finding.contains("2 data lines") && finding.contains("4 data lines"), "{finding}");
    let mut b = flash(&data);
    let [d, q, wp, hold] = lines;
    assert_ne!(read(&mut b, [d, q, hold, wp], 4), data);
    assert!(b.fabric.findings()[0].text().contains("other lines"), "{:?}", b.fabric.findings());
}

#[test]
fn a_flash_takes_a_page_on_four_lines() {
    let mut b = flash(&[]);
    b.drive("CS", 0.0);
    send(&mut b, 0x06, 1);
    b.drive("CS", 3.3);
    b.wait(100);
    b.drive("CS", 0.0);
    for byte in [0x32, 0x00, 0x30, 0x00] {
        send(&mut b, byte, 1);
    }
    let page: Vec<u8> = (0..=255).map(|n: u8| n.wrapping_mul(37)).collect();
    for byte in &page {
        send(&mut b, *byte, 4);
    }
    b.drive("CS", 3.3);
    b.wait(4 * MS);
    assert_eq!(b.fabric.contents("U3").unwrap()[0x3000..0x3100], page);
    assert!(b.fabric.findings().is_empty(), "{:?}", b.fabric.findings());
}

/// Programming guide, "SPI interface": until FDUPSPI is set the chip answers on MOSI, which the master has to let go.
#[test]
fn a_half_duplex_chip_answers_on_its_input() {
    let pins =
        [("VCC", "+3V3"), ("VL", "+3V3"), ("GND", "GND"), ("SS", "CS"), ("SCLK", "SCK"), ("MOSI", "MOSI"), ("MISO", "MISO")];
    let more = [("XI", "XI"), ("XO", "XO"), ("RES", "+3V3")];
    let mut b = Bench::new(vec![part("U5", "MAX3421E", "", json!({}), &[&pins[..], &more[..]].concat())]);
    b.drive("+3V3", 3.3);
    b.mode = 0;
    set(&mut b, "SCK", false);
    b.drive("CS", 0.0);
    send(&mut b, 18 << 3, 1);
    b.release("MOSI");
    let mut answer = 0;
    for _ in 0..8 {
        b.wait(25);
        answer = answer << 1 | u8::from(b.level("MOSI") == Level::High);
        set(&mut b, "SCK", true);
        b.wait(25);
        set(&mut b, "SCK", false);
    }
    b.drive("CS", 3.3);
    assert_eq!(answer, 0x13, "revision");
    // the same through a hardware port with one bidirectional pin
    let [sck, mosi] = ["SCK", "MOSI"].map(|net| Some(b.pin(net)));
    b.drive("CS", 0.0);
    b.fabric.spi_transfer(sck, mosi, None, 18 << 3, 10_000_000, 0);
    assert_eq!(b.fabric.spi_transfer(sck, None, mosi, 0, 10_000_000, 0), 0x13);
    b.drive("CS", 3.3);
    let codes: Vec<_> = b.fabric.findings().iter().map(|f| f.kind.name()).filter(|code| code.starts_with("spi")).collect();
    assert!(codes.is_empty(), "{codes:?}");
}

const SHIFT_OUT: [(&str, &str); 12] = [
    ("VCC", "+3V3"),
    ("GND", "GND"),
    ("SER", "MOSI"),
    ("SRCLK", "SCK"),
    ("RCLK", "LATCH"),
    ("SRCLR", "+3V3"),
    ("OE", "GND"),
    ("QA", "QA"),
    ("QB", "QB"),
    ("QG", "QG"),
    ("QH", "QH"),
    ("QHS", "CHAIN"),
];

/// A 74HC595, a second one behind it, a 74HC165 and a flash on one hardware SPI port.
#[test]
fn shift_registers_work_on_a_hardware_spi_port() {
    let second = SHIFT_OUT.map(|(name, net)| match name {
        "SER" => (name, "CHAIN"),
        "QA" => (name, "PA"),
        "QB" => (name, "PB"),
        "QG" => (name, "PG"),
        "QH" => (name, "PH"),
        "QHS" => (name, ""),
        _ => (name, net),
    });
    // H is the first bit out: SN74HC165, function table and logic diagram
    let inputs =
        [("A", "+3V3"), ("B", "GND"), ("C", "GND"), ("D", "+3V3"), ("E", "GND"), ("F", "+3V3"), ("G", "GND"), ("H", "+3V3")];
    let rest =
        [("VCC", "+3V3"), ("GND", "GND"), ("SER", "GND"), ("CLKINH", "GND"), ("SHLD", "LOAD"), ("CLK", "SCK"), ("QH", "MISO")];
    let logic = |reference: &str, function: &str, pins: &[(&str, &str)]| {
        part(reference, "Logic", "", json!({ "family": "HC", "function": function }), pins)
    };
    let mut flash = FLASH;
    (flash[5].1, flash[6].1, flash[7].1) = ("DO", "+3V3", "+3V3");
    let mut b = Bench::new(vec![
        logic("U1", "595", &SHIFT_OUT),
        logic("U2", "595", &second),
        logic("U4", "165", &[&inputs[..], &rest[..]].concat()),
        part("U3", "W25Q128", "W25Q128JVSIQ", json!({}), &flash),
    ]);
    b.drive("+3V3", 3.3);
    b.wait(20 * MS);
    for net in ["SCK", "MOSI", "LATCH"] {
        set(&mut b, net, false);
    }
    set(&mut b, "LOAD", false);
    set(&mut b, "LOAD", true);
    for mode in [0, 3] {
        b.mode = mode;
        set(&mut b, "SCK", mode == 3);
        set(&mut b, "LOAD", false);
        set(&mut b, "LOAD", true);
        // H to A
        assert_eq!(b.byte(0b1000_0010), 0b1010_1001, "mode {mode}");
        b.byte(0b0100_0001);
        set(&mut b, "LATCH", true);
        set(&mut b, "LATCH", false);
        let levels = |b: &Bench, nets: [&str; 4]| nets.map(|net| b.level(net) == Level::High);
        // the first bit sent ends up in QH of the second chip
        assert_eq!(levels(&b, ["QA", "QB", "QG", "QH"]), [true, false, true, false], "mode {mode}");
        assert_eq!(levels(&b, ["PA", "PB", "PG", "PH"]), [false, true, false, true], "mode {mode}");
    }
    // the flash on the same clock takes whole bytes and hears each of them once
    let [sck, mosi, output] = ["SCK", "MOSI", "DO"].map(|net| Some(b.pin(net)));
    b.drive("CS", 0.0);
    let id = [0x9F, 0, 0, 0].map(|byte| b.fabric.spi_transfer(sck, mosi, output, byte, 10_000_000, 0));
    assert_eq!(id[1..], [0xEF, 0x40, 0x18]);
    assert!(b.fabric.findings().is_empty(), "{:?}", b.fabric.findings());
}

/// Whole bytes, of which the chip keeps what each did to it, against the same bytes edge by edge: few different ones, as for a picture,
/// with the latch and the reset in between.
#[test]
fn kept_bytes_do_what_edges_do() {
    let logic =
        |reference: &str, pins: &[(&str, &str)]| part(reference, "Logic", "", json!({ "family": "HC", "function": "595" }), pins);
    let bench = || {
        let first = SHIFT_OUT.map(|(name, net)| if name == "SRCLR" { (name, "CLEAR") } else { (name, net) });
        let second = first.map(|(name, net)| match name {
            "SER" => (name, "CHAIN"),
            "QHS" => (name, "MISO"),
            "QA" | "QH" => (name, if name == "QA" { "PA" } else { "PH" }),
            _ if net.starts_with('Q') => (name, ""),
            _ => (name, net),
        });
        let mut b = Bench::new(vec![logic("U1", &first), logic("U2", &second)]);
        b.drive("+3V3", 3.3);
        b.wait(20 * MS);
        for (net, high) in [("SCK", false), ("MOSI", false), ("LATCH", false), ("CLEAR", true)] {
            set(&mut b, net, high);
        }
        (b.mode, b.hz) = (0, 1_000_000);
        b
    };
    let (mut whole, mut edges) = (bench(), bench());
    let mut random = 0x1234_5678_u32;
    for step in 0..600 {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let byte = [0x00, 0xFF, 0xA5, 0x1F][(random >> 20) as usize % 4];
        assert_eq!(whole.byte(byte), edges.byte_by_edges(byte), "step {step}");
        let pulse = match random >> 8 & 15 {
            0 => Some(("CLEAR", false)),
            1..5 => Some(("LATCH", true)),
            _ => None,
        };
        for b in [&mut whole, &mut edges] {
            if let Some((net, high)) = pulse {
                set(b, net, high);
                set(b, net, !high);
            }
        }
        for net in ["QA", "QB", "QG", "QH", "CHAIN", "PA", "PH", "MISO"] {
            assert_eq!(whole.level(net), edges.level(net), "{net} after step {step}");
        }
    }
}

/// A 74LVC125 between the port and the flash: bytes have to cross it bit by bit, both ways.
#[test]
fn spi_crosses_a_buffer() {
    let mut chip = FLASH;
    (chip[2].1, chip[3].1, chip[4].1, chip[5].1) = ("CS_B", "SCK_B", "MOSI_B", "MISO_B");
    (chip[6].1, chip[7].1) = ("+3V3", "+3V3");
    let gate = |unit: u8, input: &'static str, output: &'static str| {
        let names = ["1OE", "1A", "1Y", "2OE", "2A", "2Y", "3OE", "3A", "3Y", "4OE", "4A", "4Y"];
        let at = usize::from(unit - 1) * 3;
        [(names[at], "GND"), (names[at + 1], input), (names[at + 2], output)]
    };
    let gates = [gate(1, "CS", "CS_B"), gate(2, "SCK", "SCK_B"), gate(3, "MOSI", "MOSI_B"), gate(4, "MISO_B", "MISO")].concat();
    let pins = [&[("VCC", "+3V3"), ("GND", "GND")][..], &gates].concat();
    let mut b = Bench::new(vec![
        part("U1", "Logic", "", json!({ "family": "LVC", "function": "125" }), &pins),
        part("U3", "W25Q128", "W25Q128JVSIQ", json!({}), &chip),
    ]);
    b.fabric.contents("U3").unwrap()[..4].copy_from_slice(&[0x11, 0x22, 0x44, 0x88]);
    b.drive("+3V3", 3.3);
    b.wait(20 * MS);
    for mode in [0, 3] {
        b.mode = mode;
        set(&mut b, "SCK", mode == 3);
        assert_eq!(b.transfer(&[0x9F, 0, 0, 0])[1..], [0xEF, 0x40, 0x18]);
        assert_eq!(b.transfer(&[0x03, 0, 0, 0, 0, 0, 0, 0])[4..], [0x11, 0x22, 0x44, 0x88]);
    }
    assert!(b.fabric.findings().is_empty(), "{:?}", b.fabric.findings());
}

/// Card and Ethernet modules have a buffer in MISO alone, switched by the chip select, because the chip does not let go of the
/// line by itself. Clock and MOSI go straight to the chip, and other chips on the bus are not in its way.
#[test]
fn a_buffer_in_one_data_line_is_no_obstacle() {
    // which lines of the flash go through the 74LVC125
    for buffered in [&["MISO"][..], &["MOSI"], &["MOSI", "MISO"]] {
        let has = |net| buffered.contains(&net);
        let mut chip = FLASH;
        (chip[6].1, chip[7].1) = ("+3V3", "+3V3");
        chip[4].1 = if has("MOSI") { "MOSI_B" } else { "MOSI" };
        chip[5].1 = if has("MISO") { "MISO_B" } else { "MISO" };
        let mut direct = FLASH;
        (direct[2].1, direct[6].1, direct[7].1) = ("CS2", "+3V3", "+3V3");
        let mut gates = vec![("VCC", "+3V3"), ("GND", "GND"), ("1OE", "CS"), ("2OE", "GND")];
        gates.extend(if has("MISO") { [("1A", "MISO_B"), ("1Y", "MISO")] } else { [("1A", "GND"), ("1Y", "")] });
        gates.extend(if has("MOSI") { [("2A", "MOSI"), ("2Y", "MOSI_B")] } else { [("2A", "GND"), ("2Y", "")] });
        gates.extend([("3OE", "+3V3"), ("3A", "GND"), ("3Y", ""), ("4OE", "+3V3"), ("4A", "GND"), ("4Y", "")]);
        let mut b = Bench::new(vec![
            part("U1", "Logic", "", json!({ "family": "LVC", "function": "125" }), &gates),
            part("U3", "W25Q128", "W25Q128JVSIQ", json!({}), &chip),
            part("U4", "W25Q128", "W25Q128JVSIQ", json!({}), &direct),
        ]);
        b.fabric.contents("U3").unwrap()[..4].copy_from_slice(&[0x11, 0x22, 0x44, 0x88]);
        b.fabric.contents("U4").unwrap()[..4].copy_from_slice(&[0xA1, 0xB2, 0xC4, 0xD8]);
        b.drive("CS2", 3.3);
        b.drive("+3V3", 3.3);
        b.wait(20 * MS);
        for mode in [0, 3, 0] {
            b.mode = mode;
            set(&mut b, "MOSI", false);
            set(&mut b, "SCK", mode == 3);
            assert_eq!(b.transfer(&[0x9F, 0, 0, 0])[1..], [0xEF, 0x40, 0x18], "{buffered:?} in mode {mode}");
            assert_eq!(b.transfer(&[0x03, 0, 0, 0, 0, 0, 0, 0])[4..], [0x11, 0x22, 0x44, 0x88], "{buffered:?} in mode {mode}");
            b.drive("CS2", 0.0);
            let got = [0x03, 0, 0, 0, 0, 0, 0, 0].map(|value| b.byte(value));
            b.drive("CS2", 3.3);
            assert_eq!(got[4..], [0xA1, 0xB2, 0xC4, 0xD8], "the other chip, {buffered:?} in mode {mode}");
        }
        assert!(b.fabric.findings().is_empty(), "{buffered:?}: {:?}", b.fabric.findings());
    }
}

// ---- characters ------------------------------------------------------------------------------------------------
/// Sends a character by moving a pin, as an FPGA does.
fn say(b: &mut Bench, net: &str, value: u8, baud: u64, inverted: bool) {
    let start = b.fabric.now();
    for bit in 0..10 {
        let high = u16::from(value) << 1 >> bit & 1 != 0 || bit == 9;
        b.fabric.advance_to(start + bit * 1_000_000_000 / baud);
        set(b, net, high != inverted);
    }
    b.fabric.advance_to(start + 10_000_000_000 / baud);
}
fn heard(b: &mut Bench, net: &str) -> Vec<(Ns, u8)> {
    let own = b.pin(net);
    let events = b.events();
    let byte = |event: &PinEvent| match event {
        PinEvent::Serial { at, pin, byte } if *pin == own => Some((*at, byte.value)),
        _ => None,
    };
    events.iter().filter_map(byte).collect()
}
/// Two pins of the processor on one wire: one moves it bit by bit, the other is a UART.
fn wire() -> Bench {
    Bench::new(vec![
        part("X1", "Screen", "", json!({}), &[("VIDEO", "TX"), ("RX", "RX"), ("GND", "GND")]),
        resistor("R1", 100.0, "TX", "RX"),
    ])
}

#[test]
fn a_uart_hears_characters_made_of_edges() {
    let text: Vec<u8> = (0..=255).chain(*b"UUUU\0\xFF").collect();
    for (baud, inverted) in [(9_600, false), (115_200, false), (100_000, true), (1_000_000, false), (3_000_000, false)] {
        let mut b = wire();
        set(&mut b, "TX", !inverted);
        let receiver = b.pin("RX");
        b.fabric.listen(receiver, Some((baud, inverted)));
        b.wait(MS);
        // the clocks of the two ends differ by up to three percent
        for off in [100, 97, 103] {
            b.events();
            let start = b.fabric.now();
            for value in &text {
                say(&mut b, "TX", *value, u64::from(baud) * off / 100, inverted);
            }
            let got = heard(&mut b, "RX");
            let values: Vec<u8> = got.iter().map(|(_, value)| *value).collect();
            assert_eq!(values, text, "{baud} baud, {off} %");
            // each is complete in the middle of its stop bit
            assert!((got[0].0 - start).abs_diff(9_500_000_000 / u64::from(baud)) <= 1);
        }
        assert!(b.fabric.findings().is_empty(), "{:?}", b.fabric.findings());
    }
}

#[test]
fn a_wrong_speed_is_garbage_and_explained() {
    let mut b = wire();
    set(&mut b, "TX", true);
    let receiver = b.pin("RX");
    b.fabric.listen(receiver, Some((115_200, false)));
    for value in *b"Hello, world" {
        say(&mut b, "TX", value, 230_400, false);
    }
    let values: Vec<u8> = heard(&mut b, "RX").iter().map(|(_, value)| *value).collect();
    assert_ne!(values, b"Hello, world");
    let finding = b.fabric.findings().iter().find(|f| f.kind.name() == "signal").unwrap().text();
    assert!(finding.contains("230") && finding.contains("115200"), "{finding}");
    // nobody listens any more
    b.fabric.listen(receiver, None);
    say(&mut b, "TX", b'x', 115_200, false);
    assert_eq!(heard(&mut b, "RX"), []);
}

/// What a UART in an FPGA makes of the edges: it waits for the start bit and looks at the middle of every bit.
fn decode(edges: &[(Ns, bool)], baud: u64) -> Vec<u8> {
    let level = |time: Ns| edges.iter().rev().find(|(at, _)| *at <= time).is_none_or(|(_, high)| *high);
    let (mut bytes, mut free) = (Vec::new(), 0);
    for (at, high) in edges {
        if *high || *at < free {
            continue;
        }
        let bit = |n: u64| level(at + (2 * n + 1) * 500_000_000 / baud);
        assert!(!bit(0) && bit(9), "framing error at {at}");
        bytes.push((0..8).fold(0, |byte, n| byte | u8::from(bit(n + 1)) << n));
        free = at + 9_500_000_000 / baud;
    }
    bytes
}
fn edges(b: &mut Bench, pin: PinId) -> Vec<(Ns, bool)> {
    let level = |event: &PinEvent| match event {
        PinEvent::Level { at, pin: own, level } if *own == pin && *level != Level::Floating => Some((*at, *level == Level::High)),
        _ => None,
    };
    b.events().iter().filter_map(level).collect()
}

#[test]
fn characters_reach_a_plain_pin_as_edges() {
    let text: Vec<u8> = (0..=255).collect();
    for baud in [9_600, 115_200, 3_000_000] {
        let mut b = wire();
        set(&mut b, "TX", true);
        let (sender, plain) = (b.pin("TX"), b.pin("RX"));
        b.fabric.want_edges(plain, true);
        b.events();
        for value in &text {
            let byte = SerialByte::new(*value, baud);
            b.fabric.send_serial(sender, byte);
            // a UART that is told again to rest high does not stop talking
            set(&mut b, "TX", true);
            b.wait(byte.duration());
        }
        b.wait(MS);
        let edges = edges(&mut b, plain);
        assert_eq!(decode(&edges, u64::from(baud)), text, "{baud} baud");
        assert_eq!((b.level("RX"), b.fabric.next_event()), (Level::High, None), "at rest again");
        // nobody asks for them any more
        b.fabric.want_edges(plain, false);
        b.fabric.send_serial(sender, SerialByte::new(0x55, baud));
        assert_eq!((b.events().len(), b.fabric.next_event()), (1, None), "one character, no edges");
    }
}

// ---- I2C bytes as edges ----------------------------------------------------------------------------------------
/// Follows the wires like a logic analyzer: S, bytes with their acknowledge, P.
fn analyse(b: &mut Bench) -> String {
    let [clock, data] = ["SCL_P", "SDA_P"].map(|net| b.pin(net));
    let (mut scl, mut sda, mut bits, mut text) = (true, true, Vec::new(), String::new());
    for event in b.events() {
        let PinEvent::Level { pin, level, .. } = event else { continue };
        let high = level == Level::High;
        if pin == clock {
            scl = high;
            if high {
                bits.push(sda);
            } else if bits.len() == 9 {
                let byte = bits[..8].iter().fold(0, |byte, bit| byte << 1 | u8::from(*bit));
                write!(text, "{byte:02X}{} ", if bits[8] { "n" } else { "a" }).unwrap();
                bits.clear();
            }
        } else if pin == data {
            sda = high;
            if scl {
                bits.clear();
                text += if high { "P " } else { "S " };
            }
        }
    }
    text
}

#[test]
fn i2c_bytes_reach_plain_pins_as_edges() {
    let sensor =
        [("VDD", "+3V3"), ("VDDIO", "+3V3"), ("GND", "GND"), ("CSB", "+3V3"), ("SCK", "SCK"), ("SDI", "MOSI"), ("SDO", "GND")];
    let mut b = Bench::new(vec![
        part("U2", "BMP280", "BMP280", json!({}), &sensor),
        resistor("R1", 4.7e3, "SCK", "+3V3"),
        resistor("R2", 4.7e3, "MOSI", "+3V3"),
        resistor("R3", 100.0, "SCK", "SCL_P"),
        resistor("R4", 100.0, "MOSI", "SDA_P"),
    ]);
    b.drive("+3V3", 3.3);
    b.wait(20 * MS);
    for net in ["SCL_P", "SDA_P"] {
        let pin = b.pin(net);
        b.fabric.want_bits(pin, true);
    }
    b.events();
    // the chip answers as ever, and hears nothing twice
    assert_eq!(b.i2c_read(0x76, 0xD0, 2).unwrap()[0], 0x58);
    b.wait(MS);
    assert_eq!(analyse(&mut b), "S ECa D0a S EDa 58a 00a P ");
    assert!(b.i2c_read(0x55, 0xD0, 1).is_none());
    b.wait(MS);
    assert_eq!(analyse(&mut b), "S AAn P ");
    assert_eq!(b.i2c_read(0x76, 0xD0, 1).unwrap(), [0x58]);
    assert!(b.fabric.findings().is_empty(), "{:?}", b.fabric.findings());
}

// ---- wiring mistakes -------------------------------------------------------------------------------------------
fn found(b: &Bench) -> Vec<&'static str> {
    b.fabric.findings().iter().map(|f| f.kind.name()).collect()
}

#[test]
fn a_wiggling_master_gets_its_wiring_mistakes_explained() {
    let with = |change: fn(&mut [(&str, &str); 8])| {
        let mut pins = FLASH;
        (pins[6].1, pins[7].1) = ("+3V3", "+3V3");
        change(&mut pins);
        let mut b = Bench::new(vec![part("U3", "W25Q128", "W25Q128JVSIQ", json!({}), &pins)]);
        b.drive("+3V3", 3.3);
        b.wait(20 * MS);
        set(&mut b, "SCK", false);
        for _ in 0..3 {
            b.drive("CS", 0.0);
            let id = [0x9F, 0, 0, 0].map(|byte| b.byte_by_edges(byte));
            b.drive("CS", 3.3);
            if found(&b).is_empty() {
                assert_eq!(id[1..], [0xEF, 0x40, 0x18]);
            }
        }
        found(&b)
    };
    assert_eq!(with(|_| {}), [""; 0]);
    let swapped = with(|pins| (pins[4].1, pins[5].1) = ("MISO", "MOSI"));
    assert!(swapped.contains(&"silent"), "{swapped:?}");
    assert_eq!(with(|pins| pins[4].1 = "OPEN"), ["silent"]);
    assert_eq!(with(|pins| pins[2].1 = ""), ["level"]);
    let unpowered = with(|pins| pins[0].1 = "");
    assert!(unpowered.contains(&"silent"), "{unpowered:?}");
    // far above its 133 MHz
    let mut b = flash(&[]);
    b.hz = 200_000_000;
    b.mode = 0;
    b.drive("CS", 0.0);
    b.byte_by_edges(0x9F);
    assert_eq!(found(&b), ["limits"]);
}

/// Pulls a line low or lets it go, 2.5 us each.
fn line(b: &mut Bench, net: &str, high: bool) {
    if high {
        b.release(net);
    } else {
        set(b, net, false);
    }
    b.wait(2_500);
}
fn address_a_chip(b: &mut Bench, first: u8) {
    for (net, high) in [("MOSI", false), ("SCK", false)] {
        line(b, net, high);
    }
    for bit in 0..9 {
        line(b, "MOSI", bit == 8 || first << bit & 0x80 != 0);
        line(b, "SCK", true);
        line(b, "SCK", false);
    }
    for (net, high) in [("MOSI", false), ("SCK", true), ("MOSI", true)] {
        line(b, net, high);
    }
}

#[test]
fn a_wiggling_i2c_master_gets_its_wiring_mistakes_explained() {
    let with = |swap: bool, pulls: &[(&str, &str)]| {
        let (scl, sda) = if swap { ("MOSI", "SCK") } else { ("SCK", "MOSI") };
        let pins =
            [("VDD", "+3V3"), ("VDDIO", "+3V3"), ("GND", "GND"), ("CSB", "+3V3"), ("SCK", scl), ("SDI", sda), ("SDO", "GND")];
        let mut parts = vec![part("U2", "BMP280", "BMP280", json!({}), &pins)];
        parts.extend(pulls.iter().map(|(name, net)| resistor(name, 4.7e3, net, "+3V3")));
        let mut b = Bench::new(parts);
        b.drive("+3V3", 3.3);
        b.wait(20 * MS);
        for _ in 0..10 {
            address_a_chip(&mut b, 0x76 << 1);
        }
        found(&b)
    };
    let pulls = [("R1", "SCK"), ("R2", "MOSI")];
    assert_eq!(with(false, &pulls), [""; 0]);
    assert_eq!(with(true, &pulls), ["silent"]);
    assert_eq!(with(false, &pulls[..1]), ["level"], "no pull-up on SDA");
    assert_eq!(with(false, &pulls[1..]), ["level"], "no pull-up on SCL");
}

/// A program that goes on asking an address at which nobody answers, second after second. Asking a few times is a search.
#[test]
fn a_wiggling_i2c_master_that_insists_on_a_missing_chip_is_reported() {
    let pins =
        [("VDD", "+3V3"), ("VDDIO", "+3V3"), ("GND", "GND"), ("CSB", "+3V3"), ("SCK", "SCK"), ("SDI", "MOSI"), ("SDO", "GND")];
    for (address, seconds, wanted) in [(0x76, 8, false), (0x1E, 2, false), (0x1E, 8, true)] {
        let mut parts = vec![part("U2", "BMP280", "BMP280", json!({}), &pins)];
        parts.extend(["SCK", "MOSI"].map(|net| resistor(&format!("R_{net}"), 4.7e3, net, "+3V3")));
        let mut b = Bench::new(parts);
        b.drive("+3V3", 3.3);
        b.wait(20 * MS);
        for _ in 0..seconds {
            address_a_chip(&mut b, address << 1);
            b.wait(1000 * MS);
        }
        assert_eq!(found(&b), if wanted { vec!["silent"] } else { vec![] }, "0x{address:02X} for {seconds} s");
    }
}
