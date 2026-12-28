//! The drivers of this computer's kernel against the simulated chips, through its virtual USB port. Skipped where the setup
//! has not been done (`boardsim setup usb`). Only files of devices on that port are touched.
use crate::bench::{ICEPROG, MS, board, drive, part};
use board::Fabric;
use library::Library;
use linux::SerialPort;
use serde_json::{Value, json};
use std::fs::File;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use usb::vhci::{Cables, Connection, Hub, serve};

/// What the other side asks of the bench.
enum Order {
    Plug(bool),
    Look(Sender<Vec<Connection>>),
}

/// An FT2232H (`U6`) and a CP2102 (`U7`) with their data lines tied together, and a virtual serial port (`U8`).
fn bench() -> Fabric {
    let library = Library::built_in().expect("library");
    let cp2102 = Value::Object(library.entry("cp2102").expect("entry").defaults());
    let pads =
        [("VREGIN", "VBUS5"), ("VREGOUT", "V33"), ("GND", "GND"), ("DP", "DP2"), ("DM", "DM2"), ("TXD_A", "L2"), ("RXD_A", "L2")];
    let mut host = part("PC2", "UsbHost", &json!({}), &[("VBUS", "VBUS2"), ("DP", "DP2"), ("DM", "DM2"), ("GND", "GND")]);
    host.external = true;
    let port = part("U8", "VirtualPort", &json!({}), &[("X", "GND")]);
    let mut fabric = board(ICEPROG, 0, vec![part("U7", "UsbSerial", &cp2102, &pads), host, port]);
    drive(&mut fabric, "VBUS5", 5.0);
    fabric
}

/// Tries again until it gives something, for ten seconds.
#[track_caller]
fn within<R>(what: &str, mut attempt: impl FnMut() -> Option<R>) -> R {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(result) = attempt() {
            return result;
        }
        assert!(Instant::now() < end, "{what}: not within ten seconds");
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Desk(Sender<Order>);
impl Desk {
    /// The serial ports of a part, once there are `count` that this user may open: udev needs a moment.
    fn ports(&self, reference: &str, count: usize) -> Vec<PathBuf> {
        within(reference, || {
            let (sender, answer) = channel();
            self.0.send(Order::Look(sender)).expect("the board runs");
            let connections = answer.recv().expect("the board runs");
            let files = connections.into_iter().find(|connection| connection.reference == reference)?.files;
            let ports: Vec<PathBuf> = files.into_iter().filter(|file| file.to_string_lossy().contains("/tty")).collect();
            let usable = |port: &PathBuf| File::options().read(true).write(true).open(port).is_ok();
            (ports.len() == count && ports.iter().all(usable)).then_some(ports)
        })
    }
}

/// Sends a text and waits until it is back.
#[track_caller]
fn echo(port: &mut SerialPort, text: &[u8]) -> Vec<u8> {
    let (mut sent, mut got): (usize, Vec<u8>) = (0, Vec::new());
    within("the echo", || {
        sent += port.write(&text[sent..]).expect("writes");
        got.extend(port.read().expect("reads"));
        (got.len() >= text.len()).then_some(())
    });
    got
}

/// What programs do, while the board runs on another thread.
fn programs(orders: Sender<Order>) {
    let desk = Desk(orders);
    let text: Vec<u8> = (0..2000).map(|n| b'a' + (n * 7 % 26) as u8).collect();
    // ftdi_sio, cp210x and cdc_acm
    let ftdi = desk.ports("U6", 2);
    let bridge = desk.ports("U7", 1);
    let class = desk.ports("U8", 1);
    assert!(class[0].to_string_lossy().contains("ttyACM") && bridge[0].to_string_lossy().contains("ttyUSB"));
    let mut held = SerialPort::open(&ftdi[1], 1_000_000).expect("opens");
    assert!(echo(&mut held, &text) == text);
    let mut port = SerialPort::open(&bridge[0], 460_800).expect("opens");
    assert!(echo(&mut port, &text) == text);
    let mut port = SerialPort::open(&class[0], 115_200).expect("opens");
    assert!(echo(&mut port, &text) == text.to_ascii_uppercase());
    // the cable is pulled while a program has the port open
    desk.0.send(Order::Plug(false)).expect("the board runs");
    within("the end of the port", || held.read().is_err().then_some(()));
    desk.ports("U6", 0);
    drop(held);
    desk.ports("U7", 1);
    desk.0.send(Order::Plug(true)).expect("the board runs");
    let again = desk.ports("U6", 2);
    let mut port = SerialPort::open(&again[1], 115_200).expect("opens");
    assert!(echo(&mut port, &text) == text, "its driver has set it up anew");
}

fn obey(fabric: &mut Fabric, cables: &Cables, orders: &Receiver<Order>) {
    for order in orders.try_iter() {
        match order {
            Order::Plug(on) => fabric.set("PC1", "connected", &json!(on)).expect("setting"),
            Order::Look(answer) => answer.send(cables.connections()).unwrap_or_default(),
        }
    }
}

#[test]
fn the_kernel_drives_the_simulated_chips() {
    let hub = match Hub::open() {
        Ok(hub) => hub,
        Err(missing) => {
            eprintln!("SKIPPED: {missing}");
            return;
        }
    };
    // one at a time on this computer: the port has eight places
    let lock = File::create(std::env::temp_dir().join("boardsim-vhci.lock")).expect("lock file");
    lock.lock().expect("lock");
    let mut fabric = bench();
    let mut cables = Cables::new(hub, &mut fabric, ["U2", "U6", "U7", "U8"]);
    let (sender, orders) = channel();
    let worker = std::thread::spawn(move || programs(sender));
    while !worker.is_finished() {
        serve(&mut fabric, &mut cables, 2 * MS);
        obey(&mut fabric, &cables, &orders);
    }
    // the ports close with the program, and their drivers have some last words for the chips
    serve(&mut fabric, &mut cables, 100 * MS);
    worker.join().expect("everything worked");
}
