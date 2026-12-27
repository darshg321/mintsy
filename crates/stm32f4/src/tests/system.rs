use super::rig::{RCC, Rig};
use crate::rcc::ResetCause;

const RTC: u32 = 0x4000_2800;
const PWR: u32 = 0x4000_7000;
const WWDG: u32 = 0x4000_2C00;

#[test]
fn clock_tree_reaches_168_mhz() {
    let mut rig = Rig::bare();
    assert_eq!(rig.soc.clock.hz(), 16_000_000);
    rig.full_speed();
    assert_eq!(rig.soc.clock.hz(), 168_000_000);
    assert_eq!(rig.soc.rcc.usb_hz(), Some(48_000_000));
    assert_eq!((rig.soc.rcc.apb_div, rig.soc.rcc.tim_div), ([4, 2], [2, 1]));
    rig.modify(RCC, 1 << 24, 0);
    assert_ne!(rig.read(RCC) & 1 << 25, 0, "the PLL in use cannot be switched off");
}

#[test]
fn oscillators_need_time() {
    let mut rig = Rig::bare();
    rig.modify(RCC, 0, 1 << 16);
    assert_eq!(rig.read(RCC) & 1 << 17, 0);
    rig.advance_ns(1_000_000);
    assert_ne!(rig.read(RCC) & 1 << 17, 0);
    rig.write(RCC + 0x0C, 1 << 11 | 1 << 12);
    assert!(rig.irq(5), "HSE ready interrupt");
    rig.write(RCC + 0x0C, 1 << 19 | 1 << 11);
    assert!(!rig.irq(5));
}

#[test]
fn backup_registers_and_flags_survive_a_software_reset() {
    let mut rig = Rig::bare();
    rig.write(RTC + 0x50, 1);
    assert_eq!(rig.read(RTC + 0x50), 0, "write-protected until DBP is set");
    rig.write(PWR, 1 << 8);
    rig.write(RTC + 0x50, 0xCAFE);
    rig.write(0x4002_4010, 0xBEEF);
    assert_eq!(rig.read(RCC + 0x74) >> 25, 0b111, "power-on");
    rig.write(RCC + 0x74, 1 << 24);
    assert_eq!(rig.read(RCC + 0x74) >> 25, 0);
    rig.soc.reset(&mut rig.mem, rig.now, ResetCause::Software);
    assert_eq!(rig.read(RCC + 0x74) >> 25, 0b1010, "software reset, seen at the pin too");
    rig.write(RCC + 0x40, 1 << 28);
    rig.write(RCC + 0x30, 1 << 18);
    assert_eq!((rig.read(RTC + 0x50), rig.read(0x4002_4010)), (0xCAFE, 0xBEEF));
    rig.soc.reset(&mut rig.mem, rig.now, ResetCause::PowerOn);
    rig.write(RCC + 0x40, 1 << 28);
    assert_eq!(rig.read(RTC + 0x50), 0);
}

#[test]
fn calendar_counts_seconds() {
    let mut rig = Rig::bare();
    rig.write(PWR, 1 << 8);
    rig.write(RCC + 0x74, 1);
    rig.advance_ns(100_000);
    rig.write(RCC + 0x70, 2 << 8 | 1 << 15);
    rig.write(RTC + 0x24, 0xCA);
    rig.write(RTC + 0x24, 0x53);
    rig.write(RTC + 0x0C, 1 << 7);
    assert_ne!(rig.read(RTC + 0x0C) & 1 << 6, 0);
    rig.write(RTC + 0x10, 249);
    rig.write(RTC + 0x10, 0x7F << 16 | 0xF9);
    rig.write(RTC, 0x23_5958);
    rig.write(RTC + 4, 0x26_1231 | 4 << 13);
    rig.write(RTC + 0x0C, 0);
    rig.advance_ns(3_000_000_000);
    assert_eq!(rig.read(RTC), 0x00_0001);
    assert_eq!(rig.read(RTC + 4), 0x27_0101 | 5 << 13);
}

#[test]
fn window_watchdog_warns_and_then_bites() {
    let mut rig = Rig::bare();
    rig.write(WWDG + 4, 0x7F | 1 << 9);
    rig.write(WWDG, 0xC2);
    rig.advance(2 * 4096 - 1);
    assert!(!rig.irq(0));
    rig.advance(1);
    assert!(rig.irq(0));
    assert_eq!(rig.soc.wwdg_bites_at(), rig.now + 4096);
}

#[test]
fn unmodelled_and_unmapped_addresses() {
    let mut rig = Rig::bare();
    assert_eq!(rig.read(0x4000_7400), 0);
    assert!(rig.found("mcu-unmodelled"));
    let now = rig.now;
    assert!(cortexm::Bus::read(&mut rig.soc, &mut rig.mem, 0x4000_9000, cortexm::Width::Word, now).is_err());
}

#[test]
fn memory_to_memory_dma_copies() {
    const STREAM: u32 = 0x4002_6400 + 0x10;
    let mut rig = Rig::bare();
    for n in 0..8 {
        rig.mem.write_u32(0x2000_0000 + n * 4, 0x1111_1111 * n).expect("SRAM");
    }
    rig.write(STREAM + 8, 0x2000_0000);
    rig.write(STREAM + 0x0C, 0x2000_1000);
    rig.write(STREAM + 4, 8);
    rig.write(STREAM, 2 << 6 | 1 << 9 | 1 << 10 | 2 << 11 | 2 << 13 | 1 << 4 | 1);
    rig.advance(100);
    assert!(rig.irq(56));
    assert_eq!(rig.mem.read_u32(0x2000_101C), Ok(0x7777_7777));
}

#[test]
fn a_missing_crystal_is_named() {
    let mut rig = Rig::with_crystal(None);
    rig.modify(RCC, 0, 1 << 16);
    rig.advance_ns(50_000_000);
    assert_eq!(rig.read(RCC) & 1 << 17, 0);
    assert!(rig.found("mcu-no-crystal"));
}

#[test]
fn a_wrong_crystal_gives_wrong_clocks() {
    let mut rig = Rig::with_crystal(Some(12e6));
    rig.full_speed();
    assert_eq!(rig.soc.clock.hz(), 252_000_000);
    assert!(rig.found("mcu-overclocked"));
    assert!(!rig.soc.usb_clock_ok());
}
