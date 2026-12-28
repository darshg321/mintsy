//! The drivers of this computer's kernel against the simulated chips, through its virtual USB port. Skipped where the setup
//! has not been done (`boardsim setup usb`). Only files of devices on that port are touched.
use crate::bench::{ICEPROG, MS, board, drive, part};
use board::Fabric;
use library::Library;
use linux::SerialPort;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};
use usb::vhci::{Cables, Hub, serve};

/// The programs are a process of their own, as real ones are. In one process with the board they could keep each other alive for
/// ever: a call to the driver ends only when the line of the device closes, and the line only with the process. This variable
/// names the socket on which the programs give the board orders, a line each: "plug" and "unplug" for the first cable, or a part,
/// whose files are the answer.
const ORDERS: &str = "BOARDSIM_KERNEL_TEST";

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

struct Desk(BufReader<UnixStream>);
impl Desk {
    fn order(&mut self, order: &str) -> String {
        writeln!(self.0.get_mut(), "{order}").expect("the board runs");
        let mut answer = String::new();
        self.0.read_line(&mut answer).expect("the board runs");
        answer
    }
    /// The serial ports of a part, once there are `count` that this user may open: udev needs a moment.
    fn ports(&mut self, reference: &str, count: usize) -> Vec<PathBuf> {
        within(reference, || {
            let files = self.order(reference);
            let ports: Vec<PathBuf> = files.split_whitespace().filter(|file| file.contains("/tty")).map(PathBuf::from).collect();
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

/// What programs do, while the board runs in the other process.
fn programs(mut desk: Desk) {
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
    desk.order("unplug");
    within("the end of the port", || held.read().is_err().then_some(()));
    desk.ports("U6", 0);
    drop(held);
    desk.ports("U7", 1);
    desk.order("plug");
    let again = desk.ports("U6", 2);
    let mut port = SerialPort::open(&again[1], 115_200).expect("opens");
    assert!(echo(&mut port, &text) == text, "its driver has set it up anew");
}

/// Does what the programs say, and lets the board run until they are gone.
fn obey(fabric: &mut Fabric, cables: &mut Cables, mut orders: UnixStream) {
    let mut heard = Vec::new();
    loop {
        serve(fabric, cables, 2 * MS);
        let mut buffer = [0; 100];
        match orders.read(&mut buffer) {
            Ok(0) => return,
            Ok(count) => heard.extend(&buffer[..count]),
            Err(error) => assert_eq!(error.kind(), ErrorKind::WouldBlock, "{error}"),
        }
        let Some(order) = heard.strip_suffix(b"\n").map(|order| String::from_utf8_lossy(order).into_owned()) else { continue };
        heard.clear();
        let mut answer = String::new();
        if let "plug" | "unplug" = order.as_str() {
            fabric.set("PC1", "connected", &json!(order == "plug")).expect("setting");
        } else if let Some(connection) = cables.connections().into_iter().find(|connection| connection.reference == order) {
            let files: Vec<_> = connection.files.iter().map(|file| file.to_string_lossy()).collect();
            answer = files.join(" ");
        }
        writeln!(orders, "{answer}").expect("the programs listen");
    }
}

#[test]
fn the_kernel_drives_the_simulated_chips() {
    if let Some(path) = std::env::var_os(ORDERS) {
        return programs(Desk(BufReader::new(UnixStream::connect(path).expect("the board"))));
    }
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
    let path = std::env::temp_dir().join(format!("boardsim-kernel-{}", std::process::id()));
    let listener = UnixListener::bind(&path).expect("socket");
    let mut worker = Command::new(std::env::current_exe().expect("this test"));
    worker.args(["kernel::the_kernel_drives_the_simulated_chips", "--exact", "--nocapture"]).env(ORDERS, &path);
    let mut worker = worker.spawn().expect("starts");
    let (orders, _) = listener.accept().expect("the programs");
    std::fs::remove_file(&path).expect("nobody else needs it");
    orders.set_nonblocking(true).expect("mode");
    obey(&mut fabric, &mut cables, orders);
    // the ports close with the program, and their drivers have some last words for the chips
    serve(&mut fabric, &mut cables, 100 * MS);
    assert!(worker.wait().expect("ends").success(), "see above");
}
