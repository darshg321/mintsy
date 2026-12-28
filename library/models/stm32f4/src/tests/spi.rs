use super::rig::{Rig, part};
use serde_json::json;

const SPI1: u32 = 0x4001_3000;
const DMA2: u32 = 0x4002_6400;
const RX: u32 = DMA2 + 0x10;
const TX: u32 = DMA2 + 0x10 + 3 * 0x18;
/// SPE, master, software NSS, CPOL, CPHA.
const CR1: u32 = 1 << 6 | 1 << 2 | 3 << 8 | 3;
const MEM: u32 = 0x2000_0000;

/// SPI1 on PA5, PA6, PA7 with the chip's clock on `clock`.
fn rig(clock: &str) -> Rig {
    let mut rig =
        Rig::with(vec![part("U2", "Echo", &json!({}), &[("CS", "PA4"), ("SCK", clock), ("SDI", "PA7"), ("SDO", "PA6")])]);
    rig.set("PA4", true);
    rig.mode("PA4", 1);
    rig.alternate(&[("PA5", 5), ("PA6", 5), ("PA7", 5)]);
    rig.write(SPI1, CR1 | 1 << 3); // PCLK2 / 4
    rig
}

fn exchange(rig: &mut Rig, value: u32) -> u32 {
    rig.write(SPI1 + 0x0C, value);
    assert_eq!(rig.read(SPI1 + 8) & 0x83, 0x82, "busy, nothing received, room for the next frame");
    rig.advance(31);
    assert_eq!(rig.read(SPI1 + 8) & 1, 0);
    rig.advance(1);
    assert_eq!(rig.read(SPI1 + 8) & 0x83, 0x03, "eight clocks of four cycles");
    rig.read(SPI1 + 0x0C)
}

fn start_dma(rig: &mut Rig, count: u32, tx_flags: u32) {
    for n in 0..count {
        rig.mem.write_u8(MEM + n, n as u8 + 1).expect("SRAM");
    }
    for (stream, address, control) in [(TX, MEM, 1 << 6 | tx_flags), (RX, MEM + 0x100, 1 << 4)] {
        rig.write(stream + 0x08, SPI1 + 0x0C);
        rig.write(stream + 0x0C, address);
        rig.write(stream + 0x04, count);
        rig.write(stream, 3 << 25 | 1 << 10 | control | 1);
    }
    rig.write(SPI1 + 4, 3);
}
fn received(rig: &Rig, count: u32) -> Vec<u8> {
    (0..count).map(|n| rig.mem.read_u8(MEM + 0x100 + n).expect("SRAM")).collect()
}

#[test]
fn polled_transfer_takes_its_time_and_needs_chip_select() {
    let mut rig = rig("PA5");
    assert_eq!(exchange(&mut rig, 0x11), 0xFF, "not selected: MISO floats high");
    rig.set("PA4", false);
    assert_eq!(exchange(&mut rig, 0x22), 0xA0);
    assert_eq!(exchange(&mut rig, 0x33), 0x23);
    assert_eq!(rig.state("U2"), json!([0x22, 0x33]));
}

#[test]
fn a_clock_pad_on_the_wrong_net_reads_all_ones() {
    let mut rig = rig("PC10");
    rig.set("PA4", false);
    assert_eq!(exchange(&mut rig, 0x22), 0xFF);
    assert_eq!(rig.state("U2"), json!([]));
    // and so does a signal the firmware never routed
    let mut rig = self::rig("PA5");
    rig.set("PA4", false);
    rig.mode("PA6", 0);
    assert_eq!(exchange(&mut rig, 0x22), 0xFF);
    assert_eq!(rig.state("U2"), json!([0x22]), "the chip itself heard the byte");
}

#[test]
fn a_dma_burst_is_one_event_at_its_real_end() {
    let mut rig = rig("PA5");
    rig.set("PA4", false);
    start_dma(&mut rig, 14, 0);
    assert_eq!(rig.advance(14 * 32 - 1), 0);
    assert!(!rig.irq(56));
    assert_eq!(rig.advance(1), 1);
    assert!(rig.irq(56));
    assert_eq!(received(&rig, 14), [0xA0, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14]);
    assert_eq!(rig.read(RX) & 1, 0, "the stream switched itself off");
    rig.write(DMA2 + 8, 0x3D);
    assert!(!rig.irq(56));
}

#[test]
fn progress_can_be_watched_and_stopped() {
    let mut rig = rig("PA5");
    rig.set("PA4", false);
    start_dma(&mut rig, 14, 1 << 4);
    rig.advance(5 * 32 + 3);
    assert_eq!((rig.read(RX + 4), rig.read(TX + 4)), (9, 7), "transmit runs two frames ahead");
    assert_eq!(received(&rig, 6), [0xA0, 2, 3, 4, 5, 0]);
    // the transmit stream ends two frames early
    rig.advance(7 * 32 - 4);
    assert!(!rig.irq(59));
    rig.advance(1);
    assert!(rig.irq(59) && !rig.irq(56));

    let mut rig = self::rig("PA5");
    rig.set("PA4", false);
    start_dma(&mut rig, 14, 0);
    rig.advance(3 * 32);
    rig.write(TX, 0);
    rig.write(RX, 0);
    rig.advance(100 * 32);
    assert_eq!(rig.state("U2"), json!([1, 2, 3, 4, 5]), "what the stream had fetched still goes out");
    assert_eq!(rig.read(SPI1 + 8) & 0x80, 0);
}

#[test]
fn unread_data_overruns() {
    let mut rig = rig("PA5");
    rig.set("PA4", false);
    rig.write(SPI1 + 0x0C, 1);
    rig.write(SPI1 + 0x0C, 2);
    assert_eq!(rig.read(SPI1 + 8) & 2, 0, "one frame waits");
    rig.advance(64);
    assert_eq!(rig.read(SPI1 + 8) & 0x41, 0x41);
    assert_eq!(rig.read(SPI1 + 0x0C), 0xA0, "the first frame is kept");
    rig.read(SPI1 + 8);
    assert_eq!(rig.read(SPI1 + 8) & 0x40, 0);
}

#[test]
fn dma_cannot_reach_core_coupled_memory() {
    let mut rig = rig("PA5");
    rig.write(TX + 0x08, SPI1 + 0x0C);
    rig.write(TX + 0x0C, 0x1000_0000);
    rig.write(TX + 0x04, 4);
    rig.write(TX, 3 << 25 | 1 << 10 | 1 << 6 | 1 << 2 | 1);
    rig.write(SPI1 + 4, 2);
    assert!(rig.irq(59), "transfer error");
    assert_eq!(rig.read(TX) & 1, 0);
}
