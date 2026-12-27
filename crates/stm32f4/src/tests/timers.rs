use super::rig::{Rig, part};
use serde_json::{Value, json};

const TIM2: u32 = 0x4000_0000;
const TIM1: u32 = 0x4001_0000;
const TIM8: u32 = 0x4001_0400;
const GPIOC: u32 = 0x4002_0800;
const DMA2: u32 = 0x4002_6400;
/// DMA2 stream 2, channel 7: `TIM8_CH1`.
const STREAM: u32 = DMA2 + 0x10 + 2 * 0x18;
const MEM: u32 = 0x2000_0000;
const MOTORS: [&str; 4] = ["PC6", "PC7", "PC8", "PC9"];

fn motors() -> Rig {
    let mut rig = Rig::with(MOTORS.iter().map(|pad| part(pad, "Wire", &json!({}), &[("W", pad)])).collect());
    rig.full_speed();
    rig
}

fn waves(rig: &Rig, wire: &str) -> Vec<Value> {
    rig.state(wire)["waves"].as_array().cloned().unwrap_or_default()
}

/// Decode a `DShot` wave: a one is high for more than half of its bit.
fn decode(wave: &Value, bit_ns: u64) -> u16 {
    let edges: Vec<(u64, bool)> = serde_json::from_value(wave["edges"].clone()).expect("edges");
    let rises = edges.iter().zip(&edges[1..]).filter(|(a, _)| a.1);
    let bits: Vec<u16> = rises.map(|(up, down)| u16::from((down.0 - up.0) * 2 > bit_ns)).collect();
    assert_eq!(bits.len(), 16);
    bits.iter().fold(0, |value, bit| value << 1 | bit)
}

fn stream(rig: &mut Rig, peripheral: u32, count: u32, control: u32) {
    rig.write(STREAM, 0);
    rig.write(DMA2 + 8, 0x3D << 16);
    rig.write(STREAM + 0x08, peripheral);
    rig.write(STREAM + 0x0C, MEM);
    rig.write(STREAM + 0x04, count);
    rig.write(STREAM, 7 << 25 | 1 << 10 | 1 << 4 | control | 1);
}

/// Set up TIM8 as a pacer with this period and the DMA request of channel 1.
fn pacer(rig: &mut Rig, period: u32) {
    rig.write(TIM8 + 0x2C, period - 1);
    rig.write(TIM8 + 0x18, 6 << 4);
    rig.write(TIM8 + 0x34, 10);
    rig.write(TIM8 + 0x20, 1);
    rig.write(TIM8, 1 | 1 << 7);
}

#[test]
fn bitbanged_dshot_is_one_wave_per_motor() {
    let mut rig = motors();
    let frames = [0x1234_u16, 0xFFFF, 0x0000, 0xA5C3];
    for pad in MOTORS {
        rig.mode(pad, 1);
    }
    for slot in 0..51 {
        let word = match (slot % 3, slot / 3) {
            (0, 0..=15) => 0x3C0,
            (1, bit @ 0..=15) => (0..4).filter(|m| frames[*m] << bit & 0x8000 == 0).fold(0, |word, m| word | 1 << (6 + m + 16)),
            (2, 0..=15) | (0, _) => 0x3C0 << 16,
            _ => 0,
        };
        rig.mem.write_u32(MEM + slot * 4, word).expect("SRAM");
    }
    // DShot600: three slots per bit, 1.8 MHz
    pacer(&mut rig, 93);
    stream(&mut rig, GPIOC + 0x18, 51, 2 << 11 | 2 << 13 | 1 << 6);
    let begin = rig.now;
    rig.write(TIM8 + 0x0C, 1 << 9);
    let mut ticks = 0;
    while !rig.irq(58) {
        ticks += rig.advance(1);
        assert!(rig.now - begin < 10_000);
    }
    assert_eq!(ticks, 1, "the whole frame is one event");
    assert!((50 * 93..=51 * 93).contains(&(rig.now - begin)));
    for (motor, pad) in MOTORS.iter().enumerate() {
        let waves = waves(&rig, pad);
        assert_eq!(waves.len(), 1);
        assert_eq!(decode(&waves[0], 1660), frames[motor], "motor {motor}");
        assert_eq!(waves[0]["idle_high"], json!(false));
        assert!(waves[0]["length"].as_u64().expect("length").abs_diff(51 * 93 * 1000 / 168) < 10);
    }

    // enabling the stream again sends the same frame, without touching NDTR
    rig.write(DMA2 + 8, 0x3D << 16);
    rig.modify(STREAM, 0, 1);
    rig.advance(52 * 93);
    assert_eq!(waves(&rig, "PC6").len(), 2);
}

#[test]
fn telemetry_capture_samples_the_reply() {
    let mut rig = motors();
    for pad in MOTORS {
        rig.pull(pad, 1);
    }
    pacer(&mut rig, 56);
    rig.advance(20);
    // a reply on motor 2: low from 10 us to 12 us, and from 15 us on for 1 us
    let edges = json!([[0, false], [2000, true], [5000, false], [6000, true]]);
    rig.poke("PC7", "wave", &json!({ "delay": 10_000, "length": 20_000, "edges": edges }));
    stream(&mut rig, GPIOC + 0x10, 90, 1 << 11 | 2 << 13);
    rig.write(TIM8 + 0x0C, 1 << 9);
    rig.advance(100 * 56);
    assert!(rig.irq(58));
    let samples: Vec<u16> = (0..90).map(|n| rig.mem.read_u16(MEM + n * 2).expect("SRAM")).collect();
    assert!(samples.iter().all(|s| s & 0x340 == 0x340), "the other motors idle high");
    for (n, sample) in samples.iter().enumerate() {
        // matches come every 56 cycles = 333 ns, the first at most one period after the start
        let ns = n as u64 * 56_000 / 168;
        let low = (10_400..11_300).contains(&ns);
        let high = ns < 9_600 || (12_400..14_300).contains(&ns) || ns > 16_400;
        let is_high = sample & 0x80 != 0;
        assert!(!(low && is_high || high && !is_high), "sample {n} at {ns} ns");
    }
}

#[test]
fn dshot_by_pwm_and_dma() {
    let mut rig = motors();
    rig.alternate(&[("PC6", 3)]);
    // 21 MHz ticks, 1.67 us per bit is 35 of them
    rig.write(TIM8 + 0x28, 7);
    rig.write(TIM8 + 0x2C, 34);
    rig.write(TIM8 + 0x18, 6 << 4 | 1 << 3);
    rig.write(TIM8 + 0x20, 1);
    rig.write(TIM8 + 0x44, 1 << 15);
    rig.write(TIM8 + 0x14, 1);
    rig.write(TIM8, 1 | 1 << 7);
    let frame = 0x9C35_u16;
    for bit in 0..18 {
        let ccr = if bit > 15 {
            0
        } else if frame << bit & 0x8000 != 0 {
            26
        } else {
            13
        };
        rig.mem.write_u16(MEM + bit * 2, ccr).expect("SRAM");
    }
    stream(&mut rig, TIM8 + 0x34, 18, 1 << 11 | 1 << 13 | 1 << 6);
    rig.write(TIM8 + 0x0C, 1 << 9);
    rig.advance(20 * 35 * 8);
    let waves = waves(&rig, "PC6");
    assert_eq!(waves.len(), 1);
    assert_eq!(decode(&waves[0], 1666), frame);
}

#[test]
fn slow_pwm_pulses_and_fast_pwm_averages() {
    let mut rig = motors();
    rig.alternate(&[("PC6", 3)]);
    let volts = |rig: &Rig| rig.soc.fabric.volts(rig.soc.fabric.mcu_pin("PC6").expect("pad"));
    rig.write(TIM8 + 0x28, 167); // 1 MHz
    rig.write(TIM8 + 0x2C, 19_999); // 50 Hz
    rig.write(TIM8 + 0x18, 6 << 4 | 1 << 3);
    rig.write(TIM8 + 0x34, 1500);
    rig.write(TIM8 + 0x20, 1);
    rig.write(TIM8 + 0x14, 1);
    rig.write(TIM8, 1);
    rig.advance_ns(50_000_000);
    assert!(waves(&rig, "PC6").is_empty(), "main output is off");
    rig.write(TIM8 + 0x44, 1 << 15);
    let ticks = rig.advance_ns(100_000_000);
    let sent = waves(&rig, "PC6");
    assert!((4..=6).contains(&sent.len()) && ticks <= 8, "{} pulses, {ticks} events", sent.len());
    let edges: Vec<(u64, bool)> = serde_json::from_value(sent[2]["edges"].clone()).expect("edges");
    assert!(edges[0] == (0, true) && !edges[1].1 && edges[1].0.abs_diff(1_500_000) <= 1);

    rig.write(TIM8 + 0x28, 0);
    rig.write(TIM8 + 0x2C, 1679); // 100 kHz
    rig.write(TIM8 + 0x34, 420);
    rig.write(TIM8 + 0x14, 1); // else the counter, now past ARR, first runs on to 0xFFFF
    let ticks = rig.advance_ns(10_000_000);
    assert!((volts(&rig).expect("driven") - 3.3 / 4.0).abs() < 0.01);
    assert_eq!(ticks, 0, "a steady average needs no events");
    rig.write(TIM8 + 0x34, 0);
    rig.advance(1680);
    assert_eq!(volts(&rig), Some(0.0));
}

#[test]
fn input_capture_measures_pulses() {
    let mut rig = Rig::with(vec![part("W1", "Wire", &json!({}), &[("W", "PA8")])]);
    rig.poke("W1", "volts", &json!(0.0));
    rig.alternate(&[("PA8", 1)]);
    rig.write(TIM1 + 0x28, 15);
    rig.write(TIM1 + 0x14, 1);
    rig.write(TIM1 + 0x18, 1 | 2 << 8); // channel 1 from TI1, channel 2 from TI1 as well
    rig.write(TIM1 + 0x20, 1 | 3 << 4); // rising, falling
    rig.write(TIM1 + 0x0C, 1 << 2);
    rig.write(TIM1, 1);
    rig.advance_ns(100_000);
    rig.poke("W1", "volts", &json!(3.3));
    rig.advance_ns(1_250_000);
    assert!(!rig.irq(27));
    rig.poke("W1", "volts", &json!(0.0));
    assert!(rig.irq(27));
    assert_eq!((rig.read(TIM1 + 0x34), rig.read(TIM1 + 0x38)), (100, 1350));
    assert!(!rig.irq(27), "reading the capture clears its flag");
}

#[test]
fn update_interrupts_come_at_the_right_cycle() {
    let mut rig = Rig::bare();
    rig.write(TIM2 + 0x28, 3);
    rig.write(TIM2 + 0x2C, 249);
    rig.write(TIM2 + 0x14, 1);
    rig.write(TIM2 + 0x10, 0);
    rig.write(TIM2 + 0x0C, 1);
    rig.write(TIM2, 1);
    let mut seen = Vec::new();
    let begin = rig.now;
    while seen.len() < 3 {
        rig.advance(1);
        if rig.irq(28) {
            seen.push(rig.now - begin);
            rig.write(TIM2 + 0x10, 0);
            assert!(!rig.irq(28));
        }
    }
    assert_eq!(seen, [1000, 2000, 3000]);
    rig.advance(400);
    assert_eq!(rig.read(TIM2 + 0x24), 100);
}

#[test]
fn shared_interrupt_lines_belong_to_both_timers() {
    let mut rig = Rig::bare();
    // TIM10 shares line 25 with TIM1's update
    rig.write(0x4001_4400 + 0x0C, 1);
    rig.write(0x4001_4400 + 0x14, 1);
    assert!(rig.irq(25));
    rig.write(TIM1 + 0x0C, 1);
    assert!(rig.irq(25));
    rig.write(0x4001_4400 + 0x10, 0);
    assert!(!rig.irq(25));
}
