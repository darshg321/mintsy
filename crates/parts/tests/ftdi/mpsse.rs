use crate::bench::{Bench, MS, US, bits, part, sampled};
use board::Ns;
use serde_json::json;

const CLOCK: &str = "ADBUS0";
const OUT: &str = "ADBUS1";
const SELECT: &str = "ADBUS3";
const WAIT: &str = "ADBUS5";

/// Both ends of the data on one wire.
fn looped() -> Bench {
    Bench::configured(&[("ADBUS2", OUT)], vec![])
}

/// An unknown command is echoed after 0xFA. Every program that uses the MPSSE synchronises this way.
#[test]
fn unknown_commands_are_sent_back() {
    let mut bench = looped();
    bench.mpsse(0);
    assert_eq!(bench.exchange(&[0xAA], 2), [0xFA, 0xAA]);
    assert_eq!(bench.exchange(&[0xAB, 0x9E], 4), [0xFA, 0xAB, 0xFA, 0x9E], "0x9E is for the FT232H");
    // AN_108, 3.1: only when bit 7 of the unknown command is high
    assert_eq!(bench.exchange(&[0x00, 0xAA], 2), [0xFA, 0xAA]);
}

/// Every documented way to send bits, with the clock at rest at the level that goes with it: the chip at the other end takes the
/// bit at the edge in the middle of it. The same as whole bytes and as single bits.
#[test]
fn data_goes_out_on_either_edge_in_either_order() {
    for (op, rest_high) in [(0x11_u8, false), (0x10, true), (0x19, false), (0x18, true)] {
        for bitwise in [false, true] {
            let mut bench = looped();
            bench.mpsse(9); // 3 MHz
            bench.write(1, &[0x8C, 0x8D, 0x80, u8::from(rest_high), 0x0B]);
            bench.wait(5 * US);
            bench.trace();
            let lsb_first = op & 8 != 0;
            let sent = [0xA5_u8, 0x3C, 0x81];
            if bitwise {
                bench.write(1, &sent.iter().flat_map(|byte| [op | 2, 7, *byte]).collect::<Vec<u8>>());
            } else {
                // loopback keeps it from passing whole bytes to the board
                bench.write(1, &[&[0x84, op, 2, 0][..], &sent].concat());
            }
            bench.wait(50 * US);
            let (levels, _) = bench.trace();
            let (got, times) = sampled(&levels, CLOCK, OUT, false, !rest_high);
            let wanted: Vec<bool> = sent.iter().flat_map(|byte| bits(*byte, 8, lsb_first)).collect();
            assert_eq!(got, wanted, "{op:#x} bitwise {bitwise}: {levels:?}");
            let gaps: Vec<Ns> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
            assert!(gaps.iter().all(|gap| (332..=350).contains(gap)), "3 MHz: {gaps:?}");
            assert_eq!(bench.high(CLOCK), rest_high);
        }
    }
}

/// Reading on the edge in the middle of a bit, or on the one at its end, just before the data moves. pyftdi reads on
/// both.
#[test]
fn data_comes_in_on_either_edge_in_either_order() {
    for (op, rest_high) in [(0x31_u8, false), (0x34, true), (0x39, false), (0x3C, true), (0x35, false), (0x30, true)] {
        let mut bench = looped();
        bench.mpsse(1);
        bench.write(1, &[0x80, u8::from(rest_high), 0x0B]);
        assert_eq!(bench.exchange(&[0x96, 0x97, op, 1, 0, 0x5A, 0xC3], 2), [0x5A, 0xC3], "{op:#x}");
        // five bits: at the bottom when the highest comes first, at the top when the lowest does
        let lsb_first = op & 8 != 0;
        let (byte, wanted) = if lsb_first { (0b10110, 0b1011_0000) } else { (0b1011_0000, 0b10110) };
        assert_eq!(bench.exchange(&[op | 2, 4, byte], 1), [wanted], "{op:#x}");
    }
}

/// Datasheet, 4.6: up to 30 MHz; with "divide by 5" up to 6 MHz, which is how the chip starts.
#[test]
fn the_clock_is_divided() {
    let rate = |bench: &mut Bench, setup: &[u8]| {
        bench.write(1, &[setup, &[0x84, 0x11, 4, 0, 1, 2, 3, 4, 5]].concat());
        bench.wait(MS);
        let (levels, _) = bench.trace();
        let (bits, times) = sampled(&levels, CLOCK, OUT, false, true);
        assert_eq!(bits.len(), 40);
        39e9 / (times[39] - times[0]) as f64
    };
    let mut bench = looped();
    bench.order(0x0B, 0x0200, 1);
    bench.write(1, &[0x80, 0, 0x0B]);
    bench.fabric.set_trace(true);
    bench.wait(10 * US);
    bench.trace();
    let cases: [(&[u8], f64); 6] = [
        (&[], 6e6),
        (&[0x86, 5, 0], 1e6),
        (&[0x8A], 5e6),
        (&[0x86, 0, 0], 30e6),
        (&[0x86, 0x2B, 0x01], 100e3),
        (&[0x8B, 0x86, 0, 0], 6e6),
    ];
    for (setup, hz) in cases {
        let got = rate(&mut bench, setup);
        assert!((got / hz - 1.0).abs() < 0.002, "{setup:02x?}: {got} instead of {hz}");
    }
}

/// Three phases, for I2C: the data is there before the clock rises and still there after it fell.
#[test]
fn three_phase_clocking_holds_the_data() {
    let mut bench = looped();
    bench.mpsse(29); // 1 MHz, so 667 kHz with three phases
    bench.write(1, &[0x8C, 0x11, 0, 0, 0x6A]);
    bench.wait(50 * US);
    let (levels, _) = bench.trace();
    let wanted = bits(0x6A, 8, false);
    let (rising, times) = sampled(&levels, CLOCK, OUT, false, true);
    assert_eq!((rising, sampled(&levels, CLOCK, OUT, false, false).0), (wanted.clone(), wanted));
    assert_eq!(times[1] - times[0], 1500);
    for (time, ..) in levels.iter().filter(|(_, net, _)| net == OUT) {
        let before = levels.iter().filter(|(_, net, high)| net == CLOCK && !high).map(|(at, ..)| at);
        assert!(before.filter(|at| *at <= time).all(|at| time - at >= 500), "data moves half a period after the clock fell");
    }
}

/// JTAG: TMS from the lowest bit, while TDI has bit 7 of the data for the whole command.
#[test]
fn tms_commands() {
    let mut bench = Bench::configured(&[("ADBUS2", SELECT)], vec![]);
    bench.mpsse(5);
    // five clocks with TMS high, then low once: test logic reset, run test idle
    bench.write(1, &[0x4B, 5, 0b1001_1111]);
    bench.wait(20 * US);
    let (levels, _) = bench.trace();
    let (select, _) = sampled(&levels, CLOCK, SELECT, true, true);
    assert_eq!(select, [true, true, true, true, true, false]);
    assert_eq!(sampled(&levels, CLOCK, OUT, false, true).0, [true; 6]);
    // TDO on TMS's wire: the answer has the bits at the top, as with every read from the lowest bit
    assert_eq!(bench.exchange(&[0x6B, 6, 0b0101_1001], 1), [0b1011_0010]);
}

#[test]
fn pins_of_both_buses() {
    let mut bench = Bench::configured(&[], vec![]);
    bench.mpsse(0);
    bench.drive("ADBUS6", 0.0);
    bench.drive("ACBUS1", 0.0);
    // low: clock, data, select and GPIOL0 out; high: ACBUS0 and ACBUS7 out
    let answer = bench.exchange(&[0x80, 0x18, 0x1B, 0x82, 0x81, 0x81, 0x81, 0x83], 2);
    assert_eq!(answer, [0b1011_1100, 0b1111_1101], "outputs as set, inputs pulled up, ADBUS6 and ACBUS1 held low");
    assert!(bench.high("ADBUS4") && !bench.high(CLOCK) && bench.high("ACBUS7"));
    bench.exchange(&[0x82, 0x00, 0x81, 0x81], 1);
    assert!(!bench.high("ACBUS7") && !bench.high("ACBUS0") && bench.high("ACBUS2"));
}

#[test]
fn it_waits_for_a_pin() {
    let mut bench = Bench::configured(&[], vec![]);
    bench.mpsse(0);
    bench.drive(WAIT, 3.3);
    bench.write(1, &[0x89, 0x80, 0x00, 0x0B, 0x88, 0x80, 0x08, 0x0B]);
    bench.wait(MS);
    assert!(bench.high(SELECT));
    bench.drive(WAIT, 0.0);
    bench.wait(US);
    assert!(!bench.high(SELECT), "0x89 ends when the pin is low");
    bench.drive(WAIT, 3.3);
    bench.wait(US);
    assert!(bench.high(SELECT), "and 0x88 when it is high");
    assert!(bench.trace().0.iter().all(|(_, net, _)| net != CLOCK));
}

/// Clocks without data: 0x8E counts bits, 0x8F bytes, 0x9C and 0x9D bytes unless GPIOL1 ends it.
#[test]
fn clocks_without_data() {
    let mut bench = Bench::configured(&[], vec![]);
    bench.mpsse(2); // 10 MHz
    bench.drive(WAIT, 0.0);
    let pulses = |bench: &mut Bench, commands: &[u8]| {
        bench.write(1, commands);
        bench.wait(20 * US);
        let (levels, _) = bench.trace();
        assert!(levels.iter().all(|(_, net, _)| net != OUT));
        sampled(&levels, CLOCK, OUT, false, true).0.len()
    };
    assert_eq!(pulses(&mut bench, &[0x8E, 2]), 3);
    assert_eq!(pulses(&mut bench, &[0x9C, 3, 0]), 32);
    assert_eq!(pulses(&mut bench, &[0x9D, 3, 0]), 0, "it is low already");
    bench.write(1, &[0x9C, 0xFF, 0]);
    bench.wait(2 * US);
    bench.drive(WAIT, 3.3);
    bench.wait(100 * US);
    let count = sampled(&bench.trace().0, CLOCK, OUT, false, true).0.len();
    assert!((18..=22).contains(&count), "stopped after two microseconds: {count}");
}

/// 0x94 and 0x95 clock on their own until GPIOL1 is high or low. The Icey board was measured with 0x95 at a shift clock
/// of 30 MHz: 15 MHz on the pin.
#[test]
fn a_free_running_clock() {
    let mut bench = Bench::configured(&[], vec![]);
    bench.mpsse(0);
    bench.drive(WAIT, 3.3);
    bench.write(1, &[0x95]);
    bench.wait(MS);
    let clock = bench.clock(CLOCK).expect("runs");
    assert_eq!((clock.hz(), clock.rising), (15e6, true));
    assert!(bench.trace().0.is_empty(), "one announcement instead of edges");
    // commands wait meanwhile
    bench.write(1, &[0x80, 0x00, 0x0B]);
    bench.wait(MS);
    assert!(bench.high(SELECT) && bench.clock(CLOCK).is_some());
    bench.drive(WAIT, 0.0);
    bench.wait(US);
    assert!(!bench.high(SELECT) && bench.clock(CLOCK).is_none() && !bench.high(CLOCK));
    // the program goes away without a word, the next one resets the mode
    bench.write(1, &[0x94]);
    bench.wait(MS);
    assert!(bench.clock(CLOCK).is_some());
    bench.order(0x0B, 0x0000, 1);
    assert!(bench.clock(CLOCK).is_none() && bench.high("ADBUS0"), "TXD of a UART");
}

/// Adaptive clocking: the next edge waits until GPIOL3 has followed the last one.
#[test]
fn adaptive_clocking() {
    let follower = part("U9", "Follower", &json!({}), &[("IN", CLOCK), ("OUT", "ADBUS7")]);
    let mut bench = Bench::configured(&[("ADBUS2", OUT)], vec![follower]);
    bench.mpsse(0);
    bench.write(1, &[0x96]);
    assert_eq!(bench.exchange(&[0x31, 1, 0, 0x96, 0x0F], 2), [0x96, 0x0F]);
    let (levels, _) = bench.trace();
    let (_, times) = sampled(&levels, CLOCK, OUT, false, true);
    let gaps: Vec<Ns> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert!(times.len() == 16 && gaps.iter().all(|gap| (1400..1500).contains(gap)), "{gaps:?}");
}

/// Data that comes later than the command that announces it, one byte at a time.
#[test]
fn a_command_may_arrive_in_pieces() {
    let mut bench = looped();
    bench.mpsse(0);
    for byte in [0x31, 0x02, 0x00, 0x11, 0x22] {
        bench.write(1, &[byte]);
        bench.wait(3 * US);
    }
    assert_eq!(bench.exchange(&[0x33], 3), [0x11, 0x22, 0x33]);
}

fn flash() -> Bench {
    let pins = [("VCC", "VCC"), ("GND", "GND"), ("CS", SELECT), ("CLK", CLOCK), ("DI", OUT), ("DO", "ADBUS2")];
    Bench::configured(&[], vec![part("U4", "W25Q128", &json!({}), &pins)])
}

/// The transfers of `SpiPort.exchange` in pyftdi with a real chip model at the end: identification, write enable, page
/// program and read back, at the 6 MHz of iceyprog and at 30 MHz.
#[test]
fn a_flash_on_the_spi_bus() {
    for divisor in [4, 0] {
        let mut bench = flash();
        bench.mpsse(divisor);
        bench.wait(10 * MS);
        let command = |bench: &mut Bench, out: &[u8], count: u16| {
            let length = (out.len() as u16 - 1).to_le_bytes();
            let mut commands = vec![0x80, 0x00, 0x0B, 0x11, length[0], length[1]];
            commands.extend(out);
            if count > 0 {
                let length = (count - 1).to_le_bytes();
                commands.extend([0x24, length[0], length[1], 0x87]);
            }
            bench.write(1, &commands);
            bench.write(1, &[0x80, 0x08, 0x0B, 0x87]);
            let data = bench.read(1, usize::from(count));
            bench.wait(20 * US);
            data
        };
        assert_eq!(command(&mut bench, &[0x9F], 3), [0xEF, 0x40, 0x18]);
        command(&mut bench, &[0x06], 0);
        let page: Vec<u8> = (0..=255).map(|n: u8| n.wrapping_mul(73) ^ 0x55).collect();
        command(&mut bench, &[&[0x02, 0x01, 0x23, 0x00][..], &page].concat(), 0);
        bench.wait(5 * MS);
        assert_eq!(command(&mut bench, &[0x05], 1), [0]);
        assert_eq!(command(&mut bench, &[0x03, 0x01, 0x23, 0x00], 256), page);
        assert!(!bench.found("limits"), "{:?}", bench.fabric.findings());
        assert!(bench.trace().1.len() > 500, "as whole bytes");
    }
}

/// Speed of the byte path: a bitstream of 104 KB at 15 MHz takes 55 ms of board time and must not take long here.
#[test]
fn a_bitstream_goes_through() {
    let mut bench = flash();
    bench.mpsse(1);
    let data: Vec<u8> = (0..104_090_u32).map(|n| ((n * 31) >> 3) as u8).collect();
    bench.write(1, &[0x80, 0x00, 0x0B]);
    bench.trace();
    let (start, wall) = (bench.fabric.now(), std::time::Instant::now());
    let mut sent = Vec::new();
    for block in data.chunks(4096) {
        let [low, high] = (block.len() as u16 - 1).to_le_bytes();
        bench.write(1, &[&[0x11, low, high][..], block].concat());
        sent.extend(bench.trace().1);
    }
    bench.wait(5 * MS);
    sent.extend(bench.trace().1);
    assert!(sent.iter().map(|(mosi, _)| *mosi).eq(data.iter().copied()));
    let time = bench.fabric.now() - start;
    assert!((55 * MS..75 * MS).contains(&time), "{time}");
    eprintln!("{} bytes in {:?}", data.len(), wall.elapsed());
}

#[test]
fn power_goes_in_the_middle_of_a_shift() {
    let mut bench = looped();
    bench.mpsse(0xFFFF);
    bench.write(1, &[0x31, 1, 0, 0x55, 0xAA]);
    bench.wait(US);
    bench.drive("VCC", 0.0);
    bench.wait(10 * MS);
    bench.drive("VCC", 3.3);
    bench.control([0x00, 9, 1, 0, 0, 0, 0, 0]);
    bench.mpsse(0);
    assert_eq!(bench.exchange(&[0x31, 0, 0, 0x42], 1), [0x42]);
}
