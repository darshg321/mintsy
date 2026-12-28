//! Starts a program that sees some files replaced by others, and some of whose system calls come to us.
use crate::check;
use crate::trap::{self, Listener};
use std::ffi::{CStr, CString};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::ptr;

/// What the program will find changed. It needs no rights: the program gets a user and a mount namespace of its own.
#[derive(Debug)]
pub struct Jail {
    mounts: Vec<Mount>,
    filter: Vec<libc::sock_filter>,
    user: CString,
    group: CString,
}

#[derive(Debug)]
enum Mount {
    /// What to put, and in place of what.
    Bind(CString, CString),
    Terminals(CString),
}

/// Steps of the way in, for the message when one fails.
const STEPS: [&str; 4] = [
    "Linux does not let this user have a namespace of its own (kernel.unprivileged_userns_clone, \
     kernel.apparmor_restrict_unprivileged_userns, or a container)",
    // Ubuntu gives everybody a namespace, but without any rights in it
    "AppArmor allows a namespace of their own only to programs that it knows (kernel.apparmor_restrict_unprivileged_userns); the .deb \
     of BoardSim makes it known. Without that, `usb connect` lets a program that is started as usual find the board",
    "cannot put the simulated devices in place of the real ones",
    "cannot watch the system calls of the program",
];

impl Jail {
    /// Sleeping, `ioctl`s of the group `group` (second lowest byte of the request) and `requests` come to the listener.
    pub fn new(group: u8, requests: &[u32]) -> Self {
        // SAFETY: always succeeds and touches no memory.
        let user = unsafe { libc::getuid() };
        // SAFETY: the same.
        let owner = unsafe { libc::getgid() };
        let map = |id: u32| CString::new(format!("{id} {id} 1")).unwrap_or_default();
        Self { mounts: Vec::new(), filter: trap::filter(group, requests), user: map(user), group: map(owner) }
    }
    /// The program finds `source` where `target` is, with everything that is mounted below it. Later ones see what
    /// earlier ones did.
    pub fn replace(&mut self, target: &Path, source: &Path) -> io::Result<()> {
        self.mounts.push(Mount::Bind(name(source)?, name(target)?));
        Ok(())
    }
    /// A `/dev/pts` of its own in this folder, empty, for programs that make terminals themselves.
    pub fn add_terminals(&mut self, target: &Path) -> io::Result<()> {
        self.mounts.push(Mount::Terminals(name(target)?));
        Ok(())
    }

    /// Starts it. It ends with the thread that calls this.
    pub fn start(self, mut command: Command) -> Result<(Child, Listener), String> {
        let (mut ours, theirs) = UnixStream::pair().map_err(|error| error.to_string())?;
        let socket = theirs.as_raw_fd();
        // SAFETY: `enter` makes system calls only, on memory that was set up before the fork.
        unsafe { command.pre_exec(move || self.enter(socket)) };
        let child = command.spawn();
        drop(theirs);
        match child {
            Ok(child) => {
                let listener = receive_descriptor(&ours).map_err(|error| error.to_string())?;
                Ok((child, Listener(listener)))
            }
            Err(error) => {
                let mut step = [0];
                let name = command.get_program().display();
                match ours.read_exact(&mut step).ok().and_then(|()| STEPS.get(usize::from(step[0]))) {
                    Some(step) => Err(format!("{step}: {error}")),
                    None => Err(format!("cannot start {name}: {error}")),
                }
            }
        }
    }

    /// In the new process, before the program.
    fn enter(&self, socket: RawFd) -> io::Result<()> {
        let mut step = 0;
        let result = self.steps(socket, &mut step);
        if result.is_err() {
            // SAFETY: one byte, valid for reading.
            unsafe { libc::write(socket, (&raw const step).cast(), 1) };
        }
        result
    }
    fn steps(&self, socket: RawFd, step: &mut u8) -> io::Result<()> {
        // SAFETY: this process has one thread, and takes nothing away from others.
        check(unsafe { libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) })?;
        *step = 1;
        write(c"/proc/self/setgroups", c"deny")?;
        write(c"/proc/self/uid_map", &self.user)?;
        write(c"/proc/self/gid_map", &self.group)?;
        *step = 2;
        // what is mounted here stays here
        mount(c"none", c"/", c"", libc::MS_REC | libc::MS_PRIVATE)?;
        for one in &self.mounts {
            match one {
                Mount::Bind(source, target) => mount(source, target, c"", libc::MS_REC | libc::MS_BIND)?,
                Mount::Terminals(target) => mount(c"devpts", target, c"devpts", libc::MS_NOSUID | libc::MS_NOEXEC)?,
            }
        }
        *step = 3;
        // SAFETY: takes numbers only.
        check(unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) })?;
        // SAFETY: takes numbers only. Without it a filter needs rights that this process loses with `exec`.
        check(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) })?;
        let listener = trap::install(&self.filter)?;
        send_descriptor(socket, listener)?;
        // SAFETY: the descriptor is ours, and is not used again.
        check(unsafe { libc::close(listener) })?;
        Ok(())
    }
}

fn write(path: &CStr, text: &CStr) -> io::Result<()> {
    // SAFETY: `path` ends with a zero.
    let file = check(unsafe { libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) })?;
    let text = text.to_bytes();
    // SAFETY: as many bytes as `text` has.
    let written = unsafe { libc::write(file, text.as_ptr().cast(), text.len()) };
    check(written as libc::c_int)?;
    // SAFETY: the descriptor is ours, and is not used again.
    check(unsafe { libc::close(file) })?;
    Ok(())
}
/// The options are for `devpts`; other mounts here ignore them.
fn mount(source: &CStr, target: &CStr, kind: &CStr, flags: libc::c_ulong) -> io::Result<()> {
    let options = c"newinstance,ptmxmode=0666,mode=0620";
    // SAFETY: four strings that end with a zero.
    check(unsafe { libc::mount(source.as_ptr(), target.as_ptr(), kind.as_ptr(), flags, options.as_ptr().cast()) })?;
    Ok(())
}
fn name(path: &Path) -> io::Result<CString> {
    Ok(CString::new(path.as_os_str().as_bytes())?)
}

/// Room for a control message with one descriptor, aligned as its header must be.
#[repr(C)]
union Control {
    header: libc::cmsghdr,
    bytes: [u8; 64],
}
/// One byte of data, without which the descriptor would not travel, and the control message.
fn message(data: &mut libc::iovec, control: &mut Control) -> libc::msghdr {
    // SAFETY: a struct of integers and pointers, for which zeros are values.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    (message.msg_iov, message.msg_iovlen) = (data, 1);
    message.msg_control = ptr::from_mut(control).cast();
    message.msg_controllen = descriptor_space() as _;
    message
}
/// Size of the control message.
fn descriptor_space() -> u32 {
    // SAFETY: plain arithmetic.
    unsafe { libc::CMSG_SPACE(size_of::<RawFd>() as u32) }
}

fn send_descriptor(socket: RawFd, descriptor: RawFd) -> io::Result<()> {
    let mut byte = u8::MAX;
    let mut data = libc::iovec { iov_base: (&raw mut byte).cast(), iov_len: 1 };
    let mut control = Control { bytes: [0; 64] };
    let message = message(&mut data, &mut control);
    // SAFETY: plain arithmetic.
    let length = unsafe { libc::CMSG_LEN(size_of::<RawFd>() as u32) };
    let header = libc::cmsghdr { cmsg_len: length as _, cmsg_level: libc::SOL_SOCKET, cmsg_type: libc::SCM_RIGHTS };
    // SAFETY: `message` has a control buffer that is long enough for a header.
    let first = unsafe { libc::CMSG_FIRSTHDR(&raw const message) };
    // SAFETY: the buffer has room for a header, and is aligned like one.
    unsafe { first.write(header) };
    // SAFETY: the header is in that buffer, and its data follows it.
    let place = unsafe { libc::CMSG_DATA(first) };
    // SAFETY: the buffer has room for a descriptor there; nothing is said about its alignment.
    unsafe { place.cast::<RawFd>().write_unaligned(descriptor) };
    // SAFETY: `message` points to `data` and `control`, which live until the end of this function.
    let sent = unsafe { libc::sendmsg(socket, &raw const message, 0) };
    check(sent as libc::c_int).map(drop)
}

fn receive_descriptor(socket: &UnixStream) -> io::Result<OwnedFd> {
    let mut byte = 0_u8;
    let mut data = libc::iovec { iov_base: (&raw mut byte).cast(), iov_len: 1 };
    let mut control = Control { bytes: [0; 64] };
    let mut message = message(&mut data, &mut control);
    // SAFETY: `message` points to `data` and `control`, which live until the end of this function.
    let count = unsafe { libc::recvmsg(socket.as_raw_fd(), &raw mut message, libc::MSG_CMSG_CLOEXEC) };
    check(count as libc::c_int)?;
    // SAFETY: the kernel has filled the message in.
    let first = unsafe { libc::CMSG_FIRSTHDR(&raw const message) };
    // SAFETY: null, or a header that the kernel has written.
    let Some(header) = (unsafe { first.as_ref() }) else { return Err(io::ErrorKind::InvalidData.into()) };
    if (header.cmsg_level, header.cmsg_type) != (libc::SOL_SOCKET, libc::SCM_RIGHTS) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // SAFETY: the data follows the header.
    let place = unsafe { libc::CMSG_DATA(first) };
    // SAFETY: a message of this kind holds at least one descriptor.
    let descriptor = unsafe { place.cast::<RawFd>().read_unaligned() };
    // SAFETY: the kernel has just made it for us.
    Ok(unsafe { OwnedFd::from_raw_fd(descriptor) })
}
