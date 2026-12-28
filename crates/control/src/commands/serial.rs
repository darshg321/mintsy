//! The computer's side: USB devices and serial ports.
use super::{Answer, Wait};
use crate::args::Args;
use crate::serial::{Terminal, USUAL_BAUD};
use crate::session::seconds;
use crate::world::World;
use board::SerialPort;
use serde_json::{Value, json};
use std::process::Command;
use usb::vhci::{Cables, Connection, Hub};

type Result<T = Answer> = std::result::Result<T, String>;

/// How long `serial read` waits for a text when nobody says it.
const PATIENCE: board::Ns = 10_000_000_000;

pub fn shown(port: &Terminal) -> Value {
    json!({ "name": port.name, "path": port.path, "ready": port.ready, "open_at_baud": port.baud, "received_bytes": port.received })
}

pub fn usb(world: &mut World, _args: &Args) -> Result {
    if let Some(cables) = &world.cables {
        return Ok(Answer::Now(connected(cables)));
    }
    let ports = world.ports();
    let device = |(_, part, device): (usize, &str, &usb::Description)| {
        let own = ports.iter().filter(|port| port.name.split(' ').next() == Some(part)).map(|port| port.path.as_str());
        let id = format!("{:04x}:{:04x}", device.vendor, device.product);
        json!({ "part": part, "id": id, "name": device.name, "serial_ports": own.collect::<Vec<_>>() })
    };
    let own = |port: &usb::Port| json!({ "part": port.part, "name": port.name, "serial_ports": [port.path] });
    let devices: Vec<Value> = world.computer.devices().map(device).chain(world.own_ports().map(own)).collect();
    Ok(Answer::Now(
        json!({ "connected_to_this_computer": false, "devices": devices, "still_starting": world.computer.is_busy() }),
    ))
}

fn connected(cables: &Cables) -> Value {
    let device = |c: Connection| json!({ "part": c.reference, "plugged_in": c.plugged, "files": c.files, "trouble": c.trouble });
    json!({ "connected_to_this_computer": true, "devices": cables.connections().into_iter().map(device).collect::<Vec<_>>() })
}

/// Time for the kernel to find the devices and to make their files.
const APPEAR: board::Ns = 3_000_000_000;

pub fn connect(world: &mut World, _args: &Args) -> Result {
    world.connect().map_err(|error| format!("{error}; `setup usb` says what it takes"))?;
    let ready = |world: &mut World| {
        let connections = world.cables.as_ref().map_or_else(Vec::new, Cables::connections);
        connections.iter().any(|c| c.plugged)
            && connections.iter().all(|c| !c.plugged || !c.files.is_empty() || c.trouble.is_some())
    };
    let then = |world: &mut World| Ok(Answer::Now(world.cables.as_ref().map_or(Value::Null, connected)));
    Ok(Answer::Later(Wait { until: world.now() + APPEAR, early: Some(Box::new(ready)), then: Box::new(then) }))
}
pub fn disconnect(world: &mut World, args: &Args) -> Result {
    world.cables = None;
    usb(world, args)
}

pub fn setup(_args: &Args) -> Result<Value> {
    let group = Command::new("id").arg("-gn").output().map_err(|error| format!("cannot ask for your group: {error}"))?;
    let setup = usb::vhci::setup(String::from_utf8_lossy(&group.stdout).trim());
    let missing = Hub::open().err();
    let steps: Vec<Value> = setup.steps.iter().map(|(why, command)| json!({ "why": why, "command": command })).collect();
    Ok(json!({ "ready": missing.is_none(), "missing": missing, "steps": steps, "undo": setup.undo.lines().collect::<Vec<_>>() }))
}

pub fn list(world: &mut World, _args: &Args) -> Result {
    Ok(Answer::Now(json!({ "serial_ports": world.ports().iter().map(shown).collect::<Vec<_>>() })))
}

/// While this computer has the USB devices, their serial ports are files like any other.
fn ours(world: &World) -> Result<()> {
    match &world.cables {
        None => Ok(()),
        Some(cables) => {
            let files: Vec<String> =
                cables.connections().iter().flat_map(|c| &c.files).map(|file| file.display().to_string()).collect();
            Err(format!("this computer has the USB devices now: use {}, or `usb disconnect` first", files.join(", ")))
        }
    }
}

fn take(world: &mut World, wanted: Option<&str>, until: Option<&str>) -> Result<Value> {
    ours(world)?;
    let port = world.terminals.find(wanted)?;
    let was_closed = !world.terminals.is_open(port);
    if was_closed {
        world.terminals.open(port, Some(USUAL_BAUD));
    }
    let text = String::from_utf8_lossy(&world.terminals.read(port)).into_owned();
    let mut result = json!({ "port": world.ports()[port].name, "time": seconds(world.now()), "text": text });
    if let Some(until) = until {
        result["found"] = json!(text.contains(until));
    }
    if was_closed {
        result["note"] = json!("the port was closed and is open now; what came before is lost, as with a real one");
    }
    Ok(result)
}

pub fn read(world: &mut World, args: &Args) -> Result {
    let wanted = args.text("port").map(str::to_owned);
    let until = args.text("until").filter(|text| !text.is_empty()).map(str::to_owned);
    // waiting for a text without a limit would never end if it does not come
    let patience = args.nanoseconds("seconds")?.or(until.as_ref().map(|_| PATIENCE));
    let Some(patience) = patience else { return take(world, wanted.as_deref(), None).map(Answer::Now) };
    let (port, text) = (wanted.clone(), until.clone());
    let early = move |world: &mut World| {
        let Ok(port) = world.terminals.find(port.as_deref()) else { return false };
        if !world.terminals.is_open(port) {
            world.terminals.open(port, Some(USUAL_BAUD));
        }
        let unread = world.terminals.unread(port);
        text.as_ref().is_some_and(|text| unread.windows(text.len()).any(|part| part == text.as_bytes()))
    };
    let then = move |world: &mut World| take(world, wanted.as_deref(), until.as_deref()).map(Answer::Now);
    Ok(Answer::Later(Wait { until: world.now() + patience, early: Some(Box::new(early)), then: Box::new(then) }))
}

pub fn write(world: &mut World, args: &Args) -> Result {
    ours(world)?;
    let port = world.terminals.find(args.text("port"))?;
    if !world.terminals.is_open(port) {
        world.terminals.open(port, Some(USUAL_BAUD));
        world.terminals.collect(&mut world.computer);
    }
    let mut text = args.must("text").to_owned();
    if !args.flag("raw") {
        text.push('\n');
    }
    let own = world.computer.port(port).ok_or("this port is gone")?;
    if !own.ready {
        return Err(format!(
            "the computer does not see {} now: no supply, no cable, or its program has not started it",
            own.name
        ));
    }
    own.send(text.as_bytes());
    Ok(Answer::Now(json!({ "port": own.name, "sent_bytes": text.len() })))
}

pub fn open(world: &mut World, args: &Args) -> Result {
    let port = world.terminals.find(args.text("port"))?;
    let baud = args.whole("baud").and_then(|baud| u32::try_from(baud).ok()).unwrap_or(USUAL_BAUD);
    world.terminals.open(port, Some(baud.clamp(50, 12_000_000)));
    Ok(Answer::Now(shown(&world.ports()[port])))
}
pub fn close(world: &mut World, args: &Args) -> Result {
    let port = world.terminals.find(args.text("port"))?;
    world.terminals.open(port, None);
    Ok(Answer::Now(shown(&world.ports()[port])))
}
