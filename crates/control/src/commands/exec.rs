//! A real program on this computer, with a simulated board plugged in: a flasher, a terminal program, a test script.
use super::look::{brief_state, listed, plan};
use super::serial::PATIENCE;
use super::{Answer, Wait};
use crate::args::Args;
use crate::guest::{OUTPUT, Program, catch, code};
use crate::session::seconds;
use crate::world::World;
use board::Ns;
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom};
use std::process::{Command, ExitStatus, Stdio};
use usb::Computer;
use usb::exec::Options;

type Result<T = Value> = std::result::Result<T, String>;

fn launch(
    args: &Args,
    redirect: impl FnOnce(&mut Command) -> Result<()>,
    tell: impl FnOnce(&Computer),
) -> Result<(World, ExitStatus)> {
    let mut world = World::unloaded(plan(args))?;
    if !args.flag("blank") {
        usb::load_programs(&mut world.machine);
    }
    let mut words = args.texts("program").into_iter();
    let mut command = Command::new(words.next().ok_or("which program?")?);
    command.args(words);
    redirect(&mut command)?;
    let options = Options { after: args.nanoseconds("after")?.unwrap_or(1_000_000_000), real_time: args.flag("real_time") };
    let references: Vec<String> = world.loaded.spec.parts.iter().map(|part| part.reference.clone()).collect();
    let status = usb::exec::run(&mut world.machine, references.iter().map(String::as_str), command, options, tell)?;
    Ok((world, status))
}

/// Nobody watches: what the program prints is part of the result.
pub fn run(args: &Args) -> Result {
    let mut output = None;
    let redirect = |command: &mut Command| {
        output = Some(catch(command)?);
        Ok(())
    };
    let (mut world, status) = launch(args, redirect, |_| ())?;
    let mut text = Vec::new();
    if let Some(mut file) = output {
        let failed = |error: std::io::Error| format!("cannot read the output of the program: {error}");
        let length = file.metadata().map_err(failed)?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(OUTPUT))).map_err(failed)?;
        file.read_to_end(&mut text).map_err(failed)?;
    }
    let describe = world.board().describe();
    Ok(json!({
        "exit_code": code(status), "output": String::from_utf8_lossy(&text), "seconds": seconds(world.now()),
        "state": brief_state(&mut world, &describe),
        "findings": listed(&world.findings(), false),
    }))
}

/// The devices of a board that was just switched on get this long to appear.
const APPEAR: Ns = 1_000_000_000;

/// On the board of a session, which goes on meanwhile for everybody else.
pub fn on_board(world: &mut World, args: &Args) -> Result<Answer> {
    if world.has_program() {
        return Err(format!("{} is still running; `exec stop` ends it", world.program_name()));
    }
    if world.cables.is_some() {
        return Err("the board is plugged into this computer, where every program finds it: start this one as usual".into());
    }
    let (words, from) = (args.texts("program"), args.table("from").cloned());
    let background = args.flag("background");
    let after = args.nanoseconds("after")?;
    let there = move |world: &mut World| after.is_none() && !world.computer.is_busy() && !world.usb_devices().is_empty();
    let then = move |world: &mut World| {
        world.start_program(&words, from.as_ref())?;
        if background {
            return Ok(Answer::Now(told(world)));
        }
        let ended = |world: &mut World| !world.has_program();
        let tell = |world: &mut World| {
            world.program.iter_mut().for_each(Program::skip);
            Ok(Answer::Now(told(world)))
        };
        Ok(Answer::Later(Wait { until: Ns::MAX, early: Some(Box::new(ended)), then: Box::new(tell) }))
    };
    Ok(Answer::Later(Wait { until: world.now() + after.unwrap_or(APPEAR), early: Some(Box::new(there)), then: Box::new(then) }))
}

fn told(world: &mut World) -> Value {
    let mut told = world.program.as_mut().map_or_else(|| json!({}), Program::tell);
    told["time"] = json!(seconds(world.now()));
    told
}
const NONE: &str = "no program was started on this board; `exec` starts one";

pub fn read(world: &mut World, args: &Args) -> Result<Answer> {
    if world.program.is_none() {
        return Err(NONE.into());
    }
    let until = args.text("until").filter(|text| !text.is_empty()).map(str::to_owned);
    let patience = args.nanoseconds("seconds")?.or(until.as_ref().map(|_| PATIENCE));
    let Some(patience) = patience else { return Ok(Answer::Now(told(world))) };
    let text = until.clone();
    let early = move |world: &mut World| {
        let Some(program) = &world.program else { return true };
        let has = |text: &String| program.unread().windows(text.len()).any(|part| part == text.as_bytes());
        !program.is_running() || text.as_ref().is_some_and(has)
    };
    let then = move |world: &mut World| {
        let mut told = told(world);
        if let Some(until) = until {
            told["found"] = json!(told["output"].as_str().is_some_and(|text| text.contains(&until)));
        }
        Ok(Answer::Now(told))
    };
    Ok(Answer::Later(Wait { until: world.now() + patience, early: Some(Box::new(early)), then: Box::new(then) }))
}

/// How long a program gets to end by itself.
const FAREWELL: Ns = 2_000_000_000;

pub fn stop(world: &mut World, _args: &Args) -> Result<Answer> {
    let process = world.program.as_ref().ok_or(NONE)?.process();
    if let Some(process) = process {
        // as Ctrl-C in its terminal does
        let _ = Command::new("kill").args(["-INT", &process.to_string()]).stderr(Stdio::null()).status();
    }
    let ended = |world: &mut World| !world.has_program();
    let then = |world: &mut World| {
        world.end_program("it did not end by itself");
        Ok(Answer::Now(told(world)))
    };
    Ok(Answer::Later(Wait { until: world.now() + FAREWELL, early: Some(Box::new(ended)), then: Box::new(then) }))
}

/// In a terminal: the program has it for itself. Returns its exit code.
pub fn attended(args: &Args) -> Result<i32> {
    let (mut world, status) = launch(args, |_| Ok(()), tell)?;
    for finding in listed(&world.findings(), false) {
        eprintln!(
            "boardsim: {}: {}",
            finding["severity"].as_str().unwrap_or_default(),
            finding["message"].as_str().unwrap_or_default()
        );
    }
    Ok(code(status))
}

fn tell(computer: &Computer) {
    let ports = |part: &str| -> Vec<&str> {
        computer.ports().iter().filter(|port| port.ready && port.part == part).map(|port| port.path.as_str()).collect()
    };
    let mut nothing = true;
    for (_, part, device) in computer.devices() {
        nothing = false;
        eprintln!("boardsim: {part} is {:04x}:{:04x} {} {}", device.vendor, device.product, device.name, ports(part).join(" "));
    }
    for port in computer.ports().iter().filter(|port| port.ready && port.device.is_none()) {
        nothing = false;
        eprintln!("boardsim: {} is {}", port.name, port.path);
    }
    if nothing {
        eprintln!("boardsim: this computer sees no USB device and no serial port on the board");
    }
}
