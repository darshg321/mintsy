use crate::bench::{Bench, MS, US};
use board::Control;
use serde_json::json;

fn descriptor(bench: &mut Bench, kind: u8, index: u8) -> Control {
    bench.control([0x80, 6, index, kind, 0, 0, 255, 0])
}
fn text(bench: &mut Bench, index: u8) -> String {
    let Control::Done(data) = descriptor(bench, 3, index) else { panic!("no string {index}") };
    assert_eq!((usize::from(data[0]), data[1]), (data.len(), 3));
    let units: Vec<u16> = data[2..].chunks(2).map(|unit| u16::from_le_bytes([unit[0], unit[1]])).collect();
    String::from_utf16(&units).expect("text")
}

/// Datasheet, table 7.1, in the form `lsusb -v` shows for a new chip: 0403:6010, bcdDevice 7.00, "FTDI", "Dual RS232-HS", no serial number, two
/// vendor-specific interfaces with two bulk endpoints of 512 bytes, 500 mA from the bus.
#[test]
fn descriptors_of_a_blank_chip() {
    let mut bench = Bench::new(&[], vec![]);
    let device = [0x12, 0x01, 0x00, 0x02, 0, 0, 0, 0x40, 0x03, 0x04, 0x10, 0x60, 0x00, 0x07, 1, 2, 0, 1];
    assert_eq!(descriptor(&mut bench, 1, 0), Control::Done(device.to_vec()));
    let interface = |number: u8| {
        let [input, output] = [0x81 + 2 * number, 0x02 + 2 * number];
        [&[9, 4, number, 0, 2, 0xFF, 0xFF, 0xFF, 2][..], &[7, 5, input, 2, 0, 2, 0], &[7, 5, output, 2, 0, 2, 0]].concat()
    };
    let configuration = [&[9, 2, 0x37, 0, 2, 1, 0, 0x80, 250][..], &interface(0), &interface(1)].concat();
    assert_eq!(descriptor(&mut bench, 2, 0), Control::Done(configuration.clone()));
    assert_eq!(bench.control([0x80, 6, 0, 2, 0, 0, 9, 0]), Control::Done(configuration[..9].to_vec()), "only the header");
    assert_eq!(descriptor(&mut bench, 3, 0), Control::Done(vec![4, 3, 0x09, 0x04]));
    assert_eq!([1, 2].map(|index| text(&mut bench, index)), ["FTDI", "Dual RS232-HS"]);
    assert_eq!([descriptor(&mut bench, 3, 3), descriptor(&mut bench, 3, 0xEE)], [Control::Stall, Control::Stall]);
    assert!(matches!(descriptor(&mut bench, 6, 0), Control::Done(data) if data.len() == 10));
}

#[test]
fn it_waits_for_the_computer() {
    let mut bench = Bench::new(&[], vec![]);
    bench.wait(200 * MS);
    assert_eq!((bench.state()["ready"].clone(), bench.high("PWREN")), (json!(false), true));
    assert_eq!(bench.fabric.usb("U6", |chip| (chip.bulk_out(2, b"x"), chip.bulk_in(0x81, 512))), Some((0, None)));
    bench.control([0x00, 9, 1, 0, 0, 0, 0, 0]);
    assert_eq!(bench.control([0x80, 8, 0, 0, 0, 0, 1, 0]), Control::Done(vec![1]));
    assert!(!bench.high("PWREN"));
    // a UART at rest: TXD, RTS# and DTR# high, the driver enable off
    assert!(bench.high("ADBUS0") && bench.high("ADBUS2") && bench.high("BDBUS4") && !bench.high("ACBUS0"));
    // the cable is pulled
    bench.fabric.set("PC1", "connected", &json!(false)).expect("setting");
    assert_eq!(bench.fabric.usb("U6", |chip| chip.attached()), Some(false));
    assert!(bench.high("PWREN") && bench.state()["ready"] == json!(false));
}

/// Datasheet, 4.1: the default of the latency timer is 16 ms. A packet has two status bytes in front.
#[test]
fn packets_and_the_latency_timer() {
    let mut bench = Bench::configured(&[("BDBUS5", "GND")], vec![]);
    assert_eq!(bench.ask(0x0A, 1, 1), [16]);
    bench.wait(100 * MS);
    let (packet, time) = bench.transfer(1, 4096);
    assert_eq!(packet, [0x02, 0x60], "high speed, no modem line active, transmitter empty");
    assert!(time < MS, "the timer ran out long ago: {time}");
    let (_, time) = bench.transfer(1, 4096);
    assert!((15 * MS..17 * MS).contains(&time), "{time}");
    bench.order(0x09, 2, 1);
    assert_eq!(bench.ask(0x0A, 1, 1), [2]);
    let (_, time) = bench.transfer(1, 4096);
    assert!((MS..3 * MS).contains(&time), "{time}");
    // DSR# of port 2 is low
    assert_eq!(bench.transfer(2, 4096).0, [0x22, 0x60]);
    assert_eq!(bench.ask(0x05, 2, 2), [0x22, 0x60]);
    // no EEPROM: every word reads as ones, which is what pyftdi takes for a blank one
    assert_eq!(bench.control([0xC0, 0x90, 0, 0, 5, 0, 2, 0]), Control::Done(vec![0xFF, 0xFF]));
    assert_eq!(bench.control([0xC0, 0x77, 0, 0, 1, 0, 2, 0]), Control::Stall);
}

/// A full packet does not wait for the timer, and more data than fits stays in the chip.
#[test]
fn full_packets_go_at_once() {
    let mut bench = Bench::configured(&[], vec![]);
    bench.mpsse(0);
    bench.transfer(1, 512);
    // loopback, 1200 bytes out and in
    let data: Vec<u8> = (0..1200_u32).map(|n| (n * 7) as u8).collect();
    let [low, high] = 1199_u16.to_le_bytes();
    bench.write(1, &[&[0x84, 0x31, low, high][..], &data].concat());
    bench.wait(2 * MS);
    let (packets, time) = bench.transfer(1, 4096);
    assert_eq!((packets.len(), time), (1024, 0), "two full packets; the rest waits for the timer");
    let (rest, time) = bench.transfer(1, 4096);
    assert_eq!(rest.len(), 2 + 1200 - 1020);
    assert!(time > 10 * MS, "{time}");
    let all: Vec<u8> = packets.chunks(512).chain([&rest[..]]).flat_map(|packet| packet[2..].to_vec()).collect();
    assert_eq!(all, data);
}

#[test]
fn it_takes_whole_packets_until_its_buffer_is_full() {
    let mut bench = Bench::configured(&[], vec![]);
    bench.order(0x0B, 0x0200, 1);
    // waits for GPIOL1, which is pulled up, to go low: nothing is taken out of the buffer
    bench.write(1, &[0x89]);
    bench.wait(10 * US);
    let taken = |bench: &mut Bench, count: usize| bench.fabric.usb("U6", |chip| chip.bulk_out(2, &vec![0x87; count]));
    assert_eq!([taken(&mut bench, 4000), taken(&mut bench, 600), taken(&mut bench, 96)], [Some(4000), Some(0), Some(96)]);
    assert_eq!(taken(&mut bench, 1), Some(0));
    bench.order(0x00, 1, 1);
    assert_eq!(taken(&mut bench, 1), Some(1), "purged");
}
