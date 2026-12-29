//! The small process that holds a serial port of this computer, on a pseudo terminal. A real USB device would do as well, but
//! never one that the same process plays: see `control::hold`.
#![allow(clippy::unwrap_used)]
mod common;
use std::io::{ErrorKind, Read, Write};
use std::process::{Child, ExitStatus, Stdio};
use std::time::{Duration, Instant};

fn hold(path: &str) -> Child {
    let mut command = common::boardsim(&std::env::temp_dir(), &["hold-port", path, "9600", "0", "0"]);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    command.spawn().unwrap()
}
/// A holder that does not end keeps its port: this must not take long.
fn end(holder: &mut Child) -> ExitStatus {
    let start = Instant::now();
    loop {
        if let Some(status) = holder.try_wait().unwrap() {
            return status;
        }
        if start.elapsed() > Duration::from_secs(60) {
            holder.kill().unwrap();
            panic!("it does not end");
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}
/// Reads from our end of the terminal, which never blocks, until this has come.
fn expect(ours: &mut impl Read, wanted: &[u8]) {
    let (mut heard, mut buffer, start) = (Vec::<u8>::new(), [0; 64], Instant::now());
    while heard != wanted {
        assert!(start.elapsed() < Duration::from_secs(60), "only {heard:?} came");
        match ours.read(&mut buffer) {
            Ok(count) => heard.extend(&buffer[..count]),
            Err(error) if error.kind() == ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(1)),
            Err(error) => panic!("{error}"),
        }
    }
}

#[test]
fn it_carries_bytes_both_ways_and_ends_with_its_input() {
    let mut terminal = linux::Terminal::new().unwrap();
    let mut holder = hold(terminal.path.to_str().unwrap());
    let (mut input, mut output) = (holder.stdin.take().unwrap(), holder.stdout.take().unwrap());
    let mut greeting = [0];
    output.read_exact(&mut greeting).unwrap();
    assert_eq!(&greeting, b"+", "the port is open");

    // nothing is changed on the way: no echo, no line ends
    let data = b"\x00\x03\r\n\x11\xFFend";
    terminal.ours.write_all(data).unwrap();
    let mut heard = vec![0; data.len()];
    output.read_exact(&mut heard).unwrap();
    assert_eq!(heard, data);
    input.write_all(data).unwrap();
    expect(&mut terminal.ours, data);

    drop(input);
    assert!(end(&mut holder).success());
}

#[test]
fn it_ends_when_nobody_listens_and_says_why_it_cannot_open() {
    let mut terminal = linux::Terminal::new().unwrap();
    let mut holder = hold(terminal.path.to_str().unwrap());
    let (_input, mut output) = (holder.stdin.take().unwrap(), holder.stdout.take().unwrap());
    output.read_exact(&mut [0]).unwrap();
    // it has said what there is to say before the reader goes: no later write can tell it
    terminal.ours.write_all(b"for nobody").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert!(holder.try_wait().unwrap().is_none());
    drop(output);
    assert!(end(&mut holder).success());

    let output = hold("/dev/ttyNotThere").wait_with_output().unwrap();
    assert!(!output.status.success() && output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("/dev/ttyNotThere: No such file"));
}

/// Two readers of one port would each get a part of what comes. A flasher that is started while a terminal of boardsim has the port
/// gets it alone, also when it was there first.
#[test]
fn another_program_gets_the_port() {
    let terminal = linux::Terminal::new().unwrap();
    let path = terminal.path.to_str().unwrap();
    let refused = |mut holder: Child, flasher: u32| {
        assert!(!end(&mut holder).success());
        let mut why = String::new();
        holder.stderr.take().unwrap().read_to_string(&mut why).unwrap();
        assert!(why.contains(&format!("sleep ({flasher}) has this port open")), "{why}");
    };
    let mut holder = hold(path);
    let _input = holder.stdin.take().unwrap();
    holder.stdout.as_mut().unwrap().read_exact(&mut [0]).unwrap();
    let port = std::fs::OpenOptions::new().read(true).write(true).open(path).unwrap();
    let mut flasher = std::process::Command::new("sleep").arg("60").stdin(port).spawn().unwrap();
    assert!(!end(&mut holder).success(), "it lets go");
    refused(hold(path), flasher.id());
    flasher.kill().unwrap();
    flasher.wait().unwrap();
    let mut holder = hold(path);
    let _input = holder.stdin.take().unwrap();
    let mut greeting = [0];
    holder.stdout.as_mut().unwrap().read_exact(&mut greeting).unwrap();
    assert_eq!(&greeting, b"+", "it is free again");
    holder.kill().unwrap();
    holder.wait().unwrap();
}
