//! USB serial/JTAG by register access, as `usb_serial_jtag_ll.h`, Arduino's HWCDC and the ROM use it.
use crate::interrupt::source;
use crate::rig::{Rig, part};
use board::{Line, SerialPort};
use serde_json::json;

const USB: u32 = 0x6003_8000;
const EP1: u32 = USB;
const EP1_CONF: u32 = USB + 0x04;
const INT_RAW: u32 = USB + 0x08;
const INT_ENA: u32 = USB + 0x10;
const INT_CLR: u32 = USB + 0x14;
const CONF0: u32 = USB + 0x18;

const SOF: u32 = 1 << 1;
const RECEIVED: u32 = 1 << 2;
const IN_EMPTY: u32 = 1 << 3;
const IN_TOKEN: u32 = 1 << 8;
const BUS_RESET: u32 = 1 << 9;

fn rig(dp: &str, dm: &str) -> Rig {
    let host = part("PC1", "UsbHost", &[("DP", dp), ("DM", dm), ("GND", "GND")], &json!({}));
    Rig::with(vec![host])
}
fn ready() -> Rig {
    let mut rig = rig("GPIO20", "GPIO19");
    rig.run(150_000_000);
    rig.write(INT_CLR, 0xFFF);
    rig
}
impl Rig {
    /// `usb_serial_jtag_ll_write_txfifo`. Returns how much found room.
    fn fill(&mut self, data: &[u8]) -> usize {
        for (count, byte) in data.iter().enumerate() {
            if self.read(EP1_CONF) >> 1 & 1 == 0 {
                return count;
            }
            self.write(EP1, u32::from(*byte));
        }
        data.len()
    }
    /// `usb_serial_jtag_ll_read_rxfifo`
    fn drain(&mut self) -> Vec<u8> {
        let mut data = Vec::new();
        while self.read(EP1_CONF) >> 2 & 1 != 0 {
            data.push(self.read(EP1) as u8);
        }
        data
    }
    fn plug(&mut self, on: bool) {
        self.set("PC1", "connected", &json!(on));
    }
}

#[test]
fn the_computer_finds_the_port_and_loses_it() {
    let mut rig = rig("GPIO20", "GPIO19");
    assert!((rig.volts(20) - 3.3 * 15.0 / 17.2).abs() < 0.02, "2.2 k against 15 k: {}", rig.volts(20));
    assert!(!rig.soc.usb.ready());
    rig.run(150_000_000);
    assert!(rig.soc.usb.ready());
    assert_ne!(rig.read(INT_RAW) & BUS_RESET, 0);
    // the connection monitor of ESP-IDF looks at SOF once per tick and clears it
    for _ in 0..3 {
        rig.write(INT_CLR, SOF);
        assert_eq!(rig.read(INT_RAW) & SOF, 0);
        rig.run(1_000_000);
        assert_ne!(rig.read(INT_RAW) & SOF, 0);
    }
    rig.plug(false);
    rig.write(INT_CLR, SOF);
    rig.run(10_000_000);
    assert_eq!(rig.read(INT_RAW) & SOF, 0);
    assert!(!rig.soc.usb.ready());
    rig.plug(true);
    rig.run(150_000_000);
    assert!(rig.soc.usb.ready());
}

#[test]
fn packets_go_out_when_flushed_or_full() {
    let mut rig = ready();
    rig.write(INT_ENA, IN_EMPTY);
    assert_eq!(rig.fill(b"hello"), 5);
    rig.run(5_000_000);
    assert!(rig.soc.usb.take().is_empty(), "nothing goes out before the flush");
    rig.write(EP1_CONF, 1);
    assert_eq!(rig.read(EP1_CONF), 0, "no room until the host has it");
    let took = rig.wait(source::USB_SERIAL_JTAG, 1_000_000);
    assert!((15_000..100_000).contains(&took), "{took}");
    assert_eq!(rig.soc.usb.take(), b"hello");
    rig.write(INT_CLR, IN_EMPTY);
    assert_eq!(rig.read(EP1_CONF), 2);
    // the 64th byte sends the packet by itself
    assert_eq!(rig.fill(&[7; 100]), 64);
    rig.wait(source::USB_SERIAL_JTAG, 1_000_000);
    assert_eq!(rig.soc.usb.take(), [7; 64]);
}

#[test]
fn what_is_sent_before_the_cable_is_in_waits() {
    let mut rig = rig("GPIO20", "GPIO19");
    rig.fill(b"boot");
    rig.write(EP1_CONF, 1);
    rig.run(50_000_000);
    assert_eq!(rig.soc.usb.take(), [0_u8; 0]);
    assert_eq!(rig.read(EP1_CONF), 0);
    rig.run(100_000_000);
    assert_eq!(rig.soc.usb.take(), b"boot");
}

#[test]
fn receives_packet_by_packet() {
    let mut rig = ready();
    rig.write(INT_ENA, RECEIVED);
    let data: Vec<u8> = (0..100).collect();
    rig.soc.usb.send(&data);
    assert!(rig.soc.usb.is_waiting());
    rig.soc.usb_poke();
    rig.wait(source::USB_SERIAL_JTAG, 1_000_000);
    assert_eq!(rig.read(USB + 0x3C) >> 16 & 0x7F, 64);
    rig.write(INT_CLR, RECEIVED);
    assert_eq!(rig.drain(), data[..64]);
    rig.wait(source::USB_SERIAL_JTAG, 1_000_000);
    rig.write(INT_CLR, RECEIVED);
    assert_eq!(rig.drain(), data[64..]);
    rig.run(1_000_000);
    assert_eq!(rig.drain(), [0_u8; 0]);
}

/// HWCDC takes the port for open after IN tokens for 100 ms.
#[test]
fn an_open_port_asks_for_data_every_millisecond() {
    let mut rig = ready();
    rig.write(INT_ENA, IN_TOKEN);
    let mut count = 0;
    for _ in 0..100 {
        assert!(rig.wait(source::USB_SERIAL_JTAG, 1_000_001) <= 1_000_001);
        rig.write(INT_CLR, IN_TOKEN);
        assert!(!rig.soc.matrix.level(source::USB_SERIAL_JTAG));
        count += 1;
    }
    assert_eq!(count, 100);
}

#[test]
fn swapped_data_lines_are_reported() {
    let mut rig = rig("GPIO19", "GPIO20");
    rig.run(200_000_000);
    assert!(!rig.soc.usb.ready() && rig.found("silent"));
}

/// `HWCDC::deinit` and `pinMode(20, OUTPUT)`: the pads become ordinary ones.
#[test]
fn the_pads_can_be_taken_from_usb() {
    let mut rig = ready();
    rig.modify(CONF0, 1 << 14, 0);
    assert!(!rig.soc.usb.ready());
    assert!(rig.volts(20) < 0.1);
    rig.write(0x6000_4024, 1 << 20);
    rig.write(0x6000_4008, 1 << 20);
    assert!(rig.volts(20) > 3.2);
    rig.write(0x6000_4028, 1 << 20);
    rig.modify(CONF0, 1 << 14, 1 << 14);
    rig.run(150_000_000);
    assert!(rig.soc.usb.ready());
}

/// TRM table 33.3-2, with the sequence of esptool (`USBJTAGSerialReset`).
#[test]
fn the_control_lines_reset_into_download_mode_or_not() {
    let mut rig = ready();
    let mut set = |rts, dtr| {
        rig.soc.usb.configure(Line { baud: 115_200, dtr, rts });
        rig.soc.usb_poke();
        rig.soc.usb.take_reset()
    };
    assert_eq!([set(false, false), set(false, true), set(true, true)], [None; 3]);
    assert_eq!(set(true, false), Some(true));
    // HardReset
    assert_eq!(set(false, false), None);
    assert_eq!(set(true, false), Some(false));
}

/// A driver on the computer: it asks for descriptors, sets the port up, and takes data only while a program has it open.
#[test]
fn a_real_driver_uses_it() {
    use board::{Control, UsbFunction};
    let mut rig = rig("GPIO20", "GPIO19");
    assert!(!rig.soc.usb.attached(), "a pull-up of a moment ago may be another device");
    rig.run(3_000_000);
    assert!(rig.soc.usb.attached());
    let device = match rig.soc.usb.control([0x80, 6, 0, 1, 0, 0, 18, 0], &[]) {
        Control::Done(device) => device,
        other => panic!("{other:?}"),
    };
    assert_eq!(device[8..12], [0x3A, 0x30, 0x01, 0x10], "303a:1001");
    let configuration = match rig.soc.usb.control([0x80, 6, 0, 2, 0, 0, 255, 0], &[]) {
        Control::Done(configuration) => configuration,
        other => panic!("{other:?}"),
    };
    assert_eq!(configuration.len(), usize::from(u16::from_le_bytes([configuration[2], configuration[3]])));
    assert_eq!(rig.soc.usb.control([0, 9, 1, 0, 0, 0, 0, 0], &[]), Control::Done(vec![]));
    rig.run(150_000_000);
    rig.write(INT_CLR, 0xFFF);
    // the port is closed: no IN tokens, and what the firmware sends stays with the chip
    rig.fill(b"boot");
    rig.write(EP1_CONF, 1);
    rig.run(20_000_000);
    assert_eq!(rig.read(INT_RAW) & (IN_TOKEN | IN_EMPTY), 0);
    // open: the driver asks again and again
    let mut heard = Vec::new();
    for _ in 0..40 {
        while let Some(packet) = rig.soc.usb.bulk_in(0x81, 64) {
            heard.extend(packet);
        }
        rig.soc.usb_poke();
        rig.run(125_000);
    }
    assert_eq!(heard, b"boot");
    assert_eq!(rig.read(INT_RAW) & (IN_TOKEN | IN_EMPTY), IN_TOKEN | IN_EMPTY);
    // one packet at a time from the computer
    assert_eq!(rig.soc.usb.bulk_out(0x01, &[7; 100]), 64);
    assert_eq!(rig.soc.usb.bulk_out(0x01, &[7; 36]), 0);
    rig.soc.usb_poke();
    rig.run(200_000);
    assert_eq!(rig.drain(), [7; 64]);
    // SET_CONTROL_LINE_STATE, as esptool moves DTR and RTS to get into download mode
    for lines in [0, 1, 3] {
        assert_eq!(rig.soc.usb.control([0x21, 0x22, lines, 0, 0, 0, 0, 0], &[]), Control::Done(vec![]));
        rig.soc.usb_poke();
        assert_eq!(rig.soc.usb.take_reset(), None);
    }
    rig.soc.usb.control([0x21, 0x22, 2, 0, 0, 0, 0, 0], &[]);
    rig.soc.usb_poke();
    assert_eq!(rig.soc.usb.take_reset(), Some(true));
}
