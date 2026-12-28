//! The USB/IP side of a device, against the examples in the kernel's documentation and against a host controller that is
//! written here: the drivers of `Computer` talk to the chips through it.
use crate::bench::{ICEPROG, board, part};
use board::{Control, Fabric, Ns, SerialPort, UsbFunction};
use serde_json::json;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use usb::usbip::Device;
use usb::{Board, Computer, Settings};

fn hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
    digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|two| u8::from_str_radix(str::from_utf8(two).expect("text"), 16).expect("digits"))
        .collect()
}
fn pair() -> (UnixStream, UnixStream) {
    let (a, b) = UnixStream::pair().expect("sockets");
    a.set_nonblocking(true).expect("mode");
    b.set_nonblocking(true).expect("mode");
    (a, b)
}
fn everything(line: &mut UnixStream) -> Vec<u8> {
    let mut data = Vec::new();
    match line.read_to_end(&mut data) {
        Err(error) if error.kind() != ErrorKind::WouldBlock => panic!("{error}"),
        _ => data,
    }
}

/// Endpoint 1 in both directions, 64 bytes: what the documentation's HID device is.
#[derive(Default)]
struct Hid {
    got: Vec<u8>,
    ready: VecDeque<Vec<u8>>,
    asked: usize,
}
impl UsbFunction for Hid {
    fn attached(&self) -> bool {
        true
    }
    fn control(&mut self, _setup: [u8; 8], _data: &[u8]) -> Control {
        Control::Stall
    }
    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> usize {
        assert_eq!(endpoint, 1);
        self.got.extend(data);
        data.len()
    }
    fn bulk_in(&mut self, endpoint: u8, _limit: usize) -> Option<Vec<u8>> {
        assert_eq!(endpoint, 0x81);
        self.asked += 1;
        self.ready.pop_front()
    }
}

const INPUT: &str = "00000001 00000d05 0001000f 00000001 00000001 00000200 00000040 ffffffff 00000000 00000004 00000000 00000000";
const INPUT_ANSWER: &str =
    "00000003 00000d05 00000000 00000000 00000000 00000000 00000040 ffffffff 00000000 00000000 00000000 00000000";
const OUTPUT: &str =
    "00000001 00000d06 0001000f 00000000 00000001 00000000 00000040 ffffffff 00000000 00000004 00000000 00000000";
const OUTPUT_ANSWER: &str =
    "00000003 00000d06 00000000 00000000 00000000 00000000 00000040 ffffffff 00000000 00000000 00000000 00000000";

/// `Documentation/usb/usbip_protocol.rst`, "EXAMPLE". There the word 0xffffffff, "no packets of a fixed rate", is in the place
/// of `start_frame`, and the table before it says it belongs one word further; an answer repeats what the request has there.
#[test]
fn the_example_of_the_documentation() {
    let (mut host, line) = pair();
    let (mut device, mut hid) = (Device::new(line), Hid::default());
    let report: Vec<u8> = (0..64).map(|n| n * 3).collect();
    // in pieces, as a network brings them
    for byte in [hex(INPUT), hex(OUTPUT), report.clone()].concat() {
        host.write_all(&[byte]).expect("writes");
        device.poll(&mut hid, 0).expect("understands");
    }
    assert_eq!(hid.got, report);
    let without_frame = |text: &str| {
        let mut bytes = hex(text);
        bytes[28..32].fill(0);
        bytes
    };
    assert_eq!(everything(&mut host), without_frame(OUTPUT_ANSWER), "the other direction does not wait for it");
    hid.ready.push_back(report.clone());
    device.poll(&mut hid, 4_000_000).expect("runs");
    assert_eq!(everything(&mut host), [without_frame(INPUT_ANSWER), report].concat());
}

#[test]
fn a_transfer_is_given_up() {
    let (mut host, line) = pair();
    let (mut device, mut hid) = (Device::new(line), Hid::default());
    host.write_all(&hex(INPUT)).expect("writes");
    device.poll(&mut hid, 0).expect("runs");
    let unlink = |sequence: &str| hex(&format!("00000002 {sequence} 0001000f 00000000 00000000 00000d05 {}", "00".repeat(24)));
    let answer =
        |sequence: &str, status: &str| hex(&format!("00000004 {sequence} {} {status} {}", "00".repeat(12), "00".repeat(24)));
    host.write_all(&unlink("00000d07")).expect("writes");
    device.poll(&mut hid, 4_000_000).expect("runs");
    // -104, ECONNRESET, and nothing about the transfer itself any more
    assert_eq!(everything(&mut host), answer("00000d07", "ffffff98"));
    hid.ready.push_back(vec![1; 64]);
    device.poll(&mut hid, 8_000_000).expect("runs");
    assert!(everything(&mut host).is_empty() && hid.ready.len() == 1);
    // too late: it has been answered
    host.write_all(&unlink("00000d08")).expect("writes");
    device.poll(&mut hid, 12_000_000).expect("runs");
    assert_eq!(everything(&mut host), answer("00000d08", "00000000"));
}

/// The interval of the examples is 4: at full speed an interrupt endpoint gets its turn every 4 ms.
#[test]
fn an_interrupt_endpoint_is_asked_in_its_interval() {
    let (mut host, line) = pair();
    let (mut device, mut hid) = (Device::new(line), Hid::default());
    for sequence in 0..4 {
        host.write_all(&hex(&INPUT.replace("00000d05", &format!("0000000{sequence}")))).expect("writes");
        hid.ready.push_back(vec![sequence; 64]);
    }
    let mut answered = Vec::new();
    for now in (0..20_000_000).step_by(usb::FRAME as usize) {
        device.poll(&mut hid, now).expect("runs");
        let answer = everything(&mut host);
        if !answer.is_empty() {
            assert_eq!(answer[48..], [answered.len() as u8; 64]);
            answered.push(now / 1_000_000);
        }
    }
    assert_eq!(answered, [0, 4, 8, 12]);
}

#[test]
fn a_line_that_ends_or_makes_no_sense() {
    for (data, kind) in [
        (vec![], ErrorKind::UnexpectedEof),
        (vec![9; 48], ErrorKind::InvalidData),
        (hex(&INPUT.replace("00000040", "7fffffff")), ErrorKind::InvalidData),
    ] {
        let (mut host, line) = pair();
        host.write_all(&data).expect("writes");
        if data.is_empty() {
            drop(host);
        }
        assert_eq!(Device::new(line).poll(&mut Hid::default(), 0).expect_err("over").kind(), kind);
    }
}

// ---- a host controller ------------------------------------------------------------------------------------------------

/// Sends transfers over the line and is a device for the drivers of `Computer`.
struct Host {
    line: UnixStream,
    input: Vec<u8>,
    sequence: u32,
    /// Transfers on their way, by endpoint, with the request for control transfers.
    waiting: HashMap<u8, (u32, [u8; 8])>,
    /// Those that are back: status, bytes that count, data.
    back: HashMap<u32, (i32, usize, Vec<u8>)>,
    is_input: HashMap<u32, bool>,
}
impl Host {
    fn submit(&mut self, endpoint: u8, setup: [u8; 8], length: usize, data: &[u8]) {
        self.sequence += 1;
        let input = endpoint & 0x80 != 0;
        let words = [1, self.sequence, 0x1_0002, u32::from(input), u32::from(endpoint & 15), 0, length as u32, 0, 0, 0];
        let header: Vec<u8> = words.iter().flat_map(|word: &u32| word.to_be_bytes()).chain(setup).collect();
        self.line.write_all(&[&header, data].concat()).expect("room");
        self.waiting.insert(endpoint, (self.sequence, setup));
        self.is_input.insert(self.sequence, input);
    }
    fn listen(&mut self) {
        self.input.extend(everything(&mut self.line));
        while self.input.len() >= 48 {
            let word = |at: usize| u32::from_be_bytes(self.input[at..at + 4].try_into().expect("four"));
            let (command, sequence, status, count) = (word(0), word(4), word(20) as i32, word(24) as usize);
            assert_eq!((command, word(8), word(12), word(16)), (3, 0, 0, 0));
            let length = if self.is_input[&sequence] { count } else { 0 };
            if self.input.len() < 48 + length {
                return;
            }
            let data = self.input[48..48 + length].to_vec();
            self.input.drain(..48 + length);
            assert!(self.back.insert(sequence, (status, count, data)).is_none(), "answered twice");
        }
    }
    fn result(&mut self, endpoint: u8) -> Option<(i32, usize, Vec<u8>)> {
        self.listen();
        let result = self.back.remove(&self.waiting.get(&endpoint)?.0)?;
        self.waiting.remove(&endpoint);
        Some(result)
    }
}
impl UsbFunction for Host {
    fn attached(&self) -> bool {
        true
    }
    fn control(&mut self, setup: [u8; 8], data: &[u8]) -> Control {
        let input = setup[0] & 0x80 != 0;
        let endpoint = setup[0] & 0x80;
        if !self.waiting.contains_key(&endpoint) {
            let length = usize::from(u16::from_le_bytes([setup[6], setup[7]]));
            self.submit(endpoint, setup, length, if input { &[] } else { data });
        }
        match self.result(endpoint) {
            None => Control::Later,
            Some((0, _, data)) => Control::Done(data),
            Some((status, ..)) => {
                assert_eq!(status, -32, "EPIPE");
                Control::Stall
            }
        }
    }
    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> usize {
        if let Some((status, count, _)) = self.result(endpoint) {
            assert!(status == 0 && count > 0);
        }
        if self.waiting.contains_key(&endpoint) {
            return 0;
        }
        self.submit(endpoint, [0; 8], data.len(), data);
        data.len()
    }
    fn bulk_in(&mut self, endpoint: u8, limit: usize) -> Option<Vec<u8>> {
        if !self.waiting.contains_key(&endpoint) {
            self.submit(endpoint, [0; 8], limit, &[]);
        }
        let (status, _, data) = self.result(endpoint)?;
        assert_eq!(status, 0);
        Some(data)
    }
}

/// A board whose USB devices are reached over lines only.
pub struct Remote {
    fabric: Fabric,
    ends: Vec<(&'static str, Device<UnixStream>, RefCell<Host>)>,
}
impl Remote {
    pub fn new(fabric: Fabric, references: &[&'static str]) -> Self {
        let end = |reference: &&'static str| {
            let (line, device) = pair();
            let host = Host {
                line,
                input: vec![],
                sequence: 0,
                waiting: HashMap::new(),
                back: HashMap::new(),
                is_input: HashMap::new(),
            };
            (*reference, Device::new(device), RefCell::new(host))
        };
        Self { fabric, ends: references.iter().map(end).collect() }
    }
}
impl Board for Remote {
    fn now(&self) -> Ns {
        self.fabric.now()
    }
    fn run_for(&mut self, ns: Ns) -> Result<(), String> {
        let now = self.fabric.now();
        for (reference, device, _) in &mut self.ends {
            self.fabric.usb(reference, |chip| device.poll(chip, now).expect("the line holds")).expect("has a USB port");
        }
        Board::run_for(&mut self.fabric, ns)
    }
    fn usb(&mut self, reference: &str, action: &mut dyn FnMut(&mut dyn UsbFunction)) -> bool {
        let end = self.ends.iter().find(|(name, ..)| *name == reference);
        end.is_some_and(|(.., host)| {
            action(&mut *host.borrow_mut());
            true
        })
    }
    fn serial(&mut self, _: &str, _: usize, _: &mut dyn FnMut(&mut dyn SerialPort)) -> bool {
        false
    }
}

/// A high-speed device with vendor requests and a full-speed one of the standard class, both found, driven and used.
#[test]
fn drivers_work_over_the_line() {
    let extra = vec![part("U8", "VirtualPort", &json!({}), &[("X", "GND")])];
    let mut board = Remote::new(board(ICEPROG, 0, extra), &["U6", "U8"]);
    let mut computer = Computer::new(&mut board, ["U6", "U8"]);
    let mut run = |computer: &mut Computer, ms: u64| {
        for _ in 0..ms * 8 {
            Board::run_for(&mut board, usb::FRAME).expect("runs");
            computer.poll(&mut board);
        }
    };
    run(&mut computer, 400);
    let found: Vec<(String, String)> =
        computer.ports().iter().filter(|port| port.ready).map(|port| (port.name.clone(), port.path.clone())).collect();
    let name = |name: &str, path: &str| (name.to_owned(), path.to_owned());
    let expected = [name("U6 channel A", "/dev/ttyUSB0"), name("U6 channel B", "/dev/ttyUSB1"), name("U8", "/dev/ttyACM0")];
    let sorted = |mut list: Vec<(String, String)>| {
        list.sort();
        list
    };
    assert_eq!(sorted(found), sorted(expected.to_vec()));
    // more than a packet of 512 bytes
    let text: Vec<u8> = (0..1500).map(|n| b'a' + (n * 7 % 26) as u8).collect();
    for (path, capitals) in [("/dev/ttyUSB1", false), ("/dev/ttyACM0", true)] {
        let index = computer.ports().iter().position(|port| port.path == path).expect("port");
        let port = computer.port(index).expect("port");
        port.settings = Settings { baud: 1_000_000, ..Settings::default() };
        port.send(&text);
        run(&mut computer, 100);
        let got = computer.port(index).expect("port").take();
        assert_eq!(got.len(), text.len(), "{path}");
        assert_eq!(got, if capitals { text.to_ascii_uppercase() } else { text.clone() }, "{path}");
    }
}
