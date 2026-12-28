//! The USB devices of a board as devices of this computer, for every program on it.
//!
//! Linux has a USB host controller that is not made of hardware: `vhci-hcd`, meant for devices that are plugged into another
//! computer. It gets a connected socket and expects the device at the other end (`usbip`); here that is the simulated
//! chip in this very process. The kernel then does what it does with real devices: it finds them, starts its drivers and
//! makes the files in `/dev`.
use crate::acts::Acts;
use crate::pace::Pace;
use crate::sleep::Sleep;
use crate::usbip::Device;
use crate::watchdog::Watchdog;
use crate::{Board, FRAME};
use board::{Control, Ns};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Where the controller is, once its driver is loaded.
const HUB: &str = "/sys/devices/platform/vhci_hcd.0";
/// `VDEV_ST_NULL`: nothing is plugged into this port.
const FREE: &str = "004";
/// `enum usb_device_speed`
const FULL_SPEED: u32 = 2;
const HIGH_SPEED: u32 = 3;
/// The kernel sometimes overlooks a device, above all when several come at the same moment (its port stays in the state "not
/// assigned"). So they come one after the other, and one that is not greeted after this long is pulled and plugged in again.
const GREETING: Duration = Duration::from_millis(1500);
/// The kernel asks devices one after the other and is patient with each: one that never answers would keep all others waiting for
/// more than a minute. So a device gets its first question here, for the device descriptor, and is plugged in when it answers.
const HELLO: [u8; 8] = [0x80, 6, 0, 1, 0, 0, 18, 0];
/// The question for a configuration, which says what kind of device it is. Its head has nine bytes, with the length of all.
const fn configuration(number: u8, [low, high]: [u8; 2]) -> [u8; 8] {
    [0x80, 6, number, 2, 0, 0, low, high]
}
const HEAD: [u8; 2] = [9, 0];
/// USB 2.0, 9.2.6.4: 500 ms until the data comes; a device may still be starting.
const SILENCE: Ns = 1_000_000_000;
/// When a device could not be plugged in, or was pulled from the other side, this passes before the next try.
const PAUSE: Ns = 1_000_000_000;

/// The virtual host controller of this computer.
#[derive(Debug, Clone)]
pub struct Hub {
    folder: PathBuf,
    /// `/dev`
    dev: PathBuf,
    /// Plugs devices in for this process, which may not do it itself.
    helper: Option<Helper>,
}

/// A small program of the installed package that the administrator has allowed whoever sits at this computer to start as root
/// (`tools/linux/plug-in`). It loads the driver too. From elsewhere, as over ssh, it does not start.
#[derive(Debug, Clone)]
struct Helper {
    /// `pkexec /usr/lib/boardsim/plug-in`
    words: Vec<PathBuf>,
}
impl Helper {
    fn find() -> Option<Self> {
        let program = std::env::current_exe().ok()?.canonicalize().ok()?.with_file_name("plug-in");
        program.is_file().then(|| Self { words: vec!["pkexec".into(), program] })
    }
    /// The device is at the other end of its standard input.
    fn run(&self, line: Stdio, order: &[String]) -> io::Result<()> {
        let (program, words) = self.words.split_first().ok_or(io::ErrorKind::NotFound)?;
        let end =
            Command::new(program).args(words).args(order).stdin(line).stdout(Stdio::null()).stderr(Stdio::piped()).output()?;
        let said = String::from_utf8_lossy(&end.stderr);
        if end.status.success() {
            return Ok(());
        }
        Err(io::Error::other(said.lines().next_back().unwrap_or("not allowed").to_owned()))
    }
}

impl Hub {
    /// `Err` says what is missing, in words for a user.
    pub fn open() -> Result<Self, String> {
        Self::at(Path::new(HUB)).or_else(|why| {
            let hub = Self { folder: HUB.into(), dev: "/dev".into(), helper: Some(Helper::find().ok_or_else(|| why.clone())?) };
            hub.helper.as_ref().map_or(Ok(()), |helper| helper.run(Stdio::null(), &[])).map_err(|_| why)?;
            Ok(hub)
        })
    }
    fn at(folder: &Path) -> Result<Self, String> {
        let hub = Self { folder: folder.to_owned(), dev: "/dev".into(), helper: None };
        let how = "\"boardsim setup usb\" prints the commands for that";
        match OpenOptions::new().write(true).open(folder.join("attach")) {
            Ok(_) => Ok(hub),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Err(format!("the driver of the virtual USB port, vhci-hcd, is not loaded; {how}"))
            }
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                Err(format!("this user may not plug devices into the virtual USB port; {how}"))
            }
            Err(error) => Err(format!("cannot use the virtual USB port: {error}")),
        }
    }

    /// Rows of the table of ports: number, state, name of the device that is plugged in.
    fn rows(&self) -> io::Result<Vec<(u32, String, String)>> {
        let table = fs::read_to_string(self.folder.join("status"))?;
        let row = |line: &str| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            match fields.as_slice() {
                // the ports for super speed are of no use
                ["hs", number, state, .., name] => Some((number.parse().ok()?, (*state).to_owned(), (*name).to_owned())),
                _ => None,
            }
        };
        Ok(table.lines().filter_map(row).collect())
    }
    /// The device that was on this port last is still known to the kernel, which clears up a moment after the port is free. A
    /// new one that comes in this moment would be taken for the old one.
    fn is_haunted(&self, port: u32) -> bool {
        let buses = fs::read_dir(&self.folder).into_iter().flatten().flatten();
        buses.flat_map(|bus| fs::read_dir(bus.path())).flatten().flatten().any(|entry| {
            // "3-2" is the device on the second port of bus 3; its interfaces are "3-2:1.0"
            let name = entry.file_name().to_string_lossy().into_owned();
            name.split_once('-').is_some_and(|(bus, place)| bus.parse::<u32>().is_ok() && place == (port + 1).to_string())
        })
    }
    /// Gives the kernel the other end of the line. The number of the port it is on.
    fn plug(&self, line: &UnixStream, high_speed: bool) -> io::Result<u32> {
        let free = self.rows()?.into_iter().find(|(port, state, _)| state == FREE && !self.is_haunted(*port));
        let (port, ..) = free.ok_or_else(|| io::Error::other("all virtual USB ports are in use"))?;
        // a number for the device at the other end; nobody looks at it
        let device = port + 1;
        let speed = if high_speed { HIGH_SPEED } else { FULL_SPEED };
        if let Some(helper) = &self.helper {
            helper.run(OwnedFd::from(line.try_clone()?).into(), &[port, device, speed].map(|number| number.to_string()))?;
            return Ok(port);
        }
        let order = format!("{port} {} {device} {speed}", line.as_raw_fd());
        // the whole order in one call, or the kernel sees only a part of it
        OpenOptions::new().write(true).open(self.folder.join("attach"))?.write_all(order.as_bytes())?;
        Ok(port)
    }
    /// The files in `/dev` that lead to the device on a port, as far as the kernel has made them by now.
    fn files(&self, port: u32) -> Vec<PathBuf> {
        let rows = self.rows().unwrap_or_default();
        let Some((.., name)) = rows.into_iter().find(|(number, state, _)| *number == port && state != FREE) else {
            return Vec::new();
        };
        let buses = fs::read_dir(&self.folder).into_iter().flatten().flatten().map(|entry| entry.path());
        let mut found: Vec<PathBuf> = Vec::new();
        for bus in buses.filter(|path| path.join(&name).is_dir()) {
            collect(&bus.join(&name), &self.dev, &mut found);
        }
        found.sort();
        found
    }
}

/// Files that lead to a device and its parts. The kernel has their numbers in files called `dev`, and udev makes a link by number
/// once it has set the rights.
///
/// The files `uevent` beside them have the names too, but must not be read here: some kernels (5.15 of Ubuntu 22.04) make the reader
/// wait until the device is set up, which in turn waits for an answer from the device, that is from this very thread. Nothing
/// ends that, and no other USB device of the computer is set up any more.
fn collect(folder: &Path, dev: &Path, found: &mut Vec<PathBuf>) {
    if let Ok(number) = fs::read_to_string(folder.join("dev")) {
        let kind = if folder.iter().any(|name| name == "block") { "block" } else { "char" };
        found.extend(dev.join(kind).join(number.trim()).canonicalize());
    }
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            collect(&entry.path(), dev, found);
        }
    }
}

/// Our end of a line to the kernel. The watchdog knows it too, but does not keep it open.
#[derive(Debug)]
struct Wire(Arc<UnixStream>);
impl Read for Wire {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        (&*self.0).read(buffer)
    }
}
impl Write for Wire {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        (&*self.0).write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        (&*self.0).flush()
    }
}
impl AsRawFd for Wire {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

struct Plugged {
    port: u32,
    device: Device<Wire>,
    /// On the clock of the computer, which is the one that counts here.
    since: Instant,
    /// The kernel has asked it something.
    greeted: bool,
}
struct Cable {
    reference: String,
    plugged: Option<Plugged>,
    /// Not before this time.
    again: Ns,
    /// When it got its first question.
    asked: Option<Ns>,
    /// The next one.
    question: [u8; 8],
    /// How many configurations it says it has.
    configurations: u8,
    /// It stays out, because it would do something by itself.
    acts: Option<Acts>,
    /// The port it was on before the computer slept.
    left: Option<u32>,
    trouble: Option<String>,
}

/// What a user sees of a cable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connection {
    /// The part on the board.
    pub reference: String,
    pub plugged: bool,
    /// `/dev/bus/usb/005/002`, `/dev/ttyUSB0`...
    pub files: Vec<PathBuf>,
    /// Why it is not plugged in although it should be.
    pub trouble: Option<String>,
    /// It waits until somebody asks for it: see `Cables::only_quiet`.
    pub acts: Option<Acts>,
}

/// The cables between the board and this computer: one for each part with a USB device port. A device is plugged in as
/// long as its pull-up is on the bus and the bus reaches a computer. Dropping this pulls all of them.
pub struct Cables {
    hub: Hub,
    cables: Vec<Cable>,
    sleep: Sleep,
    watchdog: Watchdog,
    only_quiet: bool,
    changed: bool,
}

impl Cables {
    /// Looks for USB devices at all these parts.
    pub fn new<'a>(hub: Hub, board: &mut dyn Board, references: impl IntoIterator<Item = &'a str>) -> Self {
        Self::with(hub, board, references, Sleep::watch())
    }
    fn with<'a>(hub: Hub, board: &mut dyn Board, references: impl IntoIterator<Item = &'a str>, sleep: Sleep) -> Self {
        let has_one = |reference: &&str| board.usb(reference, &mut |_| ());
        let cable = |reference: &str| Cable {
            reference: reference.to_owned(),
            plugged: None,
            again: 0,
            asked: None,
            question: HELLO,
            configurations: 0,
            acts: None,
            left: None,
            trouble: None,
        };
        let (cables, watchdog) = (references.into_iter().filter(has_one).map(cable).collect(), Watchdog::new(sleep.sign()));
        Self { hub, cables, sleep, watchdog, only_quiet: false, changed: false }
    }
    /// Keeps devices out that would do something by themselves to whoever sits at this computer. For boards that are plugged in
    /// without anybody having asked for it.
    #[must_use]
    pub fn only_quiet(self) -> Self {
        Self { only_quiet: true, ..self }
    }
    /// Somebody has asked for all of them.
    pub fn let_all_in(&mut self) {
        self.only_quiet = false;
        for cable in &mut self.cables {
            self.changed |= cable.acts.take().is_some();
            cable.plugged.iter_mut().for_each(|plugged| plugged.device.keep_quiet(false));
        }
    }
    /// Parts whose devices stay out for now, and what they are.
    pub fn kept_out(&self) -> impl Iterator<Item = (&str, Acts)> {
        self.cables.iter().filter_map(|cable| Some((cable.reference.as_str(), cable.acts?)))
    }
    /// Whether others stay out than when this was asked last.
    pub fn take_change(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// Lets the kernel and the chips have what they have for each other. Call it often: data moves only then, a packet per
    /// endpoint at least every 125 us of board time for full speed. True when something happened, so that it is worth
    /// coming back soon.
    pub fn poll(&mut self, board: &mut dyn Board) -> bool {
        if self.sleep.is_coming() {
            self.watchdog.is_alive();
            self.leave();
            return false;
        }
        self.sleep.hold();
        self.watchdog.is_alive();
        let now = board.now();
        let mut busy = false;
        let mut waits = self.cables.iter().any(|cable| cable.plugged.as_ref().is_some_and(|plugged| !plugged.greeted));
        for cable in &mut self.cables {
            let Cable { reference, plugged, again, asked, question, configurations, acts, trouble, .. } = cable;
            board.usb(reference, &mut |device| {
                if !device.attached() {
                    // the line closes, and the kernel sees the device leave
                    (*plugged, *asked, *question, *trouble) = (None, None, HELLO, None);
                    // it may come back as something else: many boards are a disk only while they get a new program
                    self.changed |= acts.take().is_some();
                    return;
                }
                if acts.is_some() {
                    return;
                }
                if plugged.as_ref().is_some_and(|plugged| !plugged.greeted && plugged.since.elapsed() > GREETING) {
                    (*plugged, waits) = (None, false);
                }
                if plugged.is_none() && now >= *again && !waits {
                    let since = *asked.get_or_insert(now);
                    let answer = device.control(*question, &[]);
                    if answer == Control::Later {
                        let is_silent = now > since + SILENCE;
                        *trouble = is_silent
                            .then(|| "it is plugged in but does not answer: its program does not run its USB port".into());
                        busy |= !is_silent;
                        return;
                    }
                    if let (Control::Done(said), true) = (&answer, self.only_quiet) {
                        let number = question[2];
                        let next = match *said.as_slice() {
                            _ if *question == HELLO => {
                                *configurations = said.get(17).copied().unwrap_or(1);
                                Some(configuration(0, HEAD))
                            }
                            [_, _, low, high, ..] if *question == configuration(number, HEAD) && [low, high] != HEAD => {
                                Some(configuration(number, [low, high]))
                            }
                            _ => {
                                *acts = Acts::of(said);
                                let is_last = number.saturating_add(1) >= *configurations;
                                (acts.is_none() && !is_last).then(|| configuration(number + 1, HEAD))
                            }
                        };
                        if let Some(next) = next {
                            (*question, busy) = (next, true);
                            return;
                        }
                    }
                    (*asked, *question) = (None, HELLO);
                    if acts.is_some() {
                        (self.changed, *trouble) = (true, None);
                        return;
                    }
                    waits = true;
                    match connect(&self.hub, device.is_high_speed()) {
                        Ok(mut new) => {
                            new.device.keep_quiet(self.only_quiet);
                            self.watchdog.add(&new.device.line().0);
                            (*plugged, *trouble) = (Some(new), None);
                        }
                        Err(error) => (*again, *trouble) = (now + PAUSE, Some(error.to_string())),
                    }
                }
                let Some(connection) = plugged else { return };
                match connection.device.poll(device, now) {
                    Ok(something) => {
                        connection.greeted |= something;
                        busy |= something || !connection.greeted;
                    }
                    Err(_) => {
                        *acts = connection.device.acts();
                        self.changed |= acts.is_some();
                        (*plugged, *again) = (None, now + PAUSE);
                    }
                }
            });
        }
        busy
    }
    /// The computer is about to sleep. It may, once the kernel has seen all devices leave.
    fn leave(&mut self) {
        for cable in &mut self.cables {
            cable.left = cable.plugged.take().map(|plugged| plugged.port).or(cable.left);
        }
        if self.sleep.is_held() {
            let rows = self.hub.rows().unwrap_or_default();
            let is_free = |port: u32| rows.iter().all(|(number, state, _)| *number != port || state == FREE);
            if self.cables.iter().filter_map(|cable| cable.left).all(is_free) {
                self.sleep.let_go();
            }
        }
    }
    /// Waits until the kernel has something to say, but not longer than this. For the time in which the board does not run.
    pub fn wait(&self, time: Duration) {
        let lines = self.cables.iter().filter_map(|cable| Some(cable.plugged.as_ref()?.device.line()));
        linux::wait_for_data(lines, time);
    }

    pub fn connections(&self) -> Vec<Connection> {
        let connection = |cable: &Cable| Connection {
            reference: cable.reference.clone(),
            plugged: cable.plugged.is_some(),
            files: cable.plugged.as_ref().map_or_else(Vec::new, |plugged| self.hub.files(plugged.port)),
            trouble: cable.trouble.clone(),
            acts: cable.acts,
        };
        self.cables.iter().map(connection).collect()
    }
}

fn connect(hub: &Hub, high_speed: bool) -> io::Result<Plugged> {
    let (ours, theirs) = UnixStream::pair()?;
    ours.set_nonblocking(true)?;
    let port = hub.plug(&theirs, high_speed)?;
    Ok(Plugged { port, device: Device::new(Wire(Arc::new(ours))), since: Instant::now(), greeted: false })
}

/// How long the board runs at a time while nobody uses its devices.
const QUIET: Ns = 1_000_000;
/// It is taken for used until nothing has happened for this long.
const RESTS_AFTER: Ns = 20_000_000;

/// Runs the board for this long, as fast as the real one or slower, with its devices plugged in.
pub fn serve(board: &mut dyn Board, cables: &mut Cables, time: Ns) {
    let end = board.now() + time;
    let mut pace = Pace::new(board.now());
    let mut last_use = board.now();
    while board.now() < end {
        let now = board.now();
        if cables.poll(board) {
            last_use = now;
        }
        match pace.ahead(now, false) {
            Some(ahead) => cables.wait(ahead),
            // a board on which no processor can go on still has power, and its USB chips work
            None => drop(board.run_for(if now < last_use + RESTS_AFTER { FRAME } else { QUIET })),
        }
    }
}

/// What an administrator does once, so that a normal user can plug simulated devices in. This program only prints it.
#[derive(Debug, Clone)]
pub struct Setup {
    /// What it is for, and the command.
    pub steps: Vec<(String, String)>,
    pub undo: String,
}

/// The commands for users of this group.
pub fn setup(group: &str) -> Setup {
    const MODULE: &str = "/etc/modules-load.d/boardsim.conf";
    const RULES: &str = "/etc/udev/rules.d/70-boardsim.rules";
    let step = |why: &str, command: String| (why.to_owned(), command);
    // `detach` frees a port whose session hangs; there are no real devices on this controller
    let files = ["attach", "detach"]
        .map(|file| format!("RUN+=\"/bin/chgrp {group} /sys%p/{file}\", RUN+=\"/bin/chmod 0220 /sys%p/{file}\""));
    let port = format!("ACTION==\"bind\", SUBSYSTEM==\"platform\", KERNEL==\"vhci_hcd.0\", {}", files.join(", "));
    let devices = format!("KERNELS==\"vhci_hcd.0\", SUBSYSTEM==\"usb|tty|hidraw\", GROUP=\"{group}\", MODE=\"0660\"");
    Setup {
        steps: vec![
            step(
                &format!(
                    "Let the group {group} plug simulated devices into the virtual USB port, and use those devices. Real devices keep \
                     their rights. (Whoever is in this group could then also plug in a simulated keyboard.)"
                ),
                format!("sudo tee {RULES} > /dev/null << 'END'\n{port}\n{devices}\nEND\nsudo udevadm control --reload"),
            ),
            step(
                "Load the driver of that port, which comes with the kernel, at every start and now.",
                // the driver may be there already, and then only the trigger makes the rule work; it waits until that is done
                format!(
                    "echo vhci-hcd | sudo tee {MODULE} > /dev/null\nsudo modprobe vhci-hcd\n\
                     sudo udevadm trigger --action=bind --settle {HUB}"
                ),
            ),
        ],
        undo: format!("sudo rm {MODULE} {RULES}\nsudo udevadm control --reload\nsudo modprobe -r vhci-hcd"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use board::{SerialPort, UsbFunction};

    /// The files of the driver: the table as Linux prints it (`drivers/usb/usbip/vhci_sysfs.c`), an `attach` that keeps
    /// what is written to it, and a device on port 1.
    struct Fake(PathBuf);
    impl Fake {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("boardsim-vhci-{}-{name}", std::process::id()));
            let tty = folder.join("usb5/5-2/5-2:1.0/ttyUSB3/tty/ttyUSB3");
            fs::create_dir_all(&tty).unwrap();
            let dev = folder.join("dev");
            fs::create_dir_all(dev.join("char")).unwrap();
            for (part, number, name) in [(&folder.join("usb5/5-2"), "189:518", "usb-005-007"), (&tty, "188:3", "ttyUSB3")] {
                fs::write(part.join("dev"), format!("{number}\n")).unwrap();
                fs::write(dev.join(name), "").unwrap();
                std::os::unix::fs::symlink(dev.join(name), dev.join("char").join(number)).unwrap();
                // whoever reads this waits for ever
                assert!(Command::new("mkfifo").arg(part.join("uevent")).status().unwrap().success());
            }
            fs::write(folder.join("attach"), "").unwrap();
            let table = "hub port sta spd dev      sockfd local_busid\n\
                         hs  0000 006 003 00000001 000009 5-1\n\
                         hs  0001 006 002 00000002 000011 5-2\n\
                         hs  0002 004 000 00000000 000000 0-0\n\
                         ss  0008 004 000 00000000 000000 0-0\n";
            fs::write(folder.join("status"), table).unwrap();
            Self(folder)
        }
    }
    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A time and a device.
    struct Bench<D>(Ns, D);
    impl<D: UsbFunction> Board for Bench<D> {
        fn now(&self) -> Ns {
            self.0
        }
        fn run_for(&mut self, ns: Ns) -> Result<(), String> {
            self.0 += ns;
            Ok(())
        }
        fn usb(&mut self, _: &str, action: &mut dyn FnMut(&mut dyn UsbFunction)) -> bool {
            action(&mut self.1);
            true
        }
        fn serial(&mut self, _: &str, _: usize, _: &mut dyn FnMut(&mut dyn SerialPort)) -> bool {
            false
        }
    }

    #[test]
    fn a_device_goes_to_a_free_port() {
        let fake = Fake::new("plug");
        let hub = Hub::at(&fake.0).unwrap();
        let (line, _other) = UnixStream::pair().unwrap();
        // port 1 is free again, but its old device has not gone yet
        let table = fs::read_to_string(fake.0.join("status")).unwrap();
        fs::write(fake.0.join("status"), table.replace("0001 006", "0001 004")).unwrap();
        assert_eq!(hub.plug(&line, true).unwrap(), 2);
        assert_eq!(fs::read_to_string(fake.0.join("attach")).unwrap(), format!("2 {} 3 3", line.as_raw_fd()));
        fs::write(fake.0.join("status"), table).unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        let here = Hub { dev: fake.0.join("dev"), ..hub.clone() };
        std::thread::spawn(move || tell.send([here.files(1), here.files(2)]));
        let files = told.recv_timeout(Duration::from_secs(20)).expect("no file that makes its reader wait is read");
        let dev = fake.0.join("dev").canonicalize().unwrap();
        assert_eq!(files, [vec![dev.join("ttyUSB3"), dev.join("usb-005-007")], Vec::new()]);
        // with a helper that reads what comes out of the line and notes what it was told
        fs::write(fake.0.join("attach"), "").unwrap();
        let script = format!("read hello; echo \"$hello $*\" > {}", fake.0.join("said").display());
        let helper = |script: &str| Some(Helper { words: ["sh", "-c", script, "plug-in"].map(PathBuf::from).to_vec() });
        let (line, mut other) = UnixStream::pair().unwrap();
        other.write_all(b"hello\n").unwrap();
        assert_eq!(Hub { helper: helper(&script), ..hub.clone() }.plug(&line, false).unwrap(), 2);
        assert_eq!(fs::read_to_string(fake.0.join("said")).unwrap(), "hello 2 3 2\n");
        assert_eq!(fs::read_to_string(fake.0.join("attach")).unwrap(), "");
        let refused = Hub { helper: helper("echo Not authorized >&2; exit 127"), ..hub.clone() }.plug(&line, false);
        assert_eq!(refused.unwrap_err().to_string(), "Not authorized");
        let table = fs::read_to_string(fake.0.join("status")).unwrap().replace(" 004 ", " 006 ");
        fs::write(fake.0.join("status"), table).unwrap();
        assert!(hub.plug(&line, true).unwrap_err().to_string().contains("in use"));
    }

    /// The driver refuses to let the computer sleep while a device is plugged in.
    #[test]
    fn devices_leave_before_the_computer_sleeps() {
        struct Port;
        impl UsbFunction for Port {
            fn attached(&self) -> bool {
                true
            }
            fn control(&mut self, _setup: [u8; 8], _data: &[u8]) -> Control {
                Control::Done(Vec::new())
            }
            fn bulk_out(&mut self, _endpoint: u8, _data: &[u8]) -> usize {
                0
            }
            fn bulk_in(&mut self, _endpoint: u8, _limit: usize) -> Option<Vec<u8>> {
                None
            }
        }
        #[track_caller]
        fn until(cables: &mut Cables, what: impl Fn(&Cables) -> bool) {
            let end = Instant::now() + Duration::from_secs(10);
            while !what(cables) {
                assert!(Instant::now() < end, "not within ten seconds");
                cables.poll(&mut Bench(0, Port));
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let fake = Fake::new("sleep");
        let file = |name: &str| fake.0.join(name);
        let (table, signal) = (fs::read_to_string(file("status")).unwrap(), file("asleep"));
        let hub = Hub::at(&fake.0).unwrap();
        let mut cables = Cables::with(hub.clone(), &mut Bench(0, Port), ["U1"], Sleep::when(&signal));
        // it is on port 2, and the kernel has the other end of the line
        let mut plugged = connect(&hub, false).unwrap();
        let (line, _kernel) = UnixStream::pair().unwrap();
        line.set_nonblocking(true).unwrap();
        plugged.device = Device::new(Wire(Arc::new(line)));
        cables.cables[0].plugged = Some(plugged);
        fs::write(file("status"), table.replace("0002 004", "0002 006")).unwrap();
        cables.poll(&mut Bench(0, Port));
        assert!(cables.cables[0].plugged.is_some() && cables.sleep.is_held());

        fs::write(&signal, "").unwrap();
        until(&mut cables, |cables| cables.cables[0].plugged.is_none());
        cables.poll(&mut Bench(0, Port));
        assert!(cables.sleep.is_held(), "the kernel has not seen it leave yet");
        fs::write(file("status"), &table).unwrap();
        fs::write(file("attach"), "").unwrap();
        cables.poll(&mut Bench(0, Port));
        assert!(!cables.sleep.is_held());
        assert_eq!(fs::read_to_string(file("attach")).unwrap(), "", "it stays out while the computer sleeps");
        fs::remove_file(&signal).unwrap();
        until(&mut cables, |_| !fs::read_to_string(file("attach")).unwrap().is_empty());
        assert!(cables.sleep.is_held(), "for the next time");
    }

    /// Nobody has asked for it, and it could type.
    #[test]
    fn what_acts_by_itself_waits_until_somebody_asks_for_it() {
        /// Whether its pull-up is on, and the class of the interface in each of its configurations.
        struct Kind(bool, Vec<u8>);
        impl UsbFunction for Kind {
            fn attached(&self) -> bool {
                self.0
            }
            fn control(&mut self, setup: [u8; 8], _data: &[u8]) -> Control {
                let length = usize::from(u16::from_le_bytes([setup[6], setup[7]]));
                let mut device = [0; 18];
                device[17] = self.1.len() as u8;
                match (setup[3], self.1.get(usize::from(setup[2]))) {
                    (1, _) => Control::Done(device.to_vec()),
                    (2, Some(class)) => {
                        let all = [9, 2, 18, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 0, *class, 0, 0, 0];
                        Control::Done(all[..length.min(all.len())].to_vec())
                    }
                    _ => Control::Stall,
                }
            }
            fn bulk_out(&mut self, _endpoint: u8, _data: &[u8]) -> usize {
                0
            }
            fn bulk_in(&mut self, _endpoint: u8, _limit: usize) -> Option<Vec<u8>> {
                None
            }
        }
        let fake = Fake::new("quiet");
        let attached = || fs::read_to_string(fake.0.join("attach")).unwrap();
        let mut bench = Bench(0, Kind(true, vec![8]));
        let mut cables = Cables::new(Hub::at(&fake.0).unwrap(), &mut bench, ["U1"]).only_quiet();
        let look = |cables: &mut Cables, bench: &mut Bench<Kind>| (0..9).for_each(|_| _ = cables.poll(bench));
        look(&mut cables, &mut bench);
        assert_eq!((attached().as_str(), cables.kept_out().collect::<Vec<_>>()), ("", vec![("U1", Acts::Disk)]));
        assert!(cables.take_change() && !cables.take_change());
        // the disk has got its program, and comes back as a serial port
        bench.1 = Kind(false, vec![0xFF, 2]);
        look(&mut cables, &mut bench);
        assert!(cables.take_change() && cables.kept_out().next().is_none());
        bench.1.0 = true;
        look(&mut cables, &mut bench);
        assert!(!attached().is_empty(), "it was given to the kernel, of which there is none here");

        fs::write(fake.0.join("attach"), "").unwrap();
        let mut bench = Bench(0, Kind(true, vec![0xFF, 0xFF, 3]));
        let mut cables = Cables::new(Hub::at(&fake.0).unwrap(), &mut bench, ["U1"]).only_quiet();
        look(&mut cables, &mut bench);
        assert_eq!((attached().as_str(), cables.connections()[0].acts), ("", Some(Acts::Input)));
        cables.let_all_in();
        look(&mut cables, &mut bench);
        assert!(!attached().is_empty() && cables.take_change());

        // the kernel has a serial port, and after a reset asks once more what it is
        let (ours, mut kernel) = UnixStream::pair().unwrap();
        ours.set_nonblocking(true).unwrap();
        kernel.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut device = Device::new(Wire(Arc::new(ours)));
        device.keep_quiet(true);
        let mut question = [0; 48];
        for (at, value) in [(0, 1_u32), (4, 1), (12, 1), (24, 255), (32, u32::MAX)] {
            question[at..at + 4].copy_from_slice(&value.to_be_bytes());
        }
        question[40..].copy_from_slice(&configuration(0, [255, 0]));
        kernel.write_all(&question).unwrap();
        device.poll(&mut Kind(true, vec![0xFF]), 0).unwrap();
        kernel.read_exact(&mut [0; 48 + 18]).unwrap();
        kernel.write_all(&question).unwrap();
        assert!(device.poll(&mut Kind(true, vec![8]), 0).is_err());
        assert_eq!(device.acts(), Some(Acts::Disk));
        drop(device);
        assert_eq!(kernel.read(&mut [0; 48]).unwrap(), 0, "it ends without a word about the disk");
    }

    /// The kernel would wait for it for more than a minute, and look after no other device.
    #[test]
    fn a_device_that_never_answers_is_not_plugged_in() {
        struct Deaf;
        impl UsbFunction for Deaf {
            fn attached(&self) -> bool {
                true
            }
            fn control(&mut self, _setup: [u8; 8], _data: &[u8]) -> Control {
                Control::Later
            }
            fn bulk_out(&mut self, _endpoint: u8, _data: &[u8]) -> usize {
                0
            }
            fn bulk_in(&mut self, _endpoint: u8, _limit: usize) -> Option<Vec<u8>> {
                None
            }
        }
        let fake = Fake::new("deaf");
        let mut bench = Bench(0, Deaf);
        let mut cables = Cables::new(Hub::at(&fake.0).unwrap(), &mut bench, ["U1"]);
        for second in 0..3 {
            cables.poll(&mut bench);
            let connection = cables.connections().remove(0);
            assert_eq!((connection.plugged, connection.trouble.is_some()), (false, second == 2));
            bench.0 += 1_000_000_000;
        }
        assert_eq!(fs::read_to_string(fake.0.join("attach")).unwrap(), "");
    }

    #[test]
    fn what_is_missing_is_said() {
        let error = Hub::at(Path::new("/nowhere/vhci")).unwrap_err();
        assert!(error.contains("not loaded") && error.contains("boardsim setup usb"), "{error}");
        let steps = setup("staff");
        let all: String = steps.steps.iter().map(|(_, command)| command.as_str()).collect::<Vec<&str>>().join("\n");
        // everything that is made is unmade
        for file in ["/etc/modules-load.d/boardsim.conf", "/etc/udev/rules.d/70-boardsim.rules"] {
            assert!(all.contains(file) && steps.undo.contains(file), "{file}");
        }
        assert!(all.contains("GROUP=\"staff\"") && all.contains("chgrp staff"));
    }
}
