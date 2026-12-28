//! I2S by register access, as `i2s_hal.c`, `i2s_ll.h` and `i2s_common.c` of ESP-IDF do it.
use crate::gpio::signal;
use crate::interrupt::source;
use crate::rig::{RAM, Rig, part};
use board::{Ctx, I2sFrame, I2sPins, I2sTarget, Part, PartSpec, PdmTarget, PinId};
use serde_json::json;
use std::cell::RefCell;

const I2S: u32 = 0x6000_F000;
const GDMA: u32 = 0x6003_F000;
const RX_CONF: u32 = I2S + 0x20;
const TX_CONF: u32 = I2S + 0x24;
const START: u32 = 1 << 2;
const TDM_EN: u32 = 1 << 19;
const LEFT_ALIGN: u32 = 1 << 15;
const BYPASS: u32 = 1 << 12;

thread_local! {
    static HEARD: RefCell<Vec<I2sFrame>> = const { RefCell::new(Vec::new()) };
    static MICROPHONE: RefCell<Vec<(u32, bool)>> = const { RefCell::new(Vec::new()) };
}
/// A converter that hears frames, or with `sends` one that answers with a ramp on the left and its negative on the right.
struct Converter {
    pins: Option<I2sPins>,
    sends: bool,
    frames: i32,
}
/// One of the two microphones on a PDM bus: full scale from the one that sends on the rising edge, half of it from the other.
struct Microphone {
    pins: Vec<PinId>,
    rising: bool,
}
pub(crate) fn model(spec: &PartSpec) -> Box<dyn Part> {
    let on = |key: &str| spec.params.get(key).is_some_and(|value| value == true);
    if spec.model == "Converter" {
        Box::new(Converter { pins: None, sends: on("sends"), frames: 0 })
    } else {
        Box::new(Microphone { pins: Vec::new(), rising: on("rising") })
    }
}
impl Part for Converter {
    fn start(&mut self, ctx: &mut Ctx) {
        let [clock, select, data] = ["BCK", "WS", "DATA"].map(|name| ctx.pin(name).unwrap());
        self.pins = Some(I2sPins { clock, select, data, sends: self.sends });
    }
    fn i2s(&mut self) -> Option<&mut dyn I2sTarget> {
        Some(self)
    }
}
impl I2sTarget for Converter {
    fn pins(&self) -> I2sPins {
        self.pins.unwrap()
    }
    fn frames(&mut self, _ctx: &mut Ctx, frames: &[I2sFrame], answers: &mut [[Option<i32>; 2]]) {
        HEARD.with_borrow_mut(|heard| heard.extend(frames));
        for answer in answers {
            self.frames += 1;
            *answer = [Some(self.frames << 8), Some(-self.frames << 8)];
        }
    }
}
impl Part for Microphone {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pins = ["CLK", "DATA"].map(|name| ctx.pin(name).unwrap()).to_vec();
    }
    fn pdm(&mut self) -> Option<&mut dyn PdmTarget> {
        Some(self)
    }
}
impl PdmTarget for Microphone {
    fn pins(&self) -> [PinId; 2] {
        [self.pins[0], self.pins[1]]
    }
    fn rising(&self) -> bool {
        self.rising
    }
    fn bits(&mut self, _ctx: &mut Ctx, clock_hz: u32, out: &mut [u8]) {
        MICROPHONE.with_borrow_mut(|calls| calls.push((clock_hz, self.rising)));
        out.fill(if self.rising { 0xFF } else { 0x77 });
    }
}

/// 160 MHz to 48 kHz * 256 = 12.288 MHz (13 + 1/48), BCK / 4 for slots of 32 bits, 16 bits of data.
fn clock(rig: &mut Rig, direction: u32) {
    let (integer, denominator, numerator) = (13, 48, 1);
    rig.write(I2S + 0x30 + direction * 4, 2 << 27 | 1 << 26 | integer);
    rig.write(I2S + 0x38 + direction * 4, (denominator / numerator - 1) << 18 | (denominator % numerator) << 9 | numerator);
    rig.write(I2S + 0x28 + direction * 4, 1 << 29 | 31 << 24 | 31 << 18 | 15 << 13 | 3 << 7 | 31);
}
/// I2S0 sends on GPIO4 (BCK), GPIO5 (WS) and GPIO6, and receives with GPIO15, GPIO16 and GPIO17.
fn rig(parts: Vec<PartSpec>) -> Rig {
    HEARD.with_borrow_mut(Vec::clear);
    MICROPHONE.with_borrow_mut(Vec::clear);
    let mut rig = Rig::with(parts);
    rig.enable(0, 4);
    rig.enable(1, 6);
    let [bck, ws, data] = signal::I2S_TX[0];
    let [receive_bck, receive_ws] = signal::I2S_RX[0];
    for (pad, number) in [(4, bck), (5, ws), (6, data), (15, receive_bck), (16, receive_ws)] {
        rig.pad(pad, 0);
        rig.write(0x6000_4024, 1 << pad);
        rig.route_out(pad, number);
    }
    rig.pad(17, 0);
    rig.route_in(17, signal::I2S_RX_SD[0]);
    rig
}
fn converter(pins: [&str; 3], sends: bool) -> Vec<PartSpec> {
    let pins = [("BCK", pins[0]), ("WS", pins[1]), ("DATA", pins[2])];
    vec![part("U2", "Converter", &pins, &json!({ "sends": sends }))]
}
/// It plays what I2S0 sends.
fn player() -> Rig {
    rig(converter(["GPIO4", "GPIO5", "GPIO6"], false))
}
fn list(rig: &mut Rig, buffers: &[(u32, u32)], out: bool, circular: bool) {
    for (index, (buffer, length)) in buffers.iter().enumerate() {
        let at = RAM + index as u32 * 12;
        let next = if index + 1 < buffers.len() { at + 12 } else { RAM * u32::from(circular) };
        let control = 1 << 31 | if out { 1 << 30 | length << 12 } else { 0 } | length;
        for (n, word) in [control, *buffer, next].into_iter().enumerate() {
            rig.mem.write_u32(at + n as u32 * 4, word).unwrap();
        }
    }
    let base = GDMA + if out { 0x60 } else { 0 };
    rig.write(base + 0x48, 3);
    rig.write(base + 0x10, 2); // OUT_EOF or IN_SUC_EOF
    rig.write(base + 0x20, RAM & 0xF_FFFF | if out { 1 << 21 } else { 1 << 22 });
}

/// Two buffers of 10 ms in a circle, as the driver has them.
#[test]
fn sends_a_circle_of_buffers_at_the_right_rate() {
    let mut rig = player();
    clock(&mut rig, 1);
    for n in 0..960_u32 {
        let (left, right) = (n as u16, 0x8000 | n as u16);
        rig.mem.write_u32(RAM + 0x1000 + n * 4, u32::from(left) | u32::from(right) << 16).unwrap();
    }
    list(&mut rig, &[(RAM + 0x1000, 1920), (RAM + 0x1000 + 1920, 1920)], true, true);
    rig.write(I2S + 0x54, 1 << 16 | 3);
    rig.write(TX_CONF, TDM_EN | LEFT_ALIGN | BYPASS);
    rig.modify(TX_CONF, START, START);
    for buffer in 1..=5_u64 {
        rig.wait(source::DMA_OUT, 20_000_000);
        let expected = buffer * 480 * 1_000_000_000 / 48_000;
        assert!(rig.soc.ns().abs_diff(expected) < 50, "buffer {buffer} ends at {}", rig.soc.ns());
        rig.write(GDMA + 0x74, 0xFF);
    }
    HEARD.with_borrow(|heard| {
        assert_eq!(heard.len(), 5 * 480);
        let expected =
            I2sFrame { left: 5 << 16, right: (0x8005_u32 << 16) as i32, rate: 48_000, bits: 16, slot: 32, delayed: true };
        assert_eq!(heard[5], expected);
        assert_eq!(heard[960 + 5], expected);
    });
    rig.modify(TX_CONF, START, 0);
    rig.run(50_000_000);
    HEARD.with_borrow(|heard| assert_eq!(heard.len(), 5 * 480));
}

/// `tx_stop_en`: clock and data wait for the next list.
#[test]
fn stops_when_the_data_runs_out() {
    let mut rig = player();
    clock(&mut rig, 1);
    rig.write(I2S + 0x54, 1 << 16 | 3);
    rig.write(TX_CONF, TDM_EN | LEFT_ALIGN | BYPASS | 1 << 13);
    rig.modify(TX_CONF, START, START);
    rig.run(5_000_000);
    HEARD.with_borrow(|heard| assert_eq!(heard.len(), 0));
    assert_eq!(rig.read(I2S + 0x6C), 1); // TX_IDLE
    list(&mut rig, &[(RAM + 0x1000, 400)], true, false);
    assert_eq!(rig.read(I2S + 0x6C), 0);
    rig.run(50_000_000);
    HEARD.with_borrow(|heard| assert_eq!(heard.len(), 100));
    assert_ne!(rig.read(I2S + 0x0C) & 2, 0); // TX_DONE
}

/// One sample per frame in memory, sent on both sides (`I2S_SLOT_MODE_MONO`, both slots).
#[test]
fn a_mono_stream_goes_to_both_channels() {
    let mut rig = player();
    clock(&mut rig, 1);
    rig.mem.write_u32(RAM + 0x1000, 0x2222_1111).unwrap();
    list(&mut rig, &[(RAM + 0x1000, 4)], true, false);
    rig.write(I2S + 0x54, 1 << 16 | 1);
    rig.write(TX_CONF, TDM_EN | LEFT_ALIGN | BYPASS | 1 << 13 | 1 << 5 | 1 << 6);
    rig.modify(TX_CONF, START, START);
    rig.run(1_000_000);
    let heard: Vec<_> = HEARD.with_borrow(|heard| heard.iter().map(|f| (f.left >> 16, f.right >> 16)).collect());
    assert_eq!(heard, [(0x1111, 0x1111), (0x2222, 0x2222)]);
}

/// 32 bits per sample, both channels; the driver asks for a buffer at a time.
#[test]
fn receives_into_buffers() {
    let mut rig = rig(converter(["GPIO15", "GPIO16", "GPIO17"], true));
    clock(&mut rig, 0);
    rig.modify(I2S + 0x28, 0x1F << 13, 31 << 13);
    list(&mut rig, &[(RAM + 0x1000, 960), (RAM + 0x2000, 960)], false, true);
    rig.write(I2S + 0x50, 1 << 16 | 3);
    rig.write(I2S + 0x64, 960);
    rig.write(RX_CONF, TDM_EN | LEFT_ALIGN | BYPASS);
    rig.modify(RX_CONF, START, START);
    let took = rig.wait(source::DMA_IN, 20_000_000);
    assert!(took.abs_diff(2_500_000) < 50, "{took}"); // 120 frames
    let words = [0, 1, 2, 3].map(|n| rig.mem.read_u32(RAM + 0x1000 + n * 4).unwrap() as i32);
    assert_eq!(words, [0x100, -0x100, 0x200, -0x200]);
    assert_eq!(rig.mem.read_u32(RAM).unwrap() >> 12 & 0xFFF, 960);
}

/// Clock and select are shared (`i2s_ll_share_bck_ws`): what is sent and what comes back are the same frames.
#[test]
fn both_directions_at_once_share_their_frames() {
    let mut rig = rig(converter(["GPIO4", "GPIO5", "GPIO17"], true));
    clock(&mut rig, 0);
    clock(&mut rig, 1);
    list(&mut rig, &[(RAM + 0x1000, 960)], false, true);
    rig.write(I2S + 0x50, 1 << 16 | 3);
    rig.write(I2S + 0x54, 1 << 16 | 3);
    rig.write(I2S + 0x64, 960);
    rig.write(TX_CONF, TDM_EN | LEFT_ALIGN | BYPASS | 1 << 27);
    rig.write(RX_CONF, TDM_EN | LEFT_ALIGN | BYPASS | 1 << 3);
    rig.modify(TX_CONF, START, START);
    rig.modify(RX_CONF, START, START);
    rig.run(20_000_000);
    HEARD.with_borrow(|heard| assert!((950..=970).contains(&heard.len()), "{}", heard.len()));
    // the buffer of 240 frames has gone round: frame 720 of the ramp, 721 * 256, in 16 bits
    assert_eq!(rig.mem.read_u32(RAM + 0x1000), Ok(0xFFFD_0002));
}

/// 16 kHz from a microphone: 1.024 MHz on its clock pin, 64 bits per sample.
#[test]
fn turns_the_bits_of_a_microphone_into_samples() {
    let mut rig = rig([true, false]
        .into_iter()
        .enumerate()
        .map(|(n, rising)| {
            let pins = [("CLK", "GPIO16"), ("DATA", "GPIO17")];
            part(&format!("MK{n}"), "Microphone", &pins, &json!({ "rising": rising }))
        })
        .collect());
    // mclk = 16 kHz * 128 * 8 = 16.384 MHz: 160 / 16.384 = 9 + 49/64
    rig.write(I2S + 0x30, 2 << 27 | 1 << 26 | 9);
    rig.write(I2S + 0x38, 1 << 27 | (64 / 15 - 1) << 18 | (64 % 15) << 9 | 15);
    rig.write(I2S + 0x28, 15 << 24 | 15 << 18 | 15 << 13 | 7 << 7);
    list(&mut rig, &[(RAM + 0x1000, 1024)], false, true);
    rig.write(I2S + 0x50, 3);
    rig.write(I2S + 0x64, 1024);
    rig.write(RX_CONF, 1 << 20 | 1 << 21 | BYPASS);
    rig.modify(RX_CONF, START, START);
    let took = rig.wait(source::DMA_IN, 100_000_000);
    assert!(took.abs_diff(16_000_000) < 100, "{took}"); // 256 samples of two channels
    MICROPHONE.with_borrow(|calls| assert_eq!(calls[..2], [(1_024_000, true), (1_024_000, false)]));
    let last = rig.mem.read_u32(RAM + 0x1000 + 1020).unwrap();
    assert_eq!((last as u16 as i16, (last >> 16) as i16), (32767, 16383));
}

#[test]
fn the_master_clock_runs_on_its_pad() {
    let mut rig = Rig::new(&[("GPIO1", "GPIO2", 1.0)]);
    rig.enable(0, 4);
    rig.route_out(1, signal::I2S_MCLK[0]);
    clock(&mut rig, 1);
    let clock = rig.soc.gpio.pin(2).and_then(|pin| rig.soc.fabric.clock(pin)).expect("a clock on the wire");
    assert!((clock.hz() - 12_288_000.0).abs() < 1.0, "{}", clock.hz());
}
