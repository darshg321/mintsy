//! W25Q128JV driven like Betaflight's `flash.c` and `flash_m25p16.c`.
#![allow(clippy::unwrap_used)]
use serde_json::{Value, json};
use testbench::{Bench, MS, US, by_edges, part};

const PINS: [(&str, &str); 8] = [
    ("VCC", "+3V3"),
    ("GND", "GND"),
    ("CS", "CS"),
    ("CLK", "SCK"),
    ("DI", "MOSI"),
    ("DO", "MISO"),
    ("WP", "WP"),
    ("HOLD", "HOLD"),
];

fn bench_with(value: &str, params: Value) -> Bench {
    let mut bench = Bench::new(vec![part("U3", "W25Q128", value, params, &PINS)]);
    bench.hz = 42_000_000;
    for net in ["+3V3", "WP", "HOLD"] {
        bench.drive(net, 3.3);
    }
    bench.wait(50 * MS);
    bench
}
fn bench() -> Bench {
    bench_with("W25Q128JVPIQ", json!({}))
}

fn command(opcode: u8, address: u32, data: &[u8]) -> Vec<u8> {
    [&[opcode], &address.to_be_bytes()[1..], data].concat()
}
/// `m25p16_callbackReady` keeps polling 05h; returns how long the chip was busy.
fn wait_ready(b: &mut Bench) -> u64 {
    let start = b.fabric.now();
    while b.transfer(&[0x05, 0])[1] & 1 != 0 {
        b.wait(10 * US);
    }
    b.fabric.now() - start
}
fn erase_sector(b: &mut Bench, address: u32) -> u64 {
    b.transfer(&[0x06]);
    b.transfer(&command(0xD8, address, &[]));
    wait_ready(b)
}
fn program(b: &mut Bench, address: u32, data: &[u8]) -> u64 {
    b.transfer(&[0x06]);
    b.transfer(&command(0x02, address, data));
    wait_ready(b)
}
fn read(b: &mut Bench, address: u32, count: usize) -> Vec<u8> {
    b.transfer(&command(0x03, address, &vec![0; count]))[4..].to_vec()
}

#[test]
fn betaflight_identifies_erases_writes_and_reads() {
    let mut b = bench();
    assert_eq!(b.transfer(&[0x9F, 0, 0, 0, 0])[1..4], [0xEF, 0x40, 0x18]);
    wait_ready(&mut b);
    let page: Vec<u8> = (0..=255).collect();
    let busy = program(&mut b, 0x01_2300, &page);
    assert!((400 * US..450 * US).contains(&busy), "{busy}");
    // 03h runs across pages and sectors
    program(&mut b, 0x01_2400, &[0xAA; 256]);
    let data = read(&mut b, 0x01_23FE, 4);
    assert_eq!(data, [0xFE, 0xFF, 0xAA, 0xAA]);
    let busy = erase_sector(&mut b, 0x01_0000);
    assert!((150 * MS..151 * MS).contains(&busy), "{busy}");
    assert_eq!(read(&mut b, 0x01_2300, 256), [0xFF; 256]);
    assert_eq!(b.state("U3")["used_bytes"], json!(0));
    assert_eq!(b.fabric.findings().iter().filter(|f| f.kind.name().starts_with("flash")).count(), 0);
}

#[test]
fn programming_only_clears_bits_and_wraps_in_the_page() {
    let mut b = bench();
    program(&mut b, 0x1000, &[0xF0, 0x0F]);
    program(&mut b, 0x1000, &[0x3C, 0xFF]);
    assert_eq!(read(&mut b, 0x1000, 3), [0x30, 0x0F, 0xFF]);
    program(&mut b, 0x20FE, &[1, 2, 3, 4]); // starts two bytes before the page end
    assert_eq!(read(&mut b, 0x20FE, 4), [1, 2, 0xFF, 0xFF]);
    assert_eq!(read(&mut b, 0x2000, 3), [3, 4, 0xFF]);
    let long: Vec<u8> = (0..300_u32).map(|v| v as u8).collect();
    program(&mut b, 0x3000, &long); // more than a page: the last 256 bytes win
    assert_eq!(read(&mut b, 0x3000, 2), [0, 1]);
    assert_eq!(read(&mut b, 0x302B, 2), [43, 44]);
}

#[test]
fn nothing_changes_without_write_enable_or_while_busy() {
    let mut b = bench();
    b.transfer(&command(0x02, 0, &[0]));
    assert_eq!(b.transfer(&[0x05, 0])[1], 0);
    assert!(b.found("signal"));
    b.transfer(&[0x06]);
    assert_eq!(b.transfer(&[0x05, 0])[1], 0x02);
    b.transfer(&[0x04]);
    assert_eq!(b.transfer(&[0x05, 0])[1], 0x00);
    b.transfer(&[0x06]);
    b.transfer(&command(0x02, 0, &[0x11]));
    assert_eq!(b.transfer(&[0x05, 0, 0])[1..], [0x03, 0x03]);
    assert_eq!(read(&mut b, 0, 1), [0xFF], "reads are ignored while busy");
    b.transfer(&command(0x02, 1, &[0x22]));
    assert_eq!(b.fabric.findings().len(), 2, "one for the missing write enable, one for the write while it was busy");
    wait_ready(&mut b);
    assert_eq!(read(&mut b, 0, 2), [0x11, 0xFF]);
    // erase with a missing address byte does nothing
    b.transfer(&[0x06]);
    b.transfer(&[0x20, 0, 0]);
    assert_eq!(b.transfer(&[0x05, 0])[1] & 1, 0);
}

#[test]
fn erase_sizes_and_times() {
    let mut b = bench();
    for address in [0x0_0000, 0x0_1000, 0x0_8000, 0x1_0000] {
        program(&mut b, address, &[0]);
    }
    let left = |b: &mut Bench| [0x0_0000, 0x0_1000, 0x0_8000, 0x1_0000].map(|a| read(b, a, 1)[0]);
    let run = |b: &mut Bench, bytes: &[u8]| {
        b.transfer(&[0x06]);
        b.transfer(bytes);
        wait_ready(b) / MS
    };
    assert_eq!(run(&mut b, &command(0x20, 0x0123, &[])), 45);
    assert_eq!(left(&mut b), [0xFF, 0, 0, 0]);
    assert_eq!(run(&mut b, &command(0x52, 0x7FFF, &[])), 120);
    assert_eq!(left(&mut b), [0xFF, 0xFF, 0, 0]);
    assert_eq!(run(&mut b, &command(0xD8, 0x0, &[])), 150);
    assert_eq!(left(&mut b), [0xFF, 0xFF, 0xFF, 0]);
    b.transfer(&[0x06]);
    b.transfer(&[0xC7]);
    b.wait(39_900 * MS);
    assert_eq!(b.transfer(&[0x05, 0])[1], 0x03);
    b.wait(200 * MS);
    assert_eq!(b.transfer(&[0x05, 0])[1], 0x00);
    assert_eq!(left(&mut b), [0xFF; 4]);
}

#[test]
fn other_reads_and_ids() {
    let mut b = bench();
    program(&mut b, 0x40, &[1, 2, 3, 4]);
    assert_eq!(b.transfer(&command(0x0B, 0x40, &[0; 5]))[5..], [1, 2, 3, 4]); // one dummy byte
    if !by_edges() {
        // these need more data lines, see `chips_by_edges::four_lines`
        assert_eq!(b.transfer(&command(0x6B, 0x40, &[0; 5]))[5..], [1, 2, 3, 4]);
        assert_eq!(b.transfer(&command(0xEB, 0x41, &[0; 6]))[7..], [2, 3, 4]); // mode byte and two dummies
        b.transfer(&[0x77, 0, 0, 0, 0x00]); // wrap at 8 bytes
        assert_eq!(b.transfer(&command(0xEB, 0x43, &[0; 10]))[7..], [4, 0xFF, 0xFF, 0xFF, 0xFF, 1, 2]);
    }
    assert_eq!(b.transfer(&command(0x90, 0, &[0, 0]))[4..], [0xEF, 0x17]);
    assert_eq!(b.transfer(&[0xAB, 0, 0, 0, 0])[4], 0x17);
    let id = b.transfer(&[0x4B; 13])[5..].to_vec();
    assert_eq!(id, b.transfer(&[0x4B; 13])[5..]);
    assert_ne!(id, [0xFF; 8]);
    assert_eq!(b.transfer(&command(0x5A, 0, &[0; 5]))[5..], *b"SFDP");
    // security register 2: program, read, erase
    b.transfer(&[0x06]);
    b.transfer(&command(0x42, 0x2005, &[0x5A]));
    wait_ready(&mut b);
    assert_eq!(b.transfer(&command(0x48, 0x2004, &[0; 3]))[5..], [0xFF, 0x5A]);
    b.transfer(&[0x06]);
    b.transfer(&command(0x44, 0x2000, &[]));
    wait_ready(&mut b);
    assert_eq!(b.transfer(&command(0x48, 0x2005, &[0; 2]))[5..], [0xFF]);
}

#[test]
fn protection_and_status_registers() {
    let mut b = bench();
    assert_eq!([0x05, 0x35, 0x15].map(|op| b.transfer(&[op, 0])[1]), [0x00, 0x02, 0x60]);
    b.transfer(&[0x06]);
    b.transfer(&[0x01, 7 << 2]); // protect everything
    assert!((10 * MS..11 * MS).contains(&wait_ready(&mut b)));
    assert_eq!(b.transfer(&[0x05, 0])[1], 0x1C);
    program(&mut b, 0, &[0]);
    assert_eq!(read(&mut b, 0, 1), [0xFF]);
    assert!(b.found("signal"));
    b.transfer(&[0x04]);
    b.transfer(&[0x50]);
    b.transfer(&[0x01, 0]); // volatile write: at once, lost at reset
    assert_eq!(b.transfer(&[0x05, 0])[1], 0);
    program(&mut b, 0, &[0]);
    assert_eq!(read(&mut b, 0, 1), [0]);
    b.transfer(&[0x66]);
    b.transfer(&[0x99]);
    assert_eq!(b.transfer(&[0x05, 0])[1], 0xFF, "deaf for 30 us");
    b.wait(30 * US);
    assert_eq!(b.transfer(&[0x05, 0])[1], 0x1C);
}

#[test]
fn write_protect_and_hold_pins() {
    // -IQ parts leave the factory with QE = 1: both pins are data lines and their level does not matter
    let mut b = bench();
    b.drive("HOLD", 0.0);
    assert_eq!(b.transfer(&[0x9F, 0, 0, 0])[1..], [0xEF, 0x40, 0x18]);
    let mut b = bench_with("W25Q128JVSIM", json!({}));
    assert_eq!(b.transfer(&[0x9F, 0, 0, 0])[1..], [0xEF, 0x70, 0x18]);
    b.drive("HOLD", 0.0);
    assert_eq!(b.transfer(&[0x9F, 0, 0, 0])[1..], [0xFF; 3]);
    b.drive("HOLD", 3.3);
    b.transfer(&[0x06]);
    b.transfer(&[0x01, 0x80]); // SRP hands the status registers to /WP
    wait_ready(&mut b);
    b.drive("WP", 0.0);
    b.transfer(&[0x06]);
    b.transfer(&[0x01, 0x00]);
    assert_eq!(b.transfer(&[0x05, 0])[1] & 0x81, 0x80);
    assert!(b.found("signal"));
    b.drive("WP", 3.3);
    b.transfer(&[0x01, 0x00]);
    wait_ready(&mut b);
    assert_eq!(b.transfer(&[0x05, 0])[1], 0);
}

#[test]
fn power_down_and_suspend() {
    let mut b = bench();
    program(&mut b, 0x1_0000, &[0x42]);
    b.transfer(&[0xB9]);
    b.wait(3 * US);
    assert_eq!(b.transfer(&[0x9F, 0])[1], 0xFF);
    b.transfer(&[0xAB]);
    b.wait(3 * US);
    assert_eq!(b.transfer(&[0x9F, 0])[1], 0xEF);

    b.transfer(&[0x06]);
    b.transfer(&command(0xD8, 0x2_0000, &[]));
    b.wait(50 * MS);
    b.transfer(&[0x75]);
    b.wait(20 * US);
    assert_eq!((b.transfer(&[0x05, 0])[1] & 1, b.transfer(&[0x35, 0])[1]), (0, 0x82));
    assert_eq!(read(&mut b, 0x1_0000, 1), [0x42]);
    b.transfer(&[0x7A]);
    let rest = wait_ready(&mut b) / MS;
    assert!((99..=100).contains(&rest), "{rest}");
}

#[test]
fn power_loss_keeps_data_but_not_a_running_program() {
    let mut b = bench();
    program(&mut b, 0, &[0x77; 256]);
    b.transfer(&[0x06]);
    b.transfer(&command(0x02, 0x100, &[0x00; 256]));
    b.wait(100 * US);
    b.drive("+3V3", 0.0);
    b.drive("+3V3", 3.3);
    assert!(b.found("signal"));
    b.wait(MS);
    b.transfer(&[0x06]);
    assert_eq!(b.transfer(&[0x05, 0])[1], 0, "no writes in the first 5 ms");
    b.wait(5 * MS);
    let data = read(&mut b, 0, 512);
    assert_eq!(data[..256], [0x77; 256]);
    assert_eq!((data[256], data[511]), (0x00, 0xFF));
}

#[test]
fn image_file_survives_a_restart() {
    let path = format!("{}/chips_flash.bin", env!("CARGO_TARGET_TMPDIR"));
    let _ = std::fs::remove_file(&path);
    let params = json!({ "file": path });
    let mut b = bench_with("W25Q128JVPIQ", params.clone());
    program(&mut b, 0x5_0010, b"blackbox");
    drop(b);
    let mut b = bench_with("W25Q128JVPIQ", params.clone());
    assert_eq!(read(&mut b, 0x5_0010, 8), b"blackbox");
    assert_eq!(read(&mut b, 0x5_000F, 1), [0xFF]);
    erase_sector(&mut b, 0x5_0000);
    erase_sector(&mut b, 0xFF_0000);
    assert!(std::fs::metadata(&path).unwrap().len() <= 0x6_0000, "erased space past the end is not written");
    drop(b);
    let mut b = bench_with("W25Q128JVPIQ", params);
    assert_eq!(read(&mut b, 0x5_0010, 8), [0xFF; 8]);
}

#[test]
fn too_much_voltage_is_reported() {
    let mut b = bench();
    b.drive("+3V3", 3.8);
    assert_eq!(b.transfer(&[0x9F, 0])[1], 0xEF, "out of spec, still alive");
    b.drive("+3V3", 0.0);
    b.drive("+3V3", 3.8);
    // it judges its supply when it may be used, 20 us after that has come (section 9.3)
    b.wait(21 * US);
    assert!(b.found("limits"));
    b.drive("+3V3", 5.0);
    let mut b = bench();
    b.drive("MOSI", 5.0);
    assert!(b.found("limits"), "a 5 V signal on a 3.3 V input");
}

#[test]
fn wiring_faults_silence_it() {
    let id = |pins: &[(&str, &str)], volts: f64| {
        let mut b = Bench::new(vec![part("U3", "W25Q128", "", json!({}), pins)]);
        b.drive("+3V3", volts);
        b.wait(50 * MS);
        b.transfer(&[0x9F, 0, 0, 0])[1..].to_vec()
    };
    assert_eq!(id(&PINS, 3.3), [0xEF, 0x40, 0x18]);
    assert_eq!(id(&PINS, 0.0), [0xFF; 3]);
    assert_eq!(id(&PINS, 2.0), [0xFF; 3], "brown-out");
    let mut pins = PINS;
    pins[2].1 = "";
    assert_eq!(id(&pins, 3.3), [0xFF; 3], "CS open");
    pins[2].1 = "GND";
    assert_eq!(id(&pins, 3.3), [0xFF; 3], "CS stuck low never starts an instruction");
    let mut pins = PINS;
    (pins[3].1, pins[4].1) = ("MOSI", "SCK");
    assert_eq!(id(&pins, 3.3), [0xFF; 3], "clock and data swapped");
}

/// 9.6: 50 MHz for 03h, 133 MHz for everything else, 104 MHz below 3 V.
#[test]
fn clock_limits_depend_on_instruction_and_supply() {
    let too_fast = |volts: f64, hz: u32, opcode: u8| {
        let mut b = bench();
        b.drive("+3V3", 0.0);
        for net in ["+3V3", "WP", "HOLD"] {
            b.drive(net, volts);
        }
        b.wait(50 * MS);
        b.hz = hz;
        b.transfer(&command(opcode, 0, &[0; 4]));
        b.found("limits")
    };
    assert!(!too_fast(3.3, 50_000_000, 0x03) && too_fast(3.3, 60_000_000, 0x03));
    assert!(!too_fast(3.3, 120_000_000, 0x0B) && too_fast(3.3, 140_000_000, 0x0B));
    assert!(!too_fast(2.9, 104_000_000, 0x0B) && too_fast(2.9, 120_000_000, 0x0B));
}

/// 7.1.4: "factory fixed" on -IQ parts. Drivers that clear both status registers do not bring /HOLD back.
#[test]
fn quad_enable_is_fixed_on_iq_parts() {
    let mut b = bench();
    b.release("HOLD");
    b.transfer(&[0x06]);
    b.transfer(&[0x01, 0, 0]);
    wait_ready(&mut b);
    assert_eq!(b.transfer(&[0x35, 0])[1], 0x02);
    assert!(!b.found("level"));
    let mut b = bench_with("W25Q128JVSIM", json!({}));
    b.transfer(&[0x06]);
    b.transfer(&[0x31, 0x02]);
    wait_ready(&mut b);
    b.transfer(&[0x06]);
    b.transfer(&[0x31, 0x00]);
    wait_ready(&mut b);
    assert_eq!(b.transfer(&[0x35, 0])[1], 0x00);
}

/// 8: everything but status reads and suspend is ignored while BUSY. Firmware that does not wait loses data.
#[test]
fn writing_without_waiting_is_reported() {
    let mut b = bench();
    program(&mut b, 0, &[1]);
    assert!(!b.found("signal"));
    b.transfer(&[0x06]);
    b.transfer(&command(0x02, 0x100, &[1]));
    b.transfer(&[0x06]);
    b.transfer(&command(0x02, 0x200, &[2]));
    assert!(b.found("signal"));
    wait_ready(&mut b);
    assert_eq!(read(&mut b, 0x200, 1), [0xFF]);
}

/// 9.1: a signal may be 0.4 V above VCC at most.
#[test]
fn signal_limits_follow_the_supply() {
    let mut b = bench();
    b.drive("MOSI", 3.3);
    assert!(!b.found("limits"));
    b.drive("+3V3", 2.8);
    assert!(!b.found("limits"), "only judged when the chip starts");
    b.drive("+3V3", 0.0);
    b.drive("+3V3", 2.8);
    assert!(b.found("limits"));
}

/// 6.1: modes 0 and 3.
#[test]
fn the_wrong_spi_mode_reads_garbage() {
    let id = |mode| {
        let mut b = bench();
        b.mode = mode;
        b.transfer(&[0x9F, 0, 0, 0])[1..].to_vec()
    };
    assert_eq!([id(0), id(3)], [[0xEF, 0x40, 0x18]; 2]);
    assert!(id(1) != [0xEF, 0x40, 0x18] && id(2) != [0xEF, 0x40, 0x18]);
}

/// Section 9.4, typical: 10 uA in standby, 20 mA while it writes or erases, 1 uA powered down.
#[test]
fn supply_current_follows_what_it_does() {
    let mut b = bench();
    let takes = |b: &Bench, microamperes: f64| {
        let is = b.fabric.measure("U3").unwrap().pins[0].amps * 1e6;
        assert!((is - microamperes).abs() < 0.02 * microamperes, "{is} uA instead of {microamperes} uA");
    };
    takes(&b, 10.0);
    b.transfer(&[0x06]);
    b.transfer(&command(0x20, 0, &[]));
    takes(&b, 20_000.0);
    wait_ready(&mut b);
    takes(&b, 10.0);
    b.transfer(&[0xB9]);
    takes(&b, 1.0);
    b.wait(MS);
    b.transfer(&[0xAB]);
    takes(&b, 10.0);
}
