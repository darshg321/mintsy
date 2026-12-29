//! Drives `Otg` through its registers with a port of the behaviour of ST's old OTG driver, the one Betaflight uses
//! (`usb_core.c`, `usb_dcd_int.c`, `usbd_cdc_core.c`). Register bits are spelled out again here on purpose: sharing
//! them with the model would hide a wrong one.
use super::{Chip, ESP32S3, Otg, STM32F405};
use board::{Control, Ns, SerialPort, UsbFunction};
use std::collections::VecDeque;
use std::ops::{Deref, DerefMut};
use usb::Computer;

const MS: Ns = 1_000_000;
const EPENA_CNAK: u32 = 1 << 31 | 1 << 26;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Ep0 {
    Idle,
    DataIn,
    DataOut,
    StatusIn,
    StatusOut,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tx {
    Idle,
    Busy,
    Zlp,
    ZlpSent,
}

struct Config {
    chip: &'static Chip,
    cdc_in: u8,
    cdc_out: u8,
    cdc_cmd: u8,
    /// Bytes per IN and OUT transfer. Betaflight uses one packet; other drivers use many.
    tx_transfer: usize,
    rx_transfer: usize,
    unmask_sof: bool,
    /// Transceiver on, plus how VBUS is sensed.
    gccfg: u32,
    rx_fifo: u32,
    /// Depth and start of transmit FIFO 1.
    tx_fifo: u32,
}

const BETAFLIGHT: Config = Config {
    chip: &STM32F405,
    cdc_in: 1,
    cdc_out: 1,
    cdc_cmd: 2,
    tx_transfer: 64,
    rx_transfer: 64,
    unmask_sof: true,
    gccfg: 1 << 16 | 1 << 21,
    rx_fifo: 128,
    tx_fifo: 64 << 16 | 0xA0,
};

struct Driver {
    usb: Otg,
    now: Ns,
    config: Config,
    ep0: Ep0,
    setup: [u8; 8],
    ep0_tx: Vec<u8>,
    /// The answer is shorter than asked for but ends on a full packet, so an empty one must follow.
    ep0_zlp: bool,
    in_data: [Vec<u8>; 7],
    in_at: [usize; 7],
    out_data: Vec<u8>,
    tx: Tx,
    outgoing: VecDeque<u8>,
    echo: bool,
    accept: bool,
    stall_texts: bool,
    clears_halts: bool,
    configured: bool,
    // what happened
    requests: Vec<(u8, u16, u16)>,
    line_coding: Vec<u8>,
    line_state: u16,
    received: Vec<u8>,
    out_lengths: Vec<usize>,
    resets: u32,
    suspends: u32,
    ticks: u64,
}

impl Driver {
    fn new(config: Config) -> Self {
        Self {
            usb: Otg::new(config.chip),
            now: 0,
            config,
            ep0: Ep0::Idle,
            setup: [0; 8],
            ep0_tx: Vec::new(),
            ep0_zlp: false,
            in_data: Default::default(),
            in_at: [0; 7],
            out_data: Vec::new(),
            tx: Tx::Idle,
            outgoing: VecDeque::new(),
            echo: true,
            accept: true,
            stall_texts: false,
            clears_halts: false,
            configured: false,
            requests: Vec::new(),
            line_coding: Vec::new(),
            line_state: 0,
            received: Vec::new(),
            out_lengths: Vec::new(),
            resets: 0,
            suspends: 0,
            ticks: 0,
        }
    }

    // every access takes a few bus cycles
    fn rd(&mut self, offset: u32) -> u32 {
        self.now += 30;
        self.usb.read(offset, self.now)
    }
    fn wr(&mut self, offset: u32, value: u32) {
        self.now += 30;
        self.usb.write(offset, value, self.now);
    }
    fn modify(&mut self, offset: u32, clear: u32, set: u32) {
        let value = self.rd(offset);
        self.wr(offset, value & !clear | set);
    }

    fn run_for(&mut self, ns: Ns) {
        let end = self.now + ns;
        loop {
            while self.usb.irq() {
                self.isr();
            }
            match self.usb.next_event() {
                Some(at) if at <= end => {
                    self.now = self.now.max(at);
                    self.usb.tick(self.now);
                    self.ticks += 1;
                }
                _ => break,
            }
        }
        self.now = self.now.max(end);
    }

    /// `DCD_Init`: `USB_OTG_CoreInit`, `USB_OTG_SetCurrentMode`, `USB_OTG_CoreInitDev`.
    fn init(&mut self) {
        self.modify(0x008, 1, 0);
        self.modify(0x00C, 0, 1 << 6);
        assert_ne!(self.rd(0x010) & 1 << 31, 0, "AHB idle");
        self.wr(0x010, 1 << 31 | 1);
        assert_eq!(self.rd(0x010) & 1, 0, "core reset done");
        self.wr(0x038, self.config.gccfg);
        if !self.config.chip.has_gccfg {
            self.wr(0x000, 0b11 << 6); // bus power is there: as TinyUSB does it
        }
        self.run_for(20 * MS);
        self.modify(0x00C, 1 << 29, 1 << 30);
        self.run_for(50 * MS);
        assert_eq!(self.rd(0x014) & 1, 0, "device mode");
        self.wr(0xE00, 0);
        self.modify(0x800, 0b11, 0b11);
        self.wr(0x024, self.config.rx_fifo);
        self.wr(0x028, 32 << 16 | 0x80);
        self.wr(0x104, self.config.tx_fifo);
        self.wr(0x108, 32 << 16 | 0xE0);
        self.wr(0x10C, 64 << 16 | 0x100);
        for flush in [0x10 << 6 | 1 << 5, 1 << 4] {
            self.wr(0x010, flush);
            assert_eq!(self.rd(0x010) & 0x30, 0, "flush done");
        }
        for ep in 0..4 {
            for base in [0x900, 0xB00] {
                self.wr(base + ep * 0x20, 0);
                self.wr(base + ep * 0x20 + 0x10, 0);
                self.wr(base + ep * 0x20 + 0x08, 0xFF);
            }
        }
        self.wr(0x018, 0);
        self.wr(0x014, 0xBFFF_FFFF);
        let sof = u32::from(self.config.unmask_sof) << 3;
        self.wr(0x018, sof | 1 << 4 | 1 << 11 | 1 << 12 | 1 << 13 | 1 << 18 | 1 << 19 | 1 << 31);
        self.modify(0x008, 0, 1);
    }

    fn isr(&mut self) {
        let status = self.rd(0x014) & self.rd(0x018);
        if status & 1 << 19 != 0 {
            self.out_endpoints();
        }
        if status & 1 << 18 != 0 {
            self.in_endpoints();
        }
        if status & 1 << 11 != 0 {
            // the flag may be older than the traffic that ended the suspend
            self.suspends += self.rd(0x808) & 1;
            self.wr(0x014, 1 << 11);
        }
        if status & 1 << 3 != 0 {
            self.start_tx();
            self.wr(0x014, 1 << 3);
        }
        if status & 1 << 4 != 0 {
            self.modify(0x018, 1 << 4, 0);
            self.receive();
            self.modify(0x018, 0, 1 << 4);
        }
        if status & 1 << 12 != 0 {
            self.bus_reset();
        }
        if status & 1 << 13 != 0 {
            assert_eq!(self.rd(0x808) >> 1 & 0b11, 0b11, "full speed");
            self.modify(0x900, 0b11, 0);
            self.wr(0x014, 1 << 13);
        }
    }

    fn bus_reset(&mut self) {
        self.resets += 1;
        self.wr(0x010, 1 << 5);
        for ep in 0..4 {
            self.wr(0x908 + ep * 0x20, 0xFF);
            self.wr(0xB08 + ep * 0x20, 0xFF);
        }
        self.wr(0x81C, 1 << 16 | 1);
        self.wr(0x814, 1 << 3 | 1 << 1 | 1);
        self.wr(0x810, 1 << 3 | 1 << 1 | 1);
        self.modify(0x800, 0x7F << 4, 0);
        self.wr(0xB10, 3 << 29 | 1 << 19 | 0x18);
        self.wr(0x014, 1 << 12);
        self.configured = false;
        self.ep0 = Ep0::Idle;
    }

    /// `DCD_HandleRxStatusQueueLevel_ISR`: one entry per interrupt.
    fn receive(&mut self) {
        let status = self.rd(0x020);
        let (ep, len) = (status & 0xF, (status >> 4 & 0x7FF) as usize);
        let mut data = Vec::new();
        for _ in 0..len.div_ceil(4) {
            data.extend(self.rd(0x1000).to_le_bytes());
        }
        data.truncate(len);
        match status >> 17 & 0xF {
            6 => self.setup.copy_from_slice(&data),
            2 if ep == 0 => self.out_data.extend(data),
            2 => {
                assert_eq!(ep, u32::from(self.config.cdc_out));
                self.out_lengths.push(len);
                self.received.extend(&data);
                if self.echo {
                    self.outgoing.extend(&data);
                }
            }
            3 | 4 => {}
            other => panic!("packet status {other}"),
        }
    }

    fn out_endpoints(&mut self) {
        let pending = (self.rd(0x818) & self.rd(0x81C)) >> 16;
        for ep in (0..7).filter(|ep| pending >> ep & 1 != 0) {
            let flags = self.rd(0xB08 + ep * 0x20) & self.rd(0x814);
            if flags & 1 != 0 {
                self.wr(0xB08 + ep * 0x20, 1);
                if ep == 0 && self.ep0 == Ep0::DataOut {
                    self.line_coding = std::mem::take(&mut self.out_data);
                    self.send_status();
                } else if ep != 0 && self.accept {
                    self.prepare_rx();
                }
            }
            if flags & 1 << 3 != 0 {
                self.setup_stage();
                self.wr(0xB08 + ep * 0x20, 1 << 3);
            }
        }
    }

    fn in_endpoints(&mut self) {
        let pending = self.rd(0x818) & self.rd(0x81C) & 0xFFFF;
        for ep in (0..7).filter(|ep| pending >> ep & 1 != 0) {
            let base = 0x900 + ep * 0x20;
            let empty = self.rd(0x834) >> ep & 1;
            let flags = self.rd(base + 8) & (self.rd(0x810) | empty << 7);
            if flags & 1 != 0 {
                self.modify(0x834, 1 << ep, 0);
                self.wr(base + 8, 1);
                if ep == 0 { self.ep0_in_done() } else { self.tx_done() }
            }
            if flags & 1 << 7 != 0 {
                self.fill_fifo(ep);
            }
        }
    }

    /// `DCD_WriteEmptyTxFifo`
    fn fill_fifo(&mut self, ep: u32) {
        let n = ep as usize;
        loop {
            let len = (self.in_data[n].len() - self.in_at[n]).min(64);
            let words = len.div_ceil(4);
            let space = self.rd(0x918 + ep * 0x20) & 0xFFFF;
            if len == 0 || space as usize <= words {
                break;
            }
            for word in 0..words {
                let mut bytes = [0; 4];
                for (i, byte) in bytes.iter_mut().enumerate() {
                    *byte = self.in_data[n].get(self.in_at[n] + word * 4 + i).copied().unwrap_or(0xEE);
                }
                self.wr(0x1000 + ep * 0x1000, u32::from_le_bytes(bytes));
            }
            self.in_at[n] += len;
            if self.in_at[n] == self.in_data[n].len() {
                self.modify(0x834, 1 << ep, 0);
            }
        }
    }

    /// `DCD_EP_Tx`
    fn transmit(&mut self, ep: u32, data: Vec<u8>) {
        let base = 0x900 + ep * 0x20;
        self.wr(base + 0x10, (data.len().div_ceil(64).max(1) as u32) << 19 | data.len() as u32);
        let empty = data.is_empty();
        self.in_data[ep as usize] = data;
        self.in_at[ep as usize] = 0;
        self.modify(base, 0, EPENA_CNAK);
        if !empty {
            self.modify(0x834, 0, 1 << ep);
        }
    }

    fn send_ep0(&mut self) {
        let len = self.ep0_tx.len().min(64);
        let chunk = self.ep0_tx.drain(..len).collect();
        self.transmit(0, chunk);
    }

    fn receive_ep0(&mut self) {
        self.wr(0xB10, 1 << 19 | 0x40);
        self.modify(0xB00, 0, EPENA_CNAK);
    }

    fn out_start(&mut self) {
        self.wr(0xB10, 3 << 29 | 1 << 19 | 0x18);
    }

    fn send_status(&mut self) {
        self.ep0 = Ep0::StatusIn;
        self.transmit(0, Vec::new());
        self.out_start();
    }

    fn ep0_in_done(&mut self) {
        if self.ep0 != Ep0::DataIn {
            return;
        }
        if !self.ep0_tx.is_empty() {
            self.send_ep0();
            self.receive_ep0();
        } else if std::mem::take(&mut self.ep0_zlp) {
            self.transmit(0, Vec::new());
            self.receive_ep0();
        } else {
            self.ep0 = Ep0::StatusOut;
            self.receive_ep0();
            self.out_start();
        }
    }

    fn stall_ep0(&mut self) {
        self.modify(0x900, 0, 1 << 21);
        self.modify(0xB00, 0, 1 << 21);
        self.out_start();
    }

    fn answer(&self) -> Option<Vec<u8>> {
        let text = |s: &str| {
            let mut out = vec![2 + 2 * s.len() as u8, 3];
            out.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
            out
        };
        Some(match u16::from_le_bytes([self.setup[2], self.setup[3]]) {
            0x0100 => vec![18, 1, 0, 2, 2, 2, 0, 64, 0x83, 0x04, 0x40, 0x57, 0, 2, 1, 2, 3, 1],
            0x0200 => self.config_descriptor(),
            0x0300 => vec![4, 3, 9, 4],
            _ if self.stall_texts => return None,
            0x0301 => text("Betaflight"),
            // 31 characters make 64 bytes: the answer needs a zero-length packet after it
            0x0302 => text("STM32 Virtual COM Port, 64 byte"),
            0x0303 => text("0x8000000"),
            _ => return None,
        })
    }

    fn config_descriptor(&self) -> Vec<u8> {
        let Config { cdc_in, cdc_out, cdc_cmd, .. } = self.config;
        let mut all = vec![9, 2, 67, 0, 2, 1, 0, 0xC0, 0x32];
        all.extend([9, 4, 0, 0, 1, 2, 2, 1, 0]);
        all.extend([5, 0x24, 0, 0x10, 1, 5, 0x24, 1, 0, 1, 4, 0x24, 2, 2, 5, 0x24, 6, 0, 1]);
        all.extend([7, 5, 0x80 | cdc_cmd, 3, 8, 0, 0xFF]);
        all.extend([9, 4, 1, 0, 2, 10, 0, 0, 0]);
        all.extend([7, 5, cdc_out, 2, 64, 0, 0, 7, 5, 0x80 | cdc_in, 2, 64, 0, 0]);
        all
    }

    fn setup_stage(&mut self) {
        let [kind, request, v0, v1, i0, i1, l0, l1] = self.setup;
        let value = u16::from_le_bytes([v0, v1]);
        let length = usize::from(u16::from_le_bytes([l0, l1]));
        self.requests.push((request, value, u16::from_le_bytes([i0, i1])));
        match (kind, request) {
            (0x80, 6) => match self.answer() {
                Some(mut data) => {
                    data.truncate(length);
                    self.ep0_zlp = data.len() % 64 == 0 && data.len() < length;
                    self.ep0 = Ep0::DataIn;
                    self.ep0_tx = data;
                    self.send_ep0();
                }
                None => self.stall_ep0(),
            },
            (0x00, 5) => {
                self.modify(0x800, 0, u32::from(value) << 4);
                self.send_status();
            }
            (0x00, 9) => {
                self.configure();
                self.send_status();
            }
            (0x21, 0x20) => {
                self.ep0 = Ep0::DataOut;
                self.out_data.clear();
                self.receive_ep0();
            }
            (0x21, 0x22) => {
                self.line_state = value;
                self.send_status();
            }
            (0x02, 1) if self.clears_halts => self.send_status(),
            _ => self.stall_ep0(),
        }
    }

    /// `usbd_cdc_Init`
    fn configure(&mut self) {
        let Config { cdc_in, cdc_out, cdc_cmd, .. } = self.config;
        let (cdc_in, cdc_out, cdc_cmd) = (u32::from(cdc_in), u32::from(cdc_out), u32::from(cdc_cmd));
        for (base, ep, kind, size, bit) in
            [(0x900, cdc_in, 2, 64, cdc_in), (0xB00, cdc_out, 2, 64, 16 + cdc_out), (0x900, cdc_cmd, 3, 8, cdc_cmd)]
        {
            if self.rd(base + ep * 0x20) & 1 << 15 == 0 {
                let fifo = if base == 0x900 { ep << 22 } else { 0 };
                self.modify(base + ep * 0x20, 0x7FF | 0xF << 22, 1 << 28 | 1 << 15 | fifo | kind << 18 | size);
            }
            self.modify(0x81C, 0, 1 << bit);
        }
        self.tx = Tx::Idle;
        self.configured = true;
        self.prepare_rx();
    }

    fn prepare_rx(&mut self) {
        let base = 0xB00 + u32::from(self.config.cdc_out) * 0x20;
        let size = self.config.rx_transfer as u32;
        self.wr(base + 0x10, (size / 64) << 19 | size);
        self.modify(base, 0, EPENA_CNAK);
    }

    fn start_tx(&mut self) {
        if self.tx == Tx::Idle && self.configured && !self.outgoing.is_empty() {
            self.send_next();
        }
    }

    fn send_next(&mut self) {
        let len = self.outgoing.len().min(self.config.tx_transfer);
        let chunk: Vec<u8> = self.outgoing.drain(..len).collect();
        self.tx = if len % 64 == 0 && self.outgoing.is_empty() { Tx::Zlp } else { Tx::Busy };
        self.transmit(self.config.cdc_in.into(), chunk);
    }

    /// `usbd_cdc_DataIn`
    fn tx_done(&mut self) {
        match self.tx {
            Tx::Busy if !self.outgoing.is_empty() => self.send_next(),
            Tx::Zlp => {
                self.transmit(self.config.cdc_in.into(), Vec::new());
                self.tx = Tx::ZlpSent;
            }
            _ => self.tx = Tx::Idle,
        }
    }
}

impl usb::Board for Driver {
    fn now(&self) -> Ns {
        self.now
    }
    fn run_for(&mut self, ns: Ns) -> Result<(), String> {
        Self::run_for(self, ns);
        Ok(())
    }
    fn usb(&mut self, _reference: &str, action: &mut dyn FnMut(&mut dyn UsbFunction)) -> bool {
        action(self.usb.at(self.now));
        true
    }
    fn serial(&mut self, _reference: &str, _index: usize, _action: &mut dyn FnMut(&mut dyn SerialPort)) -> bool {
        false
    }
}

/// The driver on a chip that is plugged into a computer, with a terminal program that opens the serial port whenever there
/// is one.
struct Desk {
    driver: Driver,
    computer: Computer,
    typed: Vec<u8>,
}

impl Deref for Desk {
    type Target = Driver;
    fn deref(&self) -> &Driver {
        &self.driver
    }
}
impl DerefMut for Desk {
    fn deref_mut(&mut self) -> &mut Driver {
        &mut self.driver
    }
}

impl Desk {
    fn new(config: Config) -> Self {
        let mut driver = Driver::new(config);
        let computer = Computer::new(&mut driver, ["U1"]);
        Self { driver, computer, typed: Vec::new() }
    }
    fn plugged_in(config: Config) -> Self {
        let mut desk = Self::new(config);
        desk.usb.set_cable(true);
        desk.init();
        desk.run_for(400 * MS);
        assert!(desk.is_open() && desk.configured);
        desk
    }
    fn is_open(&self) -> bool {
        self.computer.ports().first().is_some_and(|port| port.ready) && self.driver.usb.is_configured()
    }
    fn send(&mut self, data: &[u8]) {
        self.typed.extend(data);
    }
    fn take(&mut self) -> Vec<u8> {
        self.computer.port(0).map(SerialPort::take).unwrap_or_default()
    }
    fn run_for(&mut self, ns: Ns) {
        let end = self.driver.now + ns;
        while self.driver.now < end {
            if let Some(port) = self.computer.port(0).filter(|port| port.ready) {
                (port.open, port.settings.baud) = (true, 115_200);
                port.to_board.extend(self.typed.drain(..));
            }
            let step = MS.min(end - self.driver.now);
            self.computer.run_for(&mut self.driver, step).unwrap();
        }
    }
}

fn bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 7 + i / 251) as u8).collect()
}

#[test]
fn enumerates_like_a_pc() {
    let mut d = Desk::plugged_in(BETAFLIGHT);
    assert_eq!(d.line_coding, [0x00, 0xC2, 0x01, 0x00, 0, 0, 8]);
    assert_eq!(d.line_state, 3);
    assert_eq!(d.resets, 2);
    // the size of endpoint 0, another reset, the address; then what the computer wants to know
    assert_eq!(d.requests[..3], [(6, 0x0100, 0), (5, 1, 0), (6, 0x0100, 0)]);
    let requests: Vec<u8> = d.requests.iter().map(|r| r.0).collect();
    assert_eq!(requests, [6, 5, 6, 6, 6, 6, 6, 6, 9, 0x20, 0x22]);
    assert_eq!(d.rd(0x800) >> 4 & 0x7F, 1, "address");
    let (_, _, device) = d.computer.devices().next().expect("a device");
    assert_eq!((device.vendor, device.product), (0x0483, 0x5740));
    assert_eq!(device.manufacturer, "Betaflight");
    assert_eq!(device.name, "STM32 Virtual COM Port, 64 byte");
    assert_eq!(device.serial, "0x8000000");
}

#[test]
fn nothing_happens_without_a_cable() {
    let mut d = Desk::new(BETAFLIGHT);
    d.init();
    d.run_for(1000 * MS);
    assert!(!d.is_open());
    assert_eq!(d.requests.len(), 0);
    // plugging in later works too
    d.usb.set_cable(true);
    d.run_for(300 * MS);
    assert!(d.is_open());
}

#[test]
fn echoes_short_and_long_data() {
    let many = Config { tx_transfer: 512, rx_transfer: 256, ..BETAFLIGHT };
    let other_chip = Config { chip: &ESP32S3, cdc_out: 6, ..BETAFLIGHT };
    for config in [BETAFLIGHT, many, other_chip] {
        let mut d = Desk::plugged_in(config);
        for len in [1, 5, 63, 64, 65, 128, 1000, 4096] {
            let data = bytes(len);
            d.received.clear();
            d.send(&data);
            d.run_for(60 * MS);
            assert_eq!(d.received, data, "{len} bytes to the device");
            assert_eq!(d.take(), data, "{len} bytes back");
            assert_eq!(d.tx, Tx::Idle, "zero-length packet of {len} bytes taken");
        }
    }
}

/// The device has no room for the empty packet when the computer has it ready, right after a full one.
#[test]
fn an_empty_packet_waits_for_its_turn() {
    let mut d = Desk::plugged_in(BETAFLIGHT);
    d.out_lengths.clear();
    let mut transfer = usb::Transfer::output_with_end(1, bytes(128), 64);
    while transfer.poll(d.driver.usb.at(d.driver.now)).is_none() {
        d.driver.run_for(usb::FRAME);
    }
    d.run_for(MS);
    d.send(&bytes(10));
    d.run_for(10 * MS);
    assert_eq!(d.out_lengths, [64, 64, 0, 10]);
}

#[test]
fn finds_endpoints_in_the_descriptors() {
    let mut d = Desk::plugged_in(Config { cdc_in: 3, cdc_out: 2, cdc_cmd: 1, ..BETAFLIGHT });
    let data = bytes(300);
    d.send(&data);
    d.run_for(20 * MS);
    assert_eq!(d.received, data);
    assert_eq!(d.take(), data);
}

#[test]
fn survives_a_reboot_mid_stream() {
    let mut d = Desk::plugged_in(BETAFLIGHT);
    let data = bytes(5000);
    d.send(&data);
    d.run_for(MS);
    let before = d.received.len();
    assert!(before > 64 && before < data.len());

    d.usb.reset();
    assert!(!d.is_open() && !d.usb.irq());
    d.outgoing.clear();
    d.run_for(200 * MS);
    assert!(!d.is_open());
    d.init();
    d.run_for(400 * MS);
    assert!(d.is_open());
    // whatever the device had accepted is gone with it, the rest arrives in order
    assert_eq!(d.received, data, "accepted before the reset: {before}");
    let echoed = d.take();
    assert!(data.ends_with(&echoed[echoed.len() - 1000..]));
}

#[test]
fn waits_for_a_busy_device() {
    let mut d = Desk::plugged_in(BETAFLIGHT);
    d.accept = false;
    let data = bytes(1000);
    d.send(&data);
    d.run_for(500 * MS);
    // one packet fills the only transfer the firmware armed
    assert_eq!(d.received.len(), 64);
    d.accept = true;
    d.prepare_rx();
    d.run_for(50 * MS);
    assert_eq!(d.received, data);
}

#[test]
fn an_idle_port_costs_no_events() {
    let mut d = Desk::plugged_in(Config { unmask_sof: false, ..BETAFLIGHT });
    assert_eq!(d.usb.next_event(), None);
    let frame = d.rd(0x808) >> 8 & 0x7FF;
    d.now += 5 * MS;
    assert_eq!((d.rd(0x808) >> 8).wrapping_sub(frame) & 0x7FF, 5, "frames are still counted");
    assert_ne!(d.rd(0x014) & 1 << 3, 0, "and flagged");

    let mut d = Desk::plugged_in(BETAFLIGHT);
    let before = d.ticks;
    d.run_for(1000 * MS);
    assert_eq!(d.ticks - before, 1000, "one event per frame");
}

#[test]
fn unplugging_suspends_and_replugging_enumerates_again() {
    let mut d = Desk::plugged_in(BETAFLIGHT);
    let suspends = d.suspends;
    d.usb.set_cable(false);
    d.send(b"not lost, ");
    d.run_for(2 * MS);
    assert!(!d.is_open());
    assert_eq!(d.suspends, suspends);
    d.run_for(2 * MS);
    assert_eq!(d.suspends, suspends + 1);
    d.run_for(1000 * MS);
    assert_eq!(d.usb.next_event(), None, "no frames without a host");

    d.usb.set_cable(true);
    d.run_for(300 * MS);
    assert!(d.is_open());
    d.send(b"hello");
    d.run_for(20 * MS);
    assert_eq!(d.take(), b"not lost, hello");
}

#[test]
fn stalled_strings_are_optional() {
    let mut d = Desk::new(BETAFLIGHT);
    d.stall_texts = true;
    d.usb.set_cable(true);
    d.init();
    d.run_for(400 * MS);
    assert!(d.is_open());
    assert_eq!(d.computer.devices().next().map(|(_, _, device)| device.name.as_str()), Some(""));
}

/// USB 2.0, 9.4.5: a halted endpoint answers with STALL until the halt is cleared, and begins again with DATA0.
#[test]
fn a_halted_endpoint_is_reported_until_it_is_cleared() {
    let mut d = Desk::plugged_in(BETAFLIGHT);
    d.send(b"odd"); // so that the toggles are not where they began
    d.run_for(10 * MS);
    assert_eq!(d.take(), b"odd");
    d.modify(0x920, 0, 1 << 21);
    d.modify(0xB20, 0, 1 << 21);
    let now = d.now;
    let device = d.driver.usb.at(now);
    assert_eq!(usb::Transfer::input(0x81, 64, 64).poll(device), Some(Err(usb::Trouble::Stall)));
    assert_eq!(usb::Transfer::output(1, vec![1]).poll(device), Some(Err(usb::Trouble::Stall)));
    assert!(!device.is_halted(0x82) && !device.is_halted(3), "the others are fine");
    // the firmware clears both when it is told to, and DATA0 is next
    d.modify(0x920, 1 << 21, 1 << 28);
    d.modify(0xB20, 1 << 21, 1 << 28);
    d.clears_halts = true;
    for endpoint in [0x81, 0x01] {
        let setup = [0x02, 1, 0, 0, endpoint, 0, 0, 0];
        assert_eq!(usb::control(&mut d.driver, "U1", setup, &[], 100 * MS), Ok(Vec::new()));
    }
    d.received.clear();
    d.send(b"again");
    d.run_for(10 * MS);
    assert_eq!(d.take(), b"again");
    assert_eq!(d.received, b"again");
}

/// Nobody asks for the answer any more, and then the same question comes again: the device hears it twice.
#[test]
fn a_question_that_was_given_up_is_asked_again() {
    let mut d = Desk::plugged_in(BETAFLIGHT);
    let count = |d: &Desk| d.requests.iter().filter(|request| request.1 == 0x0303).count();
    let before = count(&d);
    let setup = [0x80, 6, 3, 3, 9, 4, 255, 0];
    assert_eq!(d.usb.at(0).control(setup, &[]), board::Control::Later);
    d.driver.run_for(100 * MS);
    assert_eq!(usb::control(&mut d.driver, "U1", setup, &[], 100 * MS).map(|text| text.len()), Ok(20));
    assert_eq!(count(&d), before + 2);
}

#[test]
fn the_host_keeps_trying_a_device_that_does_not_answer() {
    let mut d = Desk::new(BETAFLIGHT);
    d.usb.set_cable(true);
    d.init();
    d.modify(0x008, 1, 0);
    d.run_for(3000 * MS);
    assert!(!d.is_open());
    assert_eq!(d.requests.len(), 0);
    d.modify(0x008, 0, 1);
    d.run_for(3000 * MS);
    assert!(d.is_open());
}

#[test]
fn a_core_reset_alone_makes_the_host_start_over() {
    let mut d = Desk::plugged_in(BETAFLIGHT);
    d.wr(0x010, 1);
    assert_eq!(d.rd(0x038) >> 16 & 1, 1, "the pull-up is back at once");
    d.run_for(MS);
    assert!(!d.is_open());
    d.init();
    d.run_for(400 * MS);
    assert!(d.is_open());
}

#[test]
fn a_computer_that_does_not_look_holds_the_device_back() {
    let mut d = Desk::plugged_in(BETAFLIGHT);
    let data = bytes(10_000);
    d.outgoing.extend(&data);
    d.driver.run_for(1000 * MS);
    assert_eq!(d.outgoing.len(), data.len() - 64);
    d.run_for(1000 * MS);
    assert_eq!(d.take(), data);
}

/// 19 packets of 64 bytes per frame is the limit of the bus. A firmware that gets one packet ready at a time gets one across
/// each time the computer looks.
#[test]
fn bulk_data_moves_at_full_speed_rates() {
    let rate = |config| {
        let mut d = Desk::plugged_in(config);
        d.outgoing.extend(bytes(100_000));
        d.run_for(50 * MS);
        d.take().len() / 50
    };
    let (single, many) = (rate(BETAFLIGHT), rate(Config { tx_transfer: 512, ..BETAFLIGHT }));
    assert!((480..=512).contains(&single), "{single} bytes per ms");
    assert!((900..=1216).contains(&many), "{many} bytes per ms");
}

#[test]
fn global_nak_and_endpoint_disable_report_back() {
    let mut d = Desk::plugged_in(BETAFLIGHT);
    d.modify(0x018, 1 << 4, 0);
    d.wr(0x804, 1 << 9);
    assert_eq!(d.rd(0x014) & 1 << 7, 0);
    assert_eq!(d.rd(0x020) >> 17 & 0xF, 1);
    assert_ne!(d.rd(0x014) & 1 << 7, 0, "GONAKEFF once the entry is read");
    d.modify(0x804, 0, 1 << 10);
    assert_eq!(d.rd(0x014) & 1 << 7, 0);

    d.transmit(1, bytes(64));
    d.modify(0x920, 0, 1 << 27);
    assert_ne!(d.rd(0x928) & 1 << 6, 0, "INEPNE");
    d.modify(0x920, 0, 1 << 30);
    assert_ne!(d.rd(0x928) & 1 << 1, 0, "EPDISD");
    assert_eq!(d.rd(0x920) & 1 << 31, 0);
}

#[test]
fn vbus_sensing_needs_bus_power_on_its_pin() {
    let mut d = Desk::new(Config { gccfg: 1 << 16 | 1 << 19, ..BETAFLIGHT });
    d.usb.set_cable(true);
    d.init();
    d.run_for(500 * MS);
    assert!(!d.is_open() && d.requests.is_empty());
    assert_eq!(d.rd(0x000) & 1 << 19, 0, "no session");

    d.usb.set_vbus(true);
    d.run_for(400 * MS);
    assert!(d.is_open());
    assert_ne!(d.rd(0x000) & 1 << 19, 0, "BSVLD");
    assert_ne!(d.rd(0x014) & 1 << 30, 0, "SRQINT");

    d.usb.set_vbus(false);
    d.run_for(MS);
    assert!(!d.is_open());
    assert_eq!(d.rd(0x004), 1 << 2, "SEDET");
}

#[test]
fn a_fifo_layout_the_chip_cannot_hold_is_reported() {
    let faults = |rx_fifo, tx_fifo| {
        let mut d = Desk::plugged_in(Config { rx_fifo, tx_fifo, ..BETAFLIGHT });
        let mut found = Vec::new();
        for _ in 0..2 {
            d.outgoing.extend(b"hello");
            d.run_for(20 * MS);
            found.extend(d.usb.take_fault());
        }
        found
    };
    assert_eq!(faults(128, BETAFLIGHT.tx_fifo), [""; 0]);
    assert_eq!(faults(128, 160 << 16 | 0xA0), [""; 0], "fills the memory to the last word");
    for (rx_fifo, tx_fifo, complaint) in [
        (128, 128 << 16 | 0x140, "transmit FIFO 1 at words 320 to 447, but the chip has only 320"),
        (128, 64 << 16 | 0x101, "transmit FIFO 1 at words 257 to 320, but the chip has only 320"),
        (128, 64 << 16 | 0x9F, "transmit FIFO 0 (words 128 to 159) and transmit FIFO 1 (words 159 to 222) overlap"),
        (129, 64 << 16 | 0xA0, "receive FIFO (words 0 to 128) and transmit FIFO 0 (words 128 to 159) overlap"),
    ] {
        let found = faults(rx_fifo, tx_fifo);
        assert!(found.len() == 1 && found[0].contains(complaint), "{found:?}");
    }
}

/// ST's library stalls endpoint 0 when a control transfer is over, a few microseconds late, because it has to work its interrupt
/// off first. The next SETUP has to find the stall and end it, so it must not be there already.
#[test]
fn the_computer_pauses_between_two_requests() {
    const GET_STATUS: [u8; 8] = [0x80, 0, 0, 0, 0, 0, 2, 0];
    const GINTSTS: u32 = 0x14;
    const RXFLVL: u32 = 1 << 4;
    let mut desk = Desk::plugged_in(BETAFLIGHT);
    let ask = |desk: &mut Desk| {
        let now = desk.now;
        desk.usb.at(now).control(GET_STATUS, &[])
    };
    let answered = (0..1000).any(|_| {
        desk.driver.run_for(10_000);
        matches!(ask(&mut desk), Control::Done(_) | Control::Stall)
    });
    assert!(answered);
    desk.driver.run_for(20_000); // works off the end of that transfer
    assert_eq!(desk.rd(GINTSTS) & RXFLVL, 0);
    assert!(matches!(ask(&mut desk), Control::Later));
    assert_eq!(desk.rd(GINTSTS) & RXFLVL, 0, "no SETUP so soon");
    let now = desk.now + 300_000;
    desk.usb.at(now).control(GET_STATUS, &[]);
    assert_ne!(desk.rd(GINTSTS) & RXFLVL, 0, "but a little later");
}
