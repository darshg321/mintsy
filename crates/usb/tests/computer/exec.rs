//! Real programs with the bench plugged in. They are ones that every Linux has, and those of FTDI boards where they are
//! installed.
use crate::bench::{ICEPROG, MS, OTHER, bitstream, board, drive, state};
use board::{Fabric, Level, Ns, SerialPort, UsbFunction};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use usb::Board;
use usb::exec::{Options, run};

const OPTIONS: Options = Options { after: 200 * MS, real_time: false };

/// Runs it with its output in a file: exit code and what it said.
fn exec(board: &mut dyn Board, mut command: Command) -> (Option<i32>, String) {
    let file = Scratch::new("output", b"");
    let output = fs::File::create(&file.0).expect("file");
    command.stdout(output.try_clone().expect("file")).stderr(output);
    let status = run(board, ["U2", "U4", "U6"], command, OPTIONS, |_| ()).expect("runs");
    (status.code(), fs::read_to_string(&file.0).expect("text"))
}
fn shell(board: &mut dyn Board, script: &str) -> (Option<i32>, String) {
    let mut command = Command::new("sh");
    command.args(["-ec", script]);
    exec(board, command)
}
/// Python without anything that is not part of it.
fn python(board: &mut dyn Board, script: &str) -> (Option<i32>, String) {
    let mut command = Command::new("python3");
    command.args(["-c", script]);
    exec(board, command)
}
fn installed(program: &str) -> bool {
    let there =
        std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|path| path.join(program).exists()));
    if !there {
        eprintln!("{program} is not installed, so this is not tested");
    }
    there
}

struct Scratch(PathBuf);
impl Scratch {
    fn new(name: &str, data: &[u8]) -> Self {
        let id = std::thread::current().id();
        let path = std::env::temp_dir().join(format!("boardsim-test-{}-{id:?}-{name}", std::process::id()));
        fs::write(&path, data).expect("writes");
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Whether a device belongs to a simulated board that another program has plugged into this computer. Those come and go.
fn is_simulated(file: &Path) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let Ok(about) = fs::metadata(file) else { return false };
    let number = about.rdev();
    let (major, minor) = ((number >> 8) & 0xfff | (number >> 32) & !0xfff, number & 0xff | (number >> 12) & !0xff);
    let kind = if about.file_type().is_block_device() { "block" } else { "char" };
    fs::canonicalize(format!("/sys/dev/{kind}/{major}:{minor}")).is_ok_and(|path| path.to_string_lossy().contains("vhci_hcd"))
}
/// Files of this computer that lead to hardware.
fn real_devices() -> Vec<PathBuf> {
    fn collect(folder: &Path, found: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let harmless = ["pts", "shm", "fd", "mqueue", "null", "zero", "full", "random", "urandom", "tty", "ptmx"];
            if harmless.iter().any(|name| path == Path::new("/dev").join(name)) {
                continue;
            }
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => collect(&path, found),
                Ok(kind) if !kind.is_file() && !is_simulated(&path) => found.push(path),
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    collect(Path::new("/dev"), &mut found);
    found
}

/// The owner's real board may be plugged in while a program that writes flash chips runs here.
#[test]
fn real_hardware_does_not_exist_for_the_program() {
    let real = real_devices();
    let real_usb: Vec<PathBuf> = fs::read_dir("/sys/bus/usb/devices").into_iter().flatten().flatten().map(|e| e.path()).collect();
    println!("{} real device files, {} real USB devices and interfaces", real.len(), real_usb.len());
    let list = Scratch::new("real", format!("{real:?}\n{real_usb:?}").replace("\"/", "r\"/").as_bytes());
    let script = r#"
import os, stat, sys
real, usb = [eval(line) for line in open(sys.argv[1])]
print("reachable", [p for p in real if os.path.exists(p) and not p.startswith(("/dev/std", "/dev/bus/usb/001/002", "/dev/ttyUSB"))])
print("usb", [p for p in usb if os.path.exists(p) and p != "/sys/bus/usb/devices/1-1"])
nodes = [os.path.join(d, f) for d, _, files in os.walk("/dev") for f in files]
kinds = {p: os.stat(p) for p in nodes if os.path.exists(p)}
# major numbers: 1 memory, 5 the terminal, 136 to 143 pseudo terminals
print("others", [p for p, s in kinds.items() if stat.S_ISBLK(s.st_mode) or stat.S_ISCHR(s.st_mode)
                 and os.major(s.st_rdev) not in (1, 5, *range(136, 144))])
for kind, major in (("usb", 189), ("ttyUSB", 188), ("ttyACM", 166)):
    try:
        os.mknod("/tmp/boardsim-node", 0o600 | stat.S_IFCHR, os.makedev(major, 0))
        os.close(os.open("/tmp/boardsim-node", os.O_RDWR))
        print("made a", kind)
    except PermissionError:
        pass
print(sorted(os.listdir("/sys/bus/usb/devices")), sorted(os.listdir("/sys/class/tty")), os.listdir("/dev/bus/usb/001"))
"#;
    let mut command = Command::new("python3");
    command.args(["-c", script]).arg(&list.0);
    let (code, text) = exec(&mut board(ICEPROG, 0, vec![]), command);
    let expected = "reachable []\nusb []\nothers []\n['1-1'] ['ttyUSB0', 'ttyUSB1'] ['002']\n";
    assert_eq!((code, text.as_str()), (Some(0), expected));
    // and nothing of it is left behind
    assert_eq!(real_devices(), real);
}

/// libusb as the system has it, with and without the driver of the kernel in the way.
#[test]
fn libusb_finds_and_uses_a_device() {
    let script = r#"
import sys
from ctypes import *
try:
    usb = CDLL("libusb-1.0.so.0")
except OSError:
    sys.exit("libusb is not installed")
usb.libusb_open_device_with_vid_pid.restype = c_void_p
usb.libusb_open_device_with_vid_pid.argtypes = [c_void_p, c_uint16, c_uint16]
context = c_void_p()
assert usb.libusb_init(byref(context)) == 0
h = c_void_p(usb.libusb_open_device_with_vid_pid(context, 0x0403, 0x6010))
assert h, "not found"
text = create_string_buffer(64)
usb.libusb_get_string_descriptor_ascii(h, 2, text, 64)
print(text.value.decode())
print("driver", usb.libusb_kernel_driver_active(h, 1), "claim", usb.libusb_claim_interface(h, 1))
print("detach", usb.libusb_detach_kernel_driver(h, 1), usb.libusb_claim_interface(h, 1))
def control(request, value, index):
    return usb.libusb_control_transfer(h, 0x40, request, value, index, None, 0, 1000)
print("baud", control(0, 0, 2), control(3, 0xC068, 0x202), control(9, 1, 2))
data, count = bytes(range(256)) * 4, c_int()
print("out", usb.libusb_bulk_transfer(h, 4, data, len(data), byref(count), 1000), count.value)
got, buffer = b"", create_string_buffer(4096)
while len(got) < len(data):
    assert usb.libusb_bulk_transfer(h, 0x83, buffer, 4096, byref(count), 1000) == 0
    packets = buffer.raw[:count.value]
    got += b"".join(packets[at + 2:at + 512] for at in range(0, len(packets), 512))
print("in", got == data)
print("stall", control(0x77, 0, 9), "nothing", usb.libusb_bulk_transfer(h, 0x85, buffer, 64, byref(count), 10))
print("release", usb.libusb_release_interface(h, 1), usb.libusb_attach_kernel_driver(h, 1), usb.libusb_kernel_driver_active(h, 1))
usb.libusb_close(h)
"#;
    let (code, text) = python(&mut board(ICEPROG, 0, vec![]), script);
    if text.contains("libusb is not installed") {
        return;
    }
    let expected = "Dual RS232-HS\ndriver 1 claim -6\ndetach 0 0\nbaud 0 0 0\nout 0 1024\nin True\nstall -9 nothing -1\n\
                    release 0 0 1\n";
    assert_eq!((code, text.as_str()), (Some(0), expected));
}

/// Programs with an event loop, those on tokio, nusb and libuv among them, read the descriptors from the file of a device and give it to
/// `epoll` before they ask it anything.
#[test]
fn a_device_can_be_waited_for_with_epoll() {
    let script = r#"
import os, select
from ctypes import *
class Urb(Structure):
    _fields_ = [("type", c_ubyte), ("endpoint", c_ubyte), ("status", c_int), ("flags", c_uint), ("buffer", c_void_p),
                ("length", c_int), ("actual", c_int), ("start", c_int), ("packets", c_int), ("errors", c_int),
                ("signr", c_uint), ("context", c_void_p)]
SUBMIT, REAP_NOW = 0x8038550A, 0x4008550D
ioctl = lambda file, request, data: print("ioctl", CDLL(None).ioctl(file, c_ulong(request), byref(data)))
file = os.open("/dev/bus/usb/001/002", os.O_RDWR)
print("descriptors", os.read(file, 4096)[8:12].hex())
events = select.epoll()
events.register(file, select.EPOLLOUT)
print("before", events.poll(0))
data = create_string_buffer(bytes([0x80, 6, 0, 1, 0, 0, 18, 0]) + bytes(18), 26)
urb = Urb(type=2, endpoint=0, buffer=addressof(data), length=26)
ioctl(file, SUBMIT, urb)
print("ready", events.poll(5) == [(file, select.EPOLLOUT)])
done = c_void_p()
ioctl(file, REAP_NOW, done)
print("mine", done.value == addressof(urb), urb.status, urb.actual, data.raw[8:].hex()[16:24])
print("after", events.poll(0))
other = os.open("/etc/passwd", os.O_RDONLY)
try:
    events.register(other)
except PermissionError:
    print("a plain file is refused as ever")
"#;
    let (code, text) = python(&mut board(ICEPROG, 0, vec![]), script);
    let expected = "descriptors 03041060\nbefore []\nioctl 0\nready True\nioctl 0\nmine True 0 18 03041060\nafter []\na plain file is refused as ever\n";
    assert_eq!((code, text.as_str()), (Some(0), expected));
}

/// What pyserial does, without needing it: speed, modem lines, waiting until everything is out.
#[test]
fn a_serial_port_behaves_like_one() {
    let mut fabric = board(ICEPROG, 0, vec![]);
    drive(&mut fabric, "BDBUS3", 0.0); // CTS# is active, DSR# is not
    let script = r#"
import fcntl, os, select, struct, termios, time, tty
port = os.open("/dev/ttyUSB1", os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
tty.setraw(port)
settings = termios.tcgetattr(port)
settings[4] = settings[5] = termios.B115200
termios.tcsetattr(port, termios.TCSANOW, settings)
lines = lambda: struct.unpack("I", fcntl.ioctl(port, termios.TIOCMGET, b"\0" * 4))[0]
change = lambda how, what: fcntl.ioctl(port, how, struct.pack("I", what))
text = b"The quick brown fox " * 20
os.write(port, text)
termios.tcdrain(port)
got = b""
while len(got) < len(text) and select.select([port], [], [], 60)[0]:
    got += os.read(port, 4096)
print(got == text, hex(lines()))
change(termios.TIOCMBIC, termios.TIOCM_DTR)
print(hex(lines()))
change(termios.TIOCMSET, termios.TIOCM_DTR)
print(hex(lines()), os.isatty(port))
# half a minute of text, thrown away while it goes out: what is on the wire already still comes, the rest never does. A busy computer may let
# seconds pass between two lines of this
def speed(baud):
    settings[4] = settings[5] = baud
    termios.tcsetattr(port, termios.TCSANOW, settings)
speed(termios.B300)
there = lambda: os.read(port, 4096) if select.select([port], [], [], 0)[0] else b""
print(os.write(port, b"left over " * 90))
termios.tcflush(port, termios.TCIOFLUSH)
time.sleep(1)
came = there()
time.sleep(5)
print(len(came) < 900, there())
speed(termios.B115200)
"#;
    let (code, text) = python(&mut fabric, script);
    assert_eq!((code, text.as_str()), (Some(0), "True 0x26\n0x24\n0x22 True\n900\nTrue b''\n"));
    let channel = &state(&fabric, "U6")["channels"]["B"];
    assert_eq!((&channel["baud"], &channel["dtr"], &channel["rts"]), (&json!(115_246), &json!(false), &json!(false)), "closed");
}

/// Sleeping is board time: a program that waits for a chip waits long enough on a slow simulation, and not longer than
/// needed on a fast one.
#[test]
fn sleeping_is_board_time() {
    let mut fabric = board(ICEPROG, 0, vec![]);
    let (clock, before) = (Instant::now(), fabric.now());
    assert_eq!(shell(&mut fabric, "sleep 50; python3 -c 'import time; time.sleep(10)'; exit 7").0, Some(7));
    let (wall, board_time) = (clock.elapsed(), fabric.now() - before);
    let slept = OPTIONS.after + 60_000 * MS;
    assert!(board_time >= slept, "{board_time}");
    // While the program works the board keeps to the clock on the wall, however long that takes on a busy computer.
    let worked = Duration::from_nanos(board_time - slept);
    assert!(worked <= wall + Duration::from_millis(100), "{worked:?} more than it slept, in {wall:?}");
    // a quarter of a minute for a minute, where a few seconds are usual
    assert!(wall < Duration::from_nanos(slept / 4) + worked, "{wall:?} for {board_time} ns");
}

/// A board that takes much longer to simulate than it lives.
struct Slow(Fabric);
impl Board for Slow {
    fn now(&self) -> Ns {
        self.0.now()
    }
    fn run_for(&mut self, ns: Ns) -> Result<(), String> {
        std::thread::sleep(Duration::from_nanos(ns * 20));
        self.0.run_for(ns)
    }
    fn usb(&mut self, reference: &str, action: &mut dyn FnMut(&mut dyn UsbFunction)) -> bool {
        self.0.usb(reference, action).is_some()
    }
    fn serial(&mut self, reference: &str, index: usize, action: &mut dyn FnMut(&mut dyn SerialPort)) -> bool {
        self.0.serial(reference, index, action).is_some()
    }
}

/// Python says until when it wants to sleep, not how long, and the clock on the wall goes on until somebody hears of it.
#[test]
fn a_nap_on_a_slow_board_is_not_shorter() {
    let mut slow = Slow(board(ICEPROG, 0, vec![]));
    let naps = |board: &mut Slow, count: u32| {
        let before = board.now();
        assert_eq!(python(board, &format!("import time\nfor i in range({count}): time.sleep(0.02)")).0, Some(0));
        board.now() - before
    };
    let start = naps(&mut slow, 0);
    let took = naps(&mut slow, 10);
    assert!(took >= start + 195 * MS, "{took} ns with ten naps of 20 ms, {start} without");
}

#[test]
fn a_program_that_does_not_exist() {
    let command = Command::new("/nowhere/tool");
    let error = run(&mut board(ICEPROG, 0, vec![]), ["U6"], command, OPTIONS, |_| ()).expect_err("no program");
    assert!(error.contains("cannot start /nowhere/tool"), "{error}");
}

/// Pulls the plug at one time and puts it back at another.
struct Loose(Fabric, [Ns; 2]);
impl Board for Loose {
    fn now(&self) -> Ns {
        self.0.now()
    }
    fn run_for(&mut self, ns: Ns) -> Result<(), String> {
        let before = self.0.now();
        Board::run_for(&mut self.0, ns)?;
        for (time, on) in self.1.into_iter().zip([false, true]) {
            if (before..self.0.now()).contains(&time) {
                self.0.set("PC1", "connected", &json!(on))?;
            }
        }
        Ok(())
    }
    fn usb(&mut self, reference: &str, action: &mut dyn FnMut(&mut dyn UsbFunction)) -> bool {
        Board::usb(&mut self.0, reference, action)
    }
    fn serial(&mut self, reference: &str, index: usize, action: &mut dyn FnMut(&mut dyn SerialPort)) -> bool {
        Board::serial(&mut self.0, reference, index, action)
    }
}

#[test]
fn a_cable_that_is_pulled() {
    let mut loose = Loose(board(ICEPROG, 0, vec![]), [1_000 * MS, 1_500 * MS]);
    let script = r#"
import os, time
names = lambda: (sorted(n for n in os.listdir("/dev") if n.startswith("ttyU")), os.listdir("/dev/bus/usb/001"), os.listdir("/sys/bus/usb/devices"))
port = os.open("/dev/ttyUSB1", os.O_RDWR | os.O_NOCTTY)
print(names())
try:
    print("read", os.read(port, 1))
except OSError as error:
    print(error.strerror)
print(names())
time.sleep(1)
print(names())
"#;
    let (code, text) = python(&mut loose, script);
    // a terminal that hangs up reads as at its end, or as an error, depending on when it is asked
    let text = text.replace("read b''", "Input/output error");
    let all = "(['ttyUSB0', 'ttyUSB1'], ['002'], ['1-1'])\nInput/output error\n([], [], [])\n(['ttyUSB0', 'ttyUSB1'], ['003'], ['1-2'])\n";
    assert_eq!((code, text.as_str()), (Some(0), all));
}

/// icestorm's own tool, on a board that is made for it and on one with other pins, where it cannot configure the FPGA.
#[test]
fn iceprog_loads_an_fpga() {
    if !installed("iceprog") {
        return;
    }
    let data = bitstream(104_090);
    let file = Scratch::new("top.bin", &data);
    for (lines, accepted) in [(ICEPROG, true), (OTHER, false)] {
        let mut fabric = board(lines, data.len(), vec![]);
        let mut command = Command::new("iceprog");
        command.arg("-S").arg(&file.0);
        let (code, text) = exec(&mut fabric, command);
        let log = state(&fabric, "U2").to_string();
        assert_eq!(code, Some(0), "{text}");
        // it sends a few empty bytes too
        let got = fabric.contents("U2").expect("memory");
        assert_eq!(got.windows(data.len()).any(|part| part == data), accepted, "{log}");
        let done = fabric.pin_of(fabric.processors()[0], lines[2]).expect("pin");
        assert_eq!(fabric.level(done) == Level::High, accepted);
    }
}

/// The flash of such a board: identify, erase, write, compare.
#[test]
fn iceprog_writes_a_flash() {
    if !installed("iceprog") {
        return;
    }
    let data = bitstream(70_000);
    let file = Scratch::new("flash.bin", &data);
    let mut fabric = board(ICEPROG, 0, vec![]);
    let mut command = Command::new("iceprog");
    command.arg(&file.0);
    let (code, text) = exec(&mut fabric, command);
    assert!(code == Some(0) && text.contains("VERIFY OK") && text.contains("0xEF 0x40 0x18"), "{text}");
    assert_eq!(fabric.contents("U4").expect("memory")[..data.len()], data);
}
