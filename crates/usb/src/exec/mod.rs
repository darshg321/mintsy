//! Runs a real program with the simulated board plugged in: `boardsim exec`.
//!
//! The program is not changed and needs no library of ours. It gets a `/dev` and a `/sys` of its own in which the only
//! USB devices and serial ports are the simulated ones (`files`), and the kernel hands us those of its system calls that
//! a file cannot answer (`linux::trap`): the requests of libusb (`usbfs`), modem lines and speeds of serial ports
//! (`tty`), and sleeping, which lasts until that much time has passed on the board. Real devices do not exist for it.
mod caller;
mod files;
mod tty;
mod usbfs;

use crate::pace::{AHEAD, BEHIND, Pace};
use crate::{Board, Computer, FRAME};
use board::{Ns, SerialPort};
use caller::{Caller, long};
use files::Files;
use linux::error::{EFAULT, EIO};
use linux::{Answer, Call, Gate, Interrupts, Jail, Listener, Terminal, Watch};
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::process::{Child, Command, ExitStatus};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};
use tty::Tty;
use usbfs::{Context, Handle};

/// Serial ports that can appear in the course of a run. One is used up when its device goes while a program has it open.
const TERMINALS: usize = 32;
/// How long the board runs at a time while no program uses a device.
const QUIET: Ns = 1_000_000;
/// A read that found nothing for this long is one that listens. It is no reason to hurry.
const LISTENING: Ns = 50_000_000;
/// What is still in the buffers when the program ends has this long to go out.
const FAREWELL: Ns = 1_000_000_000;

#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// Board time before the program starts, for the firmware to boot.
    pub after: Ns,
    /// Never faster than the real board. Else sleeping and waiting for USB take as long as the simulation needs.
    pub real_time: bool,
}

/// Runs a program on this computer with the board plugged in, until it ends. `references` are the parts to look at for
/// USB devices and serial ports, `tell` gets what a user wants to know before the program starts.
pub fn run<'a>(
    board: &mut dyn Board,
    references: impl IntoIterator<Item = &'a str>,
    command: Command,
    options: Options,
    tell: impl FnOnce(&Computer),
) -> Result<ExitStatus, String> {
    let mut computer = Computer::new(board, references);
    let end = board.now() + options.after;
    while board.now() < end || computer.is_busy() {
        // a board that does nothing any more still has USB devices
        let _ = board.run_for(FRAME);
        computer.poll(board);
    }
    tell(&computer);
    let mut guest = Guest::start(computer, command, board.now())?;
    let _interrupts = Interrupts::ignore();
    loop {
        if let Some(status) = guest.step(board, Ns::MAX, options.real_time)? {
            return Ok(status);
        }
    }
}

/// A call, and for how long a program wants to sleep if that is what it asks for.
type Request = (Call, Option<Sleep>);

#[derive(Debug, Clone, Copy)]
struct Sleep {
    time: Ns,
    /// For one that says until when, by a clock on the wall: when `time` was left.
    left_at: Option<Instant>,
}

/// Calls arrive on a thread of their own, because nothing else can wait for them.
fn listen(listener: &Arc<Listener>) -> Result<Receiver<Request>, String> {
    let (sender, calls) = mpsc::channel();
    let listener = listener.clone();
    let body = move || {
        while let Some(call) = listener.receive() {
            // at once: the program may say until when, and the clock on the wall goes on while the board is simulated
            let sleep = sleep_time(&call);
            if sender.send((call, sleep)).is_err() {
                return;
            }
        }
    };
    std::thread::Builder::new().name("calls".into()).spawn(body).map_err(|error| error.to_string())?;
    Ok(calls)
}

/// The file of a device that is plugged in.
struct Node {
    /// Number in `Computer`.
    device: usize,
    address: u8,
    /// Identity: file system and number.
    file: (u64, u64),
}

/// The devices as the program finds them.
struct Desk {
    computer: Computer,
    files: Files,
    watch: Watch,
    nodes: Vec<Node>,
    handles: Vec<Handle>,
    ttys: Vec<Tty>,
    /// Address of the last device on the bus.
    address: u8,
    /// Number of the last transfer.
    next: u64,
    /// `Computer::changes` that the files show.
    seen: Option<u64>,
}

impl Desk {
    /// Makes the files match what is plugged in.
    fn show(&mut self) -> std::io::Result<()> {
        if self.seen == Some(self.computer.changes()) {
            return Ok(());
        }
        self.seen = Some(self.computer.changes());
        let Self { computer, files, nodes, handles, ttys, .. } = self;
        // first the files: a program that notices the end of a port finds everything gone
        nodes.retain(|node| {
            let here = computer.devices().any(|(number, ..)| number == node.device);
            if !here {
                files.remove_device(node.address);
                handles.iter_mut().filter(|handle| handle.device == node.device).for_each(Handle::unplug);
            }
            here
        });
        let is_ready = |port: usize| computer.ports().get(port).is_some_and(|port| port.ready);
        ttys.retain_mut(|tty| {
            let Some(port) = tty.port.filter(|port| !is_ready(*port)) else { return true };
            // a program that has it open must notice; the terminal hangs up when it is dropped
            let again = tty.opened == 0;
            files.remove_port(&tty.name, &tty.terminal.path, again);
            tty.port = (!again).then_some(port);
            again
        });
        for (device, _, description) in computer.devices() {
            if !nodes.iter().any(|node| node.device == device) {
                // addresses go up to 127 and start again
                self.address = if self.address == 127 { 2 } else { self.address + 1 };
                files.add_device(self.address, description)?;
                let file = files.node(self.address).metadata()?;
                nodes.push(Node { device, address: self.address, file: (file.dev(), file.ino()) });
            }
        }
        for (index, port) in computer.ports().iter().enumerate() {
            if !port.ready || ttys.iter().any(|tty| tty.port == Some(index)) {
                continue;
            }
            let Some(tty) = ttys.iter_mut().find(|tty| tty.port.is_none()) else { break };
            let owner = computer.devices().find(|(_, part, _)| *part == port.part).and_then(|(number, _, device)| {
                let node = nodes.iter().find(|node| node.device == number)?;
                Some((node.address, device.active, computer.interface_of(number, port.index)?))
            });
            port.path.trim_start_matches("/dev/").clone_into(&mut tty.name);
            files.add_port(&tty.name, &tty.terminal.path, owner)?;
            tty.port = Some(index);
        }
        Ok(())
    }

    /// Notes which files programs have opened and closed.
    fn look(&mut self) {
        let Self { computer, watch, handles, ttys, .. } = self;
        watch.read(|seen| {
            let Some(tty) = ttys.iter_mut().find(|tty| tty.watched == seen.file) else { return };
            match tty.port.and_then(|port| computer.port(port)) {
                Some(port) if seen.opened => tty.open(port),
                _ => tty.close(),
            }
        });
        handles.retain_mut(|handle| {
            let closed = handle.is_closed();
            if closed {
                handle.close(computer);
            }
            !closed
        });
    }

    /// `None` when the answer has to wait.
    fn answer(&mut self, call: &Call, now: Ns, listener: &Listener) -> Option<Answer> {
        // the file it is about, which tells what the numbers mean
        let Some(file) = Caller(call.thread).file(call.args[0]) else { return Some(Answer::Proceed) };
        let identity = (file.dev(), file.ino());
        if let Some(node) = self.nodes.iter().find(|node| node.file == identity) {
            if let Some(answer) = usbfs::answer_address(call, node.address) {
                return Some(answer);
            }
            if self.hand_over(call, call.args[0], listener).is_err() {
                return Some(Answer::Error(EIO));
            }
            let last = self.handles.len() - 1;
            return self.ask(last, call, now);
        }
        if let Some(at) = self.handles.iter().position(|handle| handle.file == identity) {
            return self.ask(at, call, now);
        }
        match self.ttys.iter_mut().find(|tty| tty.terminal.device == file.rdev()) {
            Some(tty) => tty.answer(call, self.computer.port(tty.port?)?, now),
            None => Some(Answer::Proceed),
        }
    }
    /// If this is the file of a device, the program gets one of its own in its place, which it can wait for. What lies in `/dev` are only
    /// the descriptors, to be read before that; the kernel says "always ready" about it, or refuses to watch it at all.
    fn hand_over(&mut self, call: &Call, number: u64, listener: &Listener) -> std::io::Result<()> {
        let Some(file) = Caller(call.thread).file(number) else { return Ok(()) };
        let identity = (file.dev(), file.ino());
        let Some(node) = self.nodes.iter().find(|node| node.file == identity) else { return Ok(()) };
        let (gate, theirs) = Gate::new()?;
        let file = std::fs::File::from(theirs);
        let identity = file.metadata()?;
        listener.replace_file(call.id, number as u32, file.as_fd())?;
        self.handles.push(Handle::new(node.device, node.address, (identity.dev(), identity.ino()), gate));
        Ok(())
    }
    fn ask(&mut self, at: usize, call: &Call, now: Ns) -> Option<Answer> {
        let device = self.handles[at].device;
        let others = self.handles.iter().enumerate().filter(|(index, handle)| *index != at && handle.device == device);
        let taken = others.flat_map(|(_, handle)| handle.claims.iter().copied()).collect();
        self.handles[at].answer(call, &mut Context { computer: &mut self.computer, now, taken, next: &mut self.next })
    }

    /// Lets the drivers and the programs have what came, and the board what they sent.
    /// Moves data between the programs and the board. True when a program got something.
    fn exchange(&mut self, board: &mut dyn Board) -> bool {
        let mut gave = false;
        for tty in &mut self.ttys {
            if let Some(port) = tty.port.and_then(|port| self.computer.port(port)) {
                gave |= tty.exchange(port);
            }
        }
        self.computer.poll(board);
        for (id, ending) in self.computer.take_finished() {
            // nobody waits any more for the transfers of a program that is gone
            gave |= self.handles.iter_mut().any(|handle| handle.finish(id, &ending));
        }
        gave
    }
}

/// A program does not outlive its board.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // nothing happens to one that has ended by itself
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A program on this computer that has the board plugged in. Whoever has the board calls `step` until the program has ended.
pub struct Guest {
    desk: Desk,
    listener: Arc<Listener>,
    calls: Receiver<Request>,
    /// Calls that have no answer yet, and since when.
    waiting: Vec<(Call, Wait)>,
    /// When the program last got something from the board, by the clock on the wall and by that of the board.
    met: (Instant, Ns),
    child: Running,
    pace: Pace,
    /// How it ended, and until when what it wrote last may still go out.
    ended: Option<(ExitStatus, Ns)>,
}

#[derive(Clone, Copy)]
enum Wait {
    /// For the board to get there.
    Until(Ns),
    /// For a device.
    Since(Ns),
}

impl Guest {
    /// `computer` has the devices that the program will find.
    pub fn start(mut computer: Computer, mut command: Command, now: Ns) -> Result<Self, String> {
        for index in 0..computer.ports().len() {
            if let Some(port) = computer.port(index) {
                port.open = false; // from now on the program opens them
                SerialPort::take(port);
            }
        }
        let trouble = |what: &str, error: &std::io::Error| format!("cannot make the files for the program ({what}): {error}");
        let files = Files::new().map_err(|error| trouble("folder", &error))?;
        let watch = Watch::new().map_err(|error| trouble("inotify", &error))?;
        let new_tty = |_| {
            let terminal = Terminal::new()?;
            files.add_spare(&terminal)?;
            let watched = watch.add(&terminal.path)?;
            Ok(Tty::new(terminal, watched))
        };
        let ttys: std::io::Result<Vec<Tty>> = (0..TERMINALS).map(new_tty).collect();
        let ttys = ttys.map_err(|error| trouble("terminals", &error))?;
        let (nodes, handles) = (Vec::new(), Vec::new());
        let mut desk = Desk { computer, files, watch, nodes, handles, ttys, address: 1, next: 0, seen: None };
        desk.show().map_err(|error| trouble("devices", &error))?;
        let mut jail = Jail::new(usbfs::GROUP, &tty::REQUESTS);
        let ports = desk.ttys.iter().map(|tty| (tty.port.map(|_| tty.name.as_str()), &tty.terminal));
        desk.files.furnish(&mut jail, ports).map_err(|error| trouble("names", &error))?;
        // libudev trusts only the real thing without this
        command.env("SYSTEMD_DEVICE_VERIFY_SYSFS", "0");
        let (child, listener) = jail.start(command)?;
        let listener = Arc::new(listener);
        let calls = listen(&listener)?;
        Ok(Self {
            desk,
            listener,
            calls,
            waiting: Vec::new(),
            met: (Instant::now(), now),
            child: Running(child),
            pace: Pace::new(now),
            ended: None,
        })
    }

    /// Serves the program and lets the board run for a moment, `most` nanoseconds at most, or waits a moment while the board
    /// is ahead of the clock on the wall. `real_time`: that is so also when the program only waits. Returns how it ended.
    pub fn step(&mut self, board: &mut dyn Board, most: Ns, real_time: bool) -> Result<Option<ExitStatus>, String> {
        while let Ok(call) = self.calls.try_recv() {
            self.take(call, board.now());
        }
        self.desk.look();
        let gave = self.desk.exchange(board);
        let now = board.now();
        if gave {
            self.met = (Instant::now(), now);
        }
        if let Some((status, end)) = self.ended {
            // the program is gone; what it wrote last still goes out
            if !self.is_sending() || now >= end {
                return Ok(Some(status));
            }
            let _ = board.run_for(FRAME.min(most));
            return Ok(None);
        }
        self.desk.show().map_err(|error| format!("cannot show a new device to the program: {error}"))?;
        self.answer_waiting(now);
        if let Some(status) = self.child.0.try_wait().map_err(|error| error.to_string())? {
            self.ended = Some((status, now + FAREWELL));
            return Ok(None);
        }
        let hurry = !real_time && self.hurries(now);
        if let Some(time) = self.pace.ahead(now, hurry) {
            match self.calls.recv_timeout(time.min(AHEAD)) {
                Ok(call) => self.take(call, now),
                // no program is left that could call; the child ends any moment
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(time.min(AHEAD)),
                Err(RecvTimeoutError::Timeout) => {}
            }
            return Ok(None);
        }
        // a board on which no processor can go on still has power, and its USB chips work
        let _ = board.run_for(if self.is_quiet() { QUIET } else { FRAME }.min(most));
        Ok(None)
    }
    pub fn process(&self) -> u32 {
        self.child.0.id()
    }
    pub fn computer(&self) -> &Computer {
        &self.desk.computer
    }
    /// Gives the devices back. A program that still runs is ended.
    pub fn leave(self) -> Computer {
        drop(self.child);
        let Desk { mut computer, handles, .. } = self.desk;
        for mut handle in handles {
            handle.close(&mut computer);
        }
        for index in 0..computer.ports().len() {
            if let Some(port) = computer.port(index) {
                port.open = false;
            }
        }
        computer
    }

    fn is_sending(&self) -> bool {
        self.desk.computer.ports().iter().any(|port| port.open && !port.to_board.is_empty())
    }
    /// Nobody uses a device.
    fn is_quiet(&self) -> bool {
        self.waiting.is_empty() && self.desk.handles.is_empty() && self.desk.ttys.iter().all(|tty| tty.opened == 0)
    }
    /// The program can do nothing but wait for the board, so there is no reason to go slow.
    fn hurries(&self, now: Ns) -> bool {
        let young = |since: Ns| now < since + LISTENING;
        let is_young = |(_, wait): &(Call, Wait)| match wait {
            Wait::Until(_) => true,
            Wait::Since(since) => young(*since),
        };
        self.waiting.iter().any(is_young) || self.desk.handles.iter().any(|handle| handle.waits_since().is_some_and(young))
    }

    /// A new call.
    fn take(&mut self, (call, sleep): Request, now: Ns) {
        self.desk.look(); // a file is opened before it is used
        let wait = if call.number == linux::call::IOCTL {
            match self.desk.answer(&call, now, &self.listener) {
                Some(answer) => {
                    self.met = (Instant::now(), now);
                    return self.listener.answer(call.id, answer);
                }
                None => Wait::Since(now),
            }
        } else if call.number == linux::call::EPOLL_CTL {
            // tokio, libuv and nusb wait like this, and register a device before they ask it anything
            let done = self.desk.hand_over(&call, call.args[2], &self.listener);
            return self.listener.answer(call.id, done.map_or(Answer::Error(EIO), |()| Answer::Proceed));
        } else {
            match sleep {
                Some(Sleep { time, left_at }) => {
                    let lost = left_at.map_or(0, |left_at| lost(self.met, left_at, now));
                    Wait::Until(now.saturating_add(time).saturating_add(lost))
                }
                None => return self.listener.answer(call.id, Answer::Error(EFAULT)),
            }
        };
        self.waiting.push((call, wait));
    }
    fn answer_waiting(&mut self, now: Ns) {
        let Self { desk, listener, met, .. } = self;
        self.waiting.retain(|(call, wait)| {
            let answer = match wait {
                Wait::Until(time) => (now >= *time).then_some(Answer::Value(0)),
                Wait::Since(_) => match desk.answer(call, now, listener) {
                    // the device went away under it, and with it the file we knew
                    Some(Answer::Proceed) if !desk.knows(call) => Some(Answer::Error(EIO)),
                    answer => answer,
                },
            };
            if let Some(answer) = answer {
                *met = (Instant::now(), now);
                listener.answer(call.id, answer);
            }
            answer.is_none()
        });
    }
}

impl Desk {
    fn knows(&self, call: &Call) -> bool {
        let file = Caller(call.thread).file(call.args[0]);
        file.is_some_and(|file| self.ttys.iter().any(|tty| tty.terminal.device == file.rdev()))
    }
}

/// What a program that sleeps until some time misses of its sleep. It worked that time out by the clock on the wall, before the
/// call got here, and on a busy computer the board did not run as long as that took. More than the board would make up for is let go.
fn lost(met: (Instant, Ns), left_at: Instant, now: Ns) -> Ns {
    let wall = left_at.saturating_duration_since(met.0);
    let board = Duration::from_nanos(now.saturating_sub(met.1));
    wall.saturating_sub(board).min(BEHIND).as_nanos() as Ns
}

/// How long a program wants to sleep: `nanosleep(time, rest)` or `clock_nanosleep(clock, flags, time, rest)`.
fn sleep_time(call: &Call) -> Option<Sleep> {
    if matches!(call.number, linux::call::IOCTL | linux::call::EPOLL_CTL) {
        return None;
    }
    const ABSOLUTE: u64 = 1;
    let of_a_clock = call.number == linux::call::CLOCK_NANOSLEEP;
    let time = Caller(call.thread).read(call.args[if of_a_clock { 2 } else { 0 }], 16)?;
    let time = long(&time, 0).saturating_mul(1_000_000_000).saturating_add(long(&time, 8));
    if of_a_clock && call.args[1] & ABSOLUTE != 0 {
        let time = time.saturating_sub(linux::clock(call.args[0] as i32)?);
        return Some(Sleep { time, left_at: Some(Instant::now()) });
    }
    Some(Sleep { time, left_at: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sleep_until_some_time_is_not_shorter_on_a_busy_computer() {
        let start = Instant::now();
        let after = |ms: u64| start + Duration::from_millis(ms);
        // the board kept up with the wall, or was further on
        assert_eq!(lost((start, 5_000_000), after(3), 8_000_000), 0);
        assert_eq!(lost((start, 5_000_000), after(3), 9_000_000), 0);
        // it ran only 1 ms of the 3 ms
        assert_eq!(lost((start, 5_000_000), after(3), 6_000_000), 2_000_000);
        // the program computed for a second
        assert_eq!(lost((start, 5_000_000), after(1_000), 6_000_000), 20_000_000);
    }
}
