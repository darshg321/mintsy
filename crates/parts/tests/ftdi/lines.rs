//! UART and bit-bang modes.
use crate::bench::{Bench, MS, US};
use board::{McuEvent, SerialByte};

/// Divisor and index as the drivers send them, for port 1.
fn set_baud(bench: &mut Bench, value: u16, high: u16) {
    bench.order(0x03, value, high << 8 | 1);
}
fn heard(bench: &mut Bench, net: &str) -> Vec<SerialByte> {
    let wire = bench.pin(net);
    let byte = |event: &McuEvent| match event {
        McuEvent::Serial { pin, byte } if *pin == wire => Some(*byte),
        _ => None,
    };
    bench.fabric.take_mcu_events().iter().filter_map(byte).collect()
}

/// FT232R datasheet: 3 MHz / (n + x), x in eighths. The divisors are those that pyftdi and libftdi send, also for the H
/// series, whose 12 MHz clock is chosen with bit 17.
#[test]
fn baud_rates() {
    let mut bench = Bench::configured(&[], vec![]);
    let cases = [
        (0x4138, 0, 9600),
        (0x001A, 0, 115_385),
        (0xC006, 0, 489_796),
        (0x0000, 0, 3_000_000),
        (0x0001, 0, 2_000_000),
        (0x0000, 2, 12_000_000),
        (0x0001, 2, 8_000_000),
        (0x0004, 2, 3_000_000),
        (0xC068, 2, 115_246),
        (0x0002, 1, 3_000_000 * 8 / 19), // 2 3/8: the fraction needs bit 16
    ];
    for (value, high, baud) in cases {
        set_baud(&mut bench, value, high);
        let got = bench.state()["channels"]["A"]["baud"].as_u64().unwrap_or(0);
        assert!(got.abs_diff(baud) <= 1, "{value:#x}, {high}: {got} instead of {baud}");
    }
}

#[test]
fn characters_both_ways() {
    let mut bench = Bench::configured(&[], vec![]);
    set_baud(&mut bench, 0xC068, 2);
    bench.fabric.take_mcu_events();
    let start = bench.fabric.now();
    bench.write(1, b"Hi");
    assert!(bench.high("ACBUS0"), "TXDEN");
    assert!(!bench.high("ACBUS4"), "transmit LED");
    assert_eq!(bench.ask(0x05, 1, 2)[1] & 0x60, 0, "still sending");
    bench.wait(MS);
    let bytes = heard(&mut bench, "ADBUS0");
    assert_eq!(bytes.iter().map(|byte| (byte.value, byte.baud)).collect::<Vec<_>>(), [(b'H', 115_246), (b'i', 115_246)]);
    assert!(!bench.high("ACBUS0") && bench.fabric.now() - start == MS);
    // from the board
    let wire = bench.pin("ADBUS1");
    bench.fabric.mcu_drive(wire, 3.3, 30.0);
    for byte in *b"ok\r" {
        bench.fabric.mcu_send_serial(wire, SerialByte::new(byte, 115_200));
        bench.wait(87 * US);
    }
    assert_eq!(bench.read(1, 3), b"ok\r");
    // the event character sends a packet at once
    bench.order(0x06, 0x100 | u16::from(b'\n'), 1);
    bench.transfer(1, 512);
    bench.fabric.mcu_send_serial(wire, SerialByte::new(b'\n', 115_200));
    assert_eq!(bench.transfer(1, 512), (vec![0x02, 0x60, b'\n'], 0));
}

#[test]
fn modem_lines() {
    let mut bench = Bench::configured(&[], vec![]);
    assert!(bench.high("ADBUS2") && bench.high("ADBUS4"));
    bench.order(0x01, 0x0101, 1);
    assert!(bench.high("ADBUS2") && !bench.high("ADBUS4"), "DTR on");
    bench.order(0x01, 0x0202, 1);
    assert!(!bench.high("ADBUS2") && !bench.high("ADBUS4"), "RTS too");
    bench.order(0x01, 0x0300, 1);
    assert!(bench.high("ADBUS2") && bench.high("ADBUS4"));
    for (net, bit) in [("ADBUS3", 0x10), ("ADBUS5", 0x20), ("ADBUS7", 0x40), ("ADBUS6", 0x80)] {
        bench.drive(net, 0.0);
        assert_eq!(bench.ask(0x05, 1, 2)[0], 0x02 | bit, "{net}");
        bench.drive(net, 3.3);
    }
}

#[test]
fn flow_control() {
    let mut bench = Bench::configured(&[], vec![]);
    set_baud(&mut bench, 0x0004, 2);
    bench.order(0x02, 0x1311, 0x0100 | 1); // RTS/CTS
    bench.drive("ADBUS3", 3.3);
    bench.write(1, b"abc");
    bench.wait(MS);
    assert!(heard(&mut bench, "ADBUS0").is_empty(), "CTS# is high");
    bench.drive("ADBUS3", 0.0);
    bench.wait(MS);
    assert_eq!(heard(&mut bench, "ADBUS0").len(), 3);
    // RTS# goes high before the buffer runs over
    let wire = bench.pin("ADBUS1");
    bench.fabric.mcu_drive(wire, 3.3, 30.0);
    let mut sent = 0;
    while !bench.high("ADBUS2") {
        bench.fabric.mcu_send_serial(wire, SerialByte::new(sent as u8, 3_000_000));
        bench.wait(3400);
        sent += 1;
        assert!(sent < 5000);
    }
    assert_eq!(sent, 4096 - 32);
    let (packets, _) = bench.transfer(1, 4096);
    assert_eq!((packets.len(), bench.high("ADBUS2")), (3584, false), "room again");
    // XON/XOFF
    bench.order(0x02, 0x1311, 0x0400 | 1);
    bench.fabric.mcu_send_serial(wire, SerialByte::new(0x13, 3_000_000));
    bench.write(1, b"x");
    bench.wait(MS);
    assert!(heard(&mut bench, "ADBUS0").is_empty());
    bench.fabric.mcu_send_serial(wire, SerialByte::new(0x11, 3_000_000));
    bench.wait(MS);
    assert_eq!(heard(&mut bench, "ADBUS0").len(), 1);
}

#[test]
fn data_formats_and_errors() {
    let mut bench = Bench::configured(&[], vec![]);
    set_baud(&mut bench, 0x0004, 2);
    let mut send = |format: u16, value: u8| {
        bench.order(0x04, format, 1);
        bench.fabric.take_mcu_events();
        bench.write(1, &[value]);
        bench.wait(MS);
        heard(&mut bench, "ADBUS0")[0]
    };
    // 8E1, 8O1, 8N2; 0x07 has an odd number of ones
    assert!(send(8 | 2 << 8, 0x07).even_parity && send(8 | 1 << 8, 0x07).odd_parity && send(8 | 2 << 11, 0x07).two_stop_bits);
    // mark: the parity bit is one, which for an odd number of ones is even parity; space the other way round
    assert!(send(8 | 3 << 8, 0x07).even_parity && send(8 | 4 << 8, 0x07).odd_parity);
    // 7E1 has as many bits as 8N1, with the parity in the place of bit 7
    let byte = send(7 | 2 << 8, 0x07);
    assert_eq!((byte.value, byte.even_parity), (0x87, false));
    bench.order(0x04, 7 | 2 << 8, 1);
    let wire = bench.pin("ADBUS1");
    bench.fabric.mcu_drive(wire, 3.3, 30.0);
    bench.transfer(1, 512);
    bench.fabric.mcu_send_serial(wire, SerialByte::new(0x87, 3_000_000));
    assert_eq!(bench.transfer(1, 512).0, [0x02, 0x60, 0x07]);
    bench.fabric.mcu_send_serial(wire, SerialByte::new(0x07, 3_000_000));
    assert_eq!(bench.transfer(1, 512).0, [0x02, 0x64, 0x07], "parity error");
    // a break holds the line
    bench.order(0x04, 8 | 1 << 14, 1);
    assert!(!bench.high("ADBUS0"));
    bench.order(0x04, 8, 1);
    assert!(bench.high("ADBUS0"));
}

/// The example of the datasheet, 4.10: pins at 0xFF, send 55 AA AA, read FF 55 AA.
#[test]
fn synchronous_bit_bang() {
    let mut bench = Bench::configured(&[], vec![]);
    bench.order(0x0B, 0x04FF, 1);
    set_baud(&mut bench, 0x0078, 2); // 100000, so 500000 bytes a second
    bench.write(1, &[0xFF]);
    bench.wait(MS);
    bench.read(1, 1);
    bench.fabric.set_trace(true);
    bench.trace();
    bench.write(1, &[0x55, 0xAA, 0xAA]);
    bench.wait(MS);
    let (levels, _) = bench.trace();
    let moves: Vec<u64> = levels.iter().filter(|(_, net, _)| net == "ADBUS0").map(|(time, ..)| *time).collect();
    assert_eq!(moves.len(), 1, "0x55 leaves bit 0 as it was");
    let moves: Vec<u64> = levels.iter().filter(|(_, net, _)| net == "ADBUS1").map(|(time, ..)| *time).collect();
    assert_eq!(moves[1] - moves[0], 2 * US);
    assert_eq!(bench.read(1, 3), [0xFF, 0x55, 0xAA]);
}

#[test]
fn asynchronous_bit_bang() {
    let mut bench = Bench::configured(&[], vec![]);
    bench.order(0x0B, 0x010F, 1);
    set_baud(&mut bench, 0x0078, 2);
    bench.drive("ADBUS4", 0.0);
    bench.write(1, &[0x05, 0x0A]);
    bench.wait(MS);
    assert_eq!([0, 1, 2, 3].map(|bit| bench.high(&format!("ADBUS{bit}"))), [false, true, false, true], "the last value stays");
    assert_eq!(bench.ask(0x0C, 1, 1), [0b1110_1010]);
    // the pins are read all the time, here 500 times in a millisecond
    bench.order(0x00, 2, 1);
    bench.read(1, 1);
    bench.order(0x00, 2, 1);
    bench.wait(MS / 2);
    bench.drive("ADBUS4", 3.3);
    bench.wait(MS / 2);
    let data = bench.read(1, 500);
    let changes = data.iter().position(|byte| *byte == 0b1111_1010).expect("the change shows");
    assert!((240..=320).contains(&changes) && data[..changes].iter().all(|byte| *byte == 0b1110_1010), "{changes}");
}

#[test]
fn a_mode_that_is_not_simulated_says_so() {
    let mut bench = Bench::configured(&[], vec![]);
    bench.order(0x0B, 0x40FF, 1);
    assert!(bench.found("usb-mode-not-simulated"));
}
