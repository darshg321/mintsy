//! SPI2 and SPI3 with GDMA by register access, as Arduino's `esp32-hal-spi.c`, `spi_ll.h` and `gdma_ll.h` do it.
#![allow(clippy::decimal_bitwise_operands)] // counts of bits
use crate::interrupt::source;
use crate::rig::{RAM, Rig, part};
use board::PartSpec;
use serde_json::json;

const SPI2: u32 = 0x6002_4000;
const ADDR: u32 = 0x04;
const CTRL: u32 = 0x08;
const CLOCK: u32 = 0x0C;
const USER: u32 = 0x10;
const USER1: u32 = 0x14;
const USER2: u32 = 0x18;
const DLEN: u32 = 0x1C;
const MISC: u32 = 0x20;
const DMA_CONF: u32 = 0x30;
const INT_ENA: u32 = 0x34;
const INT_CLR: u32 = 0x38;
const INT_RAW: u32 = 0x3C;
const W0: u32 = 0x98;
const GDMA: u32 = 0x6003_F000;

const TRANS_DONE: u32 = 1 << 12;
const OWNER: u32 = 1 << 31;
const EOF: u32 = 1 << 30;

fn memory(cs: &str) -> PartSpec {
    part("U2", "Memory", &[("CS", cs), ("CLK", "GPIO12"), ("DI", "GPIO11"), ("DO", "GPIO13")], &json!({}))
}

/// SPI2 on GPIO10 to GPIO13 through IO MUX, 10 MHz, mode 0.
fn rig() -> Rig {
    rig_with(memory("GPIO10"))
}
fn rig_with(memory: PartSpec) -> Rig {
    let mut rig = Rig::with(vec![memory]);
    rig.enable(0, 6);
    rig.enable(1, 6);
    for pad in 10..=13 {
        rig.write(0x6000_9004 + pad * 4, 4 << 12 | 2 << 10 | 1 << 9);
    }
    for (offset, value) in [(0xE0, 0), (MISC, 0x3E), (USER, 0), (USER1, 0), (CTRL, 0), (DMA_CONF, 0)] {
        rig.spi(offset, value);
    }
    rig.spi(0xE8, 7); // PLL_F80M
    rig.spi(CLOCK, 7 << 12 | 3 << 6 | 7);
    rig.spi(INT_CLR, 0x1F_FFFF);
    rig
}

impl Rig {
    fn spi(&mut self, offset: u32, value: u32) {
        self.write(SPI2 + offset, value);
    }
    /// `cmd.update`, `cmd.usr`, wait. Returns how long it took.
    fn go(&mut self) -> u64 {
        self.spi(0, 1 << 23);
        assert_eq!(self.read(SPI2) >> 23 & 1, 0);
        self.spi(0, 1 << 24);
        let from = self.soc.ns();
        for _ in 0..100_000 {
            if self.read(SPI2) >> 24 & 1 == 0 {
                return self.soc.ns() - from;
            }
            self.run(100);
        }
        panic!("the operation does not end");
    }
    fn descriptor(&mut self, index: u32, control: u32, buffer: u32, last: bool) -> u32 {
        let at = RAM + index * 12;
        for (n, word) in [control, buffer, if last { 0 } else { at + 12 }].into_iter().enumerate() {
            self.mem.write_u32(at + n as u32 * 4, word).unwrap();
        }
        at
    }
    fn channel(&mut self, n: u32, out: bool, peripheral: u32, list: u32) {
        let base = GDMA + n * 0xC0 + if out { 0x60 } else { 0 };
        self.write(base, 1);
        self.write(base, 0);
        self.write(base + 0x48, peripheral);
        self.write(base + 0x10, 0x1F);
        self.write(base + 0x20, list & 0xF_FFFF | if out { 1 << 21 } else { 1 << 22 });
    }
    fn bytes(&self, address: u32, count: usize) -> Vec<u8> {
        let mut bytes = vec![0; count];
        self.mem.read(address, &mut bytes).unwrap();
        bytes
    }
}

/// `spi_master`: command phase and a half-duplex answer, with the select line of the peripheral.
#[test]
fn reads_an_identification() {
    let mut rig = rig();
    rig.spi(USER, 1 << 31 | 1 << 28 | 1 << 7 | 1 << 6);
    rig.spi(USER1, 1 << 22 | 1 << 17);
    rig.spi(USER2, 7 << 28 | 0x9F);
    rig.spi(DLEN, 23);
    rig.spi(INT_ENA, TRANS_DONE);
    assert!(rig.volts(10) > 3.2);
    let took = rig.go();
    assert_eq!(rig.read(SPI2 + W0) & 0xFF_FFFF, 0x18_40EF);
    assert_eq!(rig.state("U2")["log"], "[9f ef 40 18]");
    // 2 clocks before, 32 bits, 2 after, at 10 MHz
    assert!((3600..3701).contains(&took), "{took}");
    assert!(rig.volts(10) > 3.2);
    assert!(rig.soc.matrix.level(source::SPI));
    rig.spi(INT_CLR, TRANS_DONE);
    assert!(!rig.soc.matrix.level(source::SPI));
    // the driver enters its handler for the first time through DMA_INT_SET
    rig.spi(0x44, TRANS_DONE);
    assert!(rig.soc.matrix.level(source::SPI));
}

/// Nothing but clocks, as many as a phase of whole bytes holds.
#[test]
fn an_operation_may_consist_of_dummy_clocks_only() {
    let mut rig = rig();
    rig.spi(USER, 1 << 29);
    rig.spi(USER1, 63);
    let took = rig.go();
    assert!((6400..6701).contains(&took), "{took}"); // at 10 MHz
}

/// Arduino: full duplex from the W registers, select line by GPIO, MSB and LSB first.
#[test]
fn arduino_transfers_bytes_in_both_directions() {
    let mut rig = rig();
    rig.pad(10, 0);
    rig.write(0x6000_4008, 1 << 10);
    rig.write(0x6000_4024, 1 << 10);
    rig.spi(MISC, 0);
    rig.spi(USER, 1 << 27 | 1 << 28 | 1);
    rig.write(0x6000_400C, 1 << 10); // digitalWrite(SS, LOW)
    let mut transfer = |out: u8| {
        rig.spi(DLEN, 7);
        rig.spi(W0, u32::from(out));
        rig.go();
        rig.read(SPI2 + W0) as u8
    };
    let answers = [0x03, 0x00, 0x12, 0x34, 0xFF, 0xFF].map(&mut transfer);
    assert_eq!(answers[4..], [0x34, 0x35]);
    rig.write(0x6000_4008, 1 << 10);
    assert_eq!(rig.state("U2")["log"], "[03 00 12 34 34 35]");
    rig.write(0x6000_400C, 1 << 10);
    rig.spi(CTRL, 1 << 25 | 1 << 23);
    rig.spi(DLEN, 31);
    rig.spi(W0, 0x0048_00C0); // 03, 00, 12, 00 the other way round
    rig.go();
    rig.spi(DLEN, 7);
    rig.go();
    assert_eq!(rig.read(SPI2 + W0) as u8, 0x00_u8.reverse_bits());
    rig.go();
    assert_eq!(rig.read(SPI2 + W0) as u8, 0x01_u8.reverse_bits());
}

#[test]
fn the_clock_mode_and_speed_reach_the_chip() {
    let mut rig = rig();
    rig.spi(USER, 1 << 27 | 1 << 28 | 1);
    rig.spi(DLEN, 7);
    // (CK_IDLE_EDGE, CK_OUT_EDGE) of spiTransaction for modes 0 to 3
    for (mode, (idle, out)) in [(0, 0), (0, 1), (1, 1), (1, 0)].into_iter().enumerate() {
        rig.spi(MISC, 0x3E | idle << 29);
        rig.modify(SPI2 + USER, 1 << 9, out << 9);
        assert_eq!(rig.volts(12) > 1.0, idle == 1, "resting level of mode {mode}");
        rig.go();
        let wrong = rig.soc.fabric.findings().iter().filter(|f| f.kind.name() == "signal").map(|f| f.count).sum::<u64>();
        assert_eq!(wrong, [0, 1, 2, 2][mode], "the chip takes modes 0 and 3");
    }
    assert!(!rig.found("limits"));
    rig.spi(CLOCK, 1 << 31);
    rig.go();
    assert!(rig.found("limits")); // 80 MHz
}

/// Command, address and dummy bits, then a long answer over two buffers.
#[test]
fn dma_fills_a_list_of_buffers() {
    let mut rig = rig();
    let first = rig.descriptor(0, OWNER | 200, RAM + 0x1000, false);
    rig.descriptor(1, OWNER | 200, RAM + 0x2000, true);
    rig.channel(1, false, 0, first);
    rig.spi(DMA_CONF, 1 << 27);
    rig.spi(USER, 1 << 31 | 1 << 30 | 1 << 29 | 1 << 28);
    rig.spi(USER1, 23 << 27 | 7);
    rig.spi(USER2, 7 << 28 | 0x0B); // fast read: a dummy byte after the address
    rig.spi(ADDR, 0x12_3456 << 8);
    rig.spi(DLEN, 300 * 8 - 1);
    rig.go();
    let expected: Vec<u8> = (0..300_u32).map(|n| (0x56 + n) as u8).collect();
    assert_eq!(rig.bytes(RAM + 0x1000, 200), expected[..200]);
    assert_eq!(rig.bytes(RAM + 0x2000, 101), [&expected[200..], &[0]].concat());
    // owner back to the CPU, lengths, and the end of the frame in the second one only
    assert_eq!(rig.mem.read_u32(RAM), Ok(200 << 12 | 200));
    assert_eq!(rig.mem.read_u32(RAM + 12), Ok(EOF | 100 << 12 | 200));
    assert_eq!(rig.read(GDMA + 0xC0 + 0x08), 3); // DONE, SUC_EOF
    assert_eq!(rig.read(GDMA + 0xC0 + 0x28), RAM + 12);
    assert!(rig.soc.matrix.level(source::DMA_IN + 1));
}

#[test]
fn dma_feeds_a_transfer_and_notices_when_data_runs_out() {
    let mut rig = rig();
    rig.mem.write(RAM + 0x1000, &[0x02, 0, 0x40, 0]).unwrap();
    rig.mem.write(RAM + 0x1100, b"written by dma").unwrap();
    let list = rig.descriptor(0, OWNER | 4 << 12 | 4, RAM + 0x1000, false);
    rig.descriptor(1, OWNER | EOF | 14 << 12 | 16, RAM + 0x1100, true);
    rig.channel(0, true, 0, list);
    rig.spi(DMA_CONF, 1 << 28);
    rig.spi(USER, 1 << 27);
    rig.spi(DLEN, 18 * 8 - 1);
    rig.go();
    assert_eq!(rig.read(SPI2 + INT_RAW) & 2, 0);
    assert_eq!(rig.read(GDMA + 0x68), 0b1011); // DONE, EOF, TOTAL_EOF
    assert_eq!(rig.read(GDMA + 0x88), list + 12);
    assert_eq!(rig.state("U2")["log"], "[02 00 40 00 77 72 69 74 74 65 6e 20 62 79 20 64 6d 61]");
    rig.go();
    assert_eq!(rig.read(SPI2 + INT_RAW) & 2, 2); // OUTFIFO_EMPTY_ERR
}

#[test]
fn a_wire_from_output_to_input_echoes() {
    let mut rig = Rig::new(&[("GPIO35", "GPIO37", 0.01)]);
    rig.enable(0, 16);
    let spi3 = 0x6002_5000;
    rig.route_out(35, 68); // SPI3_D
    rig.route_in(35, 67); // SPI3_Q from the same pad
    rig.pad(35, 0);
    rig.write(spi3 + USER, 1 << 27 | 1 << 28 | 1);
    rig.write(spi3 + DLEN, 31);
    rig.write(spi3 + W0, 0xCAFE_1234);
    rig.write(spi3, 1 << 24);
    rig.run(10_000);
    assert_eq!(rig.read(spi3 + W0), 0xCAFE_1234);
    // nothing routed: zeros
    rig.write(0x6000_4154 + 67 * 4, 0);
    rig.write(spi3, 1 << 24);
    rig.run(10_000);
    assert_eq!(rig.read(spi3 + W0), 0);
}

/// `esp_async_memcpy`: two buffers into one.
#[test]
fn gdma_copies_memory() {
    let mut rig = Rig::new(&[]);
    rig.enable(1, 6);
    let data: Vec<u8> = (0..=255).collect();
    rig.mem.write(RAM + 0x1000, &data).unwrap();
    let from = rig.descriptor(0, OWNER | 100 << 12 | 100, RAM + 0x1000, false);
    rig.descriptor(1, OWNER | EOF | 50 << 12 | 50, RAM + 0x1080, true);
    let to = rig.descriptor(4, OWNER | 1000, RAM + 0x4000, true);
    let base = GDMA + 2 * 0xC0;
    rig.write(base, 1 << 4);
    rig.write(base + 0x10, 2);
    rig.write(base + 0x20, to & 0xF_FFFF | 1 << 22);
    rig.write(base + 0x80, from & 0xF_FFFF | 1 << 21);
    let took = rig.wait(source::DMA_IN + 2, 100_000);
    assert!((500..5000).contains(&took), "{took}");
    assert_eq!(rig.bytes(RAM + 0x4000, 150), [&data[..100], &data[128..178]].concat());
    assert_eq!(rig.mem.read_u32(to), Ok(EOF | 150 << 12 | 1000));
}

#[test]
fn a_bad_descriptor_stops_the_channel() {
    let mut rig = rig();
    let list = rig.descriptor(0, 64, 0x4000_0000, true);
    rig.channel(3, false, 0, list);
    rig.spi(DMA_CONF, 1 << 27);
    rig.spi(USER, 1 << 28);
    rig.spi(DLEN, 63);
    rig.go();
    assert_eq!(rig.read(GDMA + 3 * 0xC0 + 0x08), 1 << 3);
    assert_eq!(rig.read(SPI2 + INT_RAW) & 1, 1); // INFIFO_FULL_ERR
}

/// `spi_device_transmit` with `SPI_TRANS_MODE_QIO` to a flash chip: 6Bh, address and eight dummy clocks on one line, data on four.
#[test]
fn a_flash_chip_is_read_on_four_lines() {
    let quad = [("CS", "GPIO10"), ("CLK", "GPIO12"), ("DI", "GPIO11"), ("DO", "GPIO13"), ("WP", "GPIO14"), ("HOLD", "GPIO9")];
    let mut rig = rig_with(part("U2", "Memory", &quad, &json!({})));
    for pad in [9, 14] {
        rig.write(0x6000_9004 + pad * 4, 4 << 12 | 2 << 10 | 1 << 9);
    }
    rig.spi(USER2, 7 << 28 | 0x6B);
    rig.spi(USER1, 23 << 27 | 7);
    rig.spi(ADDR, 0x00_12_40 << 8);
    rig.spi(DLEN, 16 * 8 - 1);
    rig.spi(CTRL, 1 << 15); // FREAD_QUAD
    rig.spi(USER, 1 << 31 | 1 << 30 | 1 << 29 | 1 << 28);
    let took = rig.go();
    // 8 + 24 + 8 clocks and two for each byte, at 10 MHz
    assert!(took.abs_diff(7_200) < 400, "{took}");
    assert_eq!([0, 4].map(|at| rig.read(SPI2 + W0 + at)), [0x4342_4140, 0x4746_4544]);
    assert!(rig.soc.fabric.findings().is_empty(), "{:?}", rig.soc.fabric.findings());
}
