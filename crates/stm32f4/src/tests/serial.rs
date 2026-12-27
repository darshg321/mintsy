use super::rig::{Rig, part};
use serde_json::json;

const USART1: u32 = 0x4001_1000;
const DMA2: u32 = 0x4002_6400;
const TE: u32 = 1 << 3;
const RE: u32 = 1 << 2;
const UE: u32 = 1 << 13;
const MEM: u32 = 0x2000_0000;
/// 16 MHz / 139 = 115108 baud.
const BRR: u32 = 139;
const FRAME: u64 = 1390;

fn rig(cr1: u32, cr3: u32) -> Rig {
    let mut rig = Rig::with(vec![part("T", "Wire", &json!({}), &[("W", "PB6")]), part("R", "Wire", &json!({}), &[("W", "PB7")])]);
    rig.alternate(&[("PB6", 7), ("PB7", 7)]);
    rig.pull("PB6", 1);
    rig.write(USART1 + 0x08, BRR);
    rig.write(USART1 + 0x14, cr3);
    rig.write(USART1 + 0x0C, UE | cr1);
    rig
}

#[test]
fn characters_leave_one_after_the_other() {
    let mut rig = rig(TE, 0);
    assert_eq!(rig.read(USART1) & 0xC0, 0xC0);
    rig.write(USART1 + 4, 0x55);
    assert_eq!(rig.read(USART1) & 0xC0, 0x80, "moved straight to the shift register");
    rig.write(USART1 + 4, 0xAA);
    assert_eq!(rig.read(USART1) & 0xC0, 0);
    rig.advance(FRAME);
    assert_eq!(rig.read(USART1) & 0xC0, 0x80);
    rig.advance(FRAME);
    assert_eq!(rig.read(USART1) & 0xC0, 0xC0);
    let heard = rig.state("T")["serial"].clone();
    assert_eq!((heard[0][0].clone(), heard[1][0].clone()), (json!(0x55), json!(0xAA)));
    assert_eq!(heard[0][1], json!(115_107));
    assert_eq!(heard[1][2].as_u64().expect("time") - heard[0][2].as_u64().expect("time"), FRAME * 1000 / 16);
}

#[test]
fn transmit_dma_finishes_a_character_before_the_line() {
    let mut rig = rig(TE | 1 << 6, 1 << 7);
    let stream = DMA2 + 0x10 + 7 * 0x18;
    for n in 0..4 {
        rig.mem.write_u8(MEM + n, 0x30 + n as u8).expect("SRAM");
    }
    rig.write(USART1, 0); // clear TC
    rig.write(stream + 0x08, USART1 + 4);
    rig.write(stream + 0x0C, MEM);
    rig.write(stream + 0x04, 4);
    rig.write(stream, 4 << 25 | 1 << 10 | 1 << 6 | 1 << 4 | 1);
    rig.advance(2 * FRAME - 1);
    assert!(!rig.irq(70));
    rig.advance(1);
    assert!(rig.irq(70), "the last character waits in DR");
    assert!(!rig.irq(37));
    rig.advance(2 * FRAME);
    assert!(rig.irq(37), "TC");
    let heard = rig.state("T")["serial"].clone();
    assert_eq!(heard.as_array().map(Vec::len), Some(4));
    assert_eq!(heard[3][0], json!(0x33));
}

#[test]
fn reception_flags_idle_and_overrun() {
    let mut rig = rig(RE | 1 << 5 | 1 << 4, 0);
    rig.poke("R", "send", &json!({ "value": 0xC8, "baud": 115_200 }));
    assert!(rig.irq(37));
    assert_eq!(rig.read(USART1) & 0x3F, 0x20);
    assert_eq!(rig.read(USART1 + 4), 0xC8);
    assert!(!rig.irq(37));
    rig.advance(2 * FRAME + BRR as u64 + 10);
    assert!(rig.irq(37));
    assert_eq!(rig.read(USART1) & 0x10, 0x10, "idle line");
    rig.read(USART1 + 4);
    assert_eq!(rig.read(USART1) & 0x10, 0);
    for value in [1, 2] {
        rig.poke("R", "send", &json!({ "value": value, "baud": 115_200 }));
    }
    assert_eq!(rig.read(USART1) & 0x28, 0x28);
    assert_eq!(rig.read(USART1 + 4), 1);
}

#[test]
fn circular_receive_dma_wraps() {
    let mut rig = rig(RE, 1 << 6);
    let stream = DMA2 + 0x10 + 2 * 0x18;
    rig.write(stream + 0x08, USART1 + 4);
    rig.write(stream + 0x0C, MEM);
    rig.write(stream + 0x04, 3);
    rig.write(stream, 4 << 25 | 1 << 10 | 1 << 8 | 1);
    for value in 1..=5 {
        rig.poke("R", "send", &json!({ "value": value, "baud": 115_200 }));
    }
    assert_eq!(rig.read(stream + 4), 1);
    assert_eq!(rig.mem.read_u32(MEM).map(|w| w & 0xFF_FFFF), Ok(0x03_0504));
}

#[test]
fn a_wrong_speed_gives_garbage_and_a_finding() {
    let mut rig = rig(RE, 0);
    rig.poke("R", "send", &json!({ "value": 0x55, "baud": 57_600 }));
    let value = rig.read(USART1 + 4);
    assert_ne!(value, 0x55);
    assert!(rig.found("uart-mismatch"));
}

#[test]
fn half_duplex_listens_on_the_transmit_pad_and_hears_itself() {
    let mut rig = rig(RE | TE, 1 << 3);
    rig.poke("T", "send", &json!({ "value": 0x42, "baud": 115_200 }));
    assert_eq!(rig.read(USART1 + 4), 0x42);
    rig.poke("R", "send", &json!({ "value": 0x43, "baud": 115_200 }));
    assert_eq!(rig.read(USART1) & 0x20, 0, "the RX pad is not used");
    rig.write(USART1 + 4, 0x44);
    rig.advance(FRAME);
    assert_eq!(rig.read(USART1 + 4), 0x44);
}
