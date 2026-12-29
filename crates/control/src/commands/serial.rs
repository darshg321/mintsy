//! The computer's side: USB devices and serial ports.
use super::{Answer, Wait};
use crate::args::Args;
use crate::serial::{Terminal, USUAL_BAUD};
use crate::session::seconds;
use crate::world::World;
use serde_json::{Value, json};
use std::process::Command;
use usb::vhci::{Cables, Connection, Hub};

type Result<T = Answer> = std::result::Result<T, String>;

/// How long `serial read` waits for a text when nobody says it.
pub const PATIENCE: board::Ns = 10_000_000_000;

pub fn shown(port: &Terminal) -> Value {
    let mut shown = json!({
        "name": port.name, "ready": port.ready, "open_at_baud": port.baud, "received_bytes": port.received,
    });
    if let Some(path) = &port.path {
        shown["path"] = json!(path);
    }
    if let Some(trouble) = &port.trouble {
        shown["trouble"] = json!(trouble);
    }
    shown
}

pub fn usb(world: &mut World, _args: &Args) -> Result {
    let ports = world.ports();
    let device = |(_, part, device): (usize, &str, &usb::Description)| {
        let own = ports.iter().filter(|port| port.name.split(' ').next() == Some(part)).map(|port| port.name.as_str());
        let id = format!("{:04x}:{:04x}", device.vendor, device.product);
        json!({ "part": part, "id": id, "name": device.name, "serial_ports": own.collect::<Vec<_>>() })
    };
    let own = |port: &usb::Port| json!({ "part": port.part, "name": port.name, "serial_ports": [port.name] });
    let here = world.computer_now().devices().map(device).chain(world.own_ports().map(own)).collect::<Vec<_>>();
    let real = world.cables.as_ref().map_or_else(Vec::new, connected);
    let devices = [real, here].concat();
    let mut result = json!({
        "connected_to_this_computer": world.is_in_this_computer(), "devices": devices,
        "still_starting": world.computer_now().is_busy(),
    });
    if world.has_program() {
        result["used_by"] = json!(world.program_name());
    }
    if let Some(why) = world.not_in_this_computer() {
        result["why_not_connected"] = json!(why);
    }
    Ok(Answer::Now(result))
}

fn connected(cables: &Cables) -> Vec<Value> {
    let device = |c: Connection| json!({ "part": c.reference, "plugged_in": c.plugged, "files": c.files, "trouble": c.trouble });
    cables.connections().into_iter().filter(|c| c.acts.is_none()).map(device).collect()
}

/// Time for the kernel to find the devices and to make their files.
const APPEAR: board::Ns = 3_000_000_000;

pub fn connect(world: &mut World, _args: &Args) -> Result {
    world.connect()?;
    let ready = |world: &mut World| {
        let connections = world.cables.as_ref().map_or_else(Vec::new, Cables::connections);
        connections.iter().any(|c| c.plugged)
            // the file of the whole device comes first, then those of its drivers, like /dev/ttyACM0; some devices have none
            && connections.iter().all(|c| !c.plugged || c.files.len() > 1 || c.trouble.is_some())
    };
    let then = |world: &mut World| usb(world, &Args::default());
    Ok(Answer::Later(Wait { until: world.now() + APPEAR, early: Some(Box::new(ready)), then: Box::new(then) }))
}
pub fn disconnect(world: &mut World, args: &Args) -> Result {
    world.disconnect();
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

/// A closed port is open for as long as the command takes: this long when nobody says it.
const GLANCE: board::Ns = 1_000_000_000;
const CLOSED_AGAIN: &str = "the port was closed, and it is again: `serial open` keeps it open";

fn take(world: &mut World, port: usize, until: Option<&str>, was_closed: bool) -> Result<Value> {
    let text = String::from_utf8_lossy(&world.terminals.read(port)).into_owned();
    let shown = world.terminals.about(port);
    let mut result = json!({ "port": shown.name, "time": seconds(world.now()), "text": text });
    if let Some(until) = until {
        result["found"] = json!(text.contains(until));
    }
    if let Some(trouble) = &shown.trouble {
        return Err(format!("the port cannot be opened: {trouble}"));
    }
    if was_closed && shown.baud.is_some() {
        result["note"] = json!("the port was closed and is open now; what came before is lost, as with a real one");
    } else if was_closed {
        result["note"] = json!(CLOSED_AGAIN);
    }
    Ok(result)
}

pub fn read(world: &mut World, args: &Args) -> Result {
    let wanted = args.text("port").map(str::to_owned);
    let until = args.text("until").filter(|text| !text.is_empty()).map(str::to_owned);
    // waiting for a text without a limit would never end if it does not come
    let patience = args.nanoseconds("seconds")?.or(until.as_ref().map(|_| PATIENCE));
    let known = world.terminals.find(wanted.as_deref());
    let patience = match (&known, patience) {
        (Ok(port), None) if world.terminals.is_open(*port) => return take(world, *port, None, false).map(Answer::Now),
        (Err(why), None) => return Err(why.clone()),
        (_, patience) => patience.unwrap_or(GLANCE),
    };
    // the port may come only while somebody waits for it
    let borrowed = std::rc::Rc::new(std::cell::Cell::new(None));
    let (text, own) = (until.clone(), std::rc::Rc::clone(&borrowed));
    let early = move |world: &mut World| {
        let Some((port, _)) = own.get().or_else(|| {
            let port = world.terminals.find(wanted.as_deref()).ok()?;
            let was_closed = !world.terminals.is_open(port);
            if was_closed {
                world.terminals.borrow(port);
            }
            own.set(Some((port, was_closed)));
            own.get()
        }) else {
            return false;
        };
        let unread = world.terminals.unread(port);
        text.as_ref().is_some_and(|text| unread.windows(text.len()).any(|part| part == text.as_bytes()))
    };
    let then = move |world: &mut World| {
        let Some((port, was_closed)) = borrowed.get() else { return Err(world.terminals.find(None).err().unwrap_or_default()) };
        let result = take(world, port, until.as_deref(), was_closed);
        if was_closed {
            world.terminals.give_back(port);
        }
        result.map(Answer::Now)
    };
    Ok(Answer::Later(Wait { until: world.now() + patience, early: Some(Box::new(early)), then: Box::new(then) }))
}

/// A port of this computer is open after so long, unless it cannot be opened.
const OPENS: board::Ns = 3_000_000_000;

pub fn write(world: &mut World, args: &Args) -> Result {
    let port = world.terminals.find(args.text("port"))?;
    let mut text = args.must("text").to_owned();
    if !args.flag("raw") {
        text.push_str(match args.text("end") {
            Some("cr") => "\r",
            Some("crlf") => "\r\n",
            _ => "\n",
        });
    }
    let was_closed = !world.terminals.is_open(port);
    let send = move |world: &mut World| {
        world.terminals.send(&mut world.computer, port, text.as_bytes()).map(|()| {
            let mut result = json!({ "port": world.terminals.about(port).name, "sent_bytes": text.len() });
            if was_closed && world.terminals.about(port).baud.is_none() {
                result["note"] = json!(format!("{CLOSED_AGAIN}, to hear an answer too"));
            }
            Answer::Now(result)
        })
    };
    if !was_closed || !world.terminals.about(port).ready {
        return send(world);
    }
    world.terminals.borrow(port);
    world.collect();
    let early = move |world: &mut World| world.terminals.is_ready(port) || world.terminals.about(port).trouble.is_some();
    let then = move |world: &mut World| {
        let trouble = world.terminals.about(port).trouble.clone();
        let result = trouble.map_or_else(|| send(world), |why| Err(format!("the port cannot be opened: {why}")));
        world.terminals.give_back(port);
        result
    };
    Ok(Answer::Later(Wait { until: world.now() + OPENS, early: Some(Box::new(early)), then: Box::new(then) }))
}

pub fn open(world: &mut World, args: &Args) -> Result {
    let port = world.terminals.find(args.text("port"))?;
    let baud = args.whole("baud").and_then(|baud| u32::try_from(baud).ok()).unwrap_or(USUAL_BAUD);
    world.terminals.open(port, Some(baud.clamp(50, 12_000_000)));
    Ok(Answer::Now(shown(world.terminals.about(port))))
}
pub fn close(world: &mut World, args: &Args) -> Result {
    let port = world.terminals.find(args.text("port"))?;
    world.terminals.open(port, None);
    Ok(Answer::Now(shown(world.terminals.about(port))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::Plan;
    use std::path::PathBuf;

    /// A world without parts, whose only port is a file of this computer that a script holds.
    #[test]
    fn a_closed_port_is_open_only_while_somebody_reads() {
        let place = |name: &str| std::env::temp_dir().join(format!("boardsim-glance-{}{name}", std::process::id()));
        let board = place(".net");
        std::fs::write(&board, "(export (version \"E\") (components) (nets))").unwrap();
        let mut world = World::new(Plan { path: board.clone(), ..Plan::default() }).unwrap();
        let program = crate::serial::tests::holder("glance", "printf +ready; exec cat");
        world.terminals = crate::serial::Terminals::with(program.clone());
        world.files = vec![("U1".into(), PathBuf::from("/dev/ttyUSB7"))];
        world.collect();
        assert!(!world.terminals.is_open(0));

        let given = json!({ "until": "ready" }).as_object().cloned().unwrap();
        let args = Args::new("serial read", super::super::find("serial read").unwrap().args, given).unwrap();
        let Ok(Answer::Later(mut wait)) = read(&mut world, &args) else { panic!("it has to wait for the text") };
        let start = std::time::Instant::now();
        while !(wait.early.as_mut().unwrap())(&mut world) {
            assert!(start.elapsed().as_secs() < 60, "nothing came");
            world.collect();
        }
        assert!(world.terminals.is_ready(0));
        let Ok(Answer::Now(result)) = (wait.then)(&mut world) else { panic!("no answer") };
        assert_eq!((&result["text"], &result["found"], &result["note"]), (&json!("ready"), &json!(true), &json!(CLOSED_AGAIN)));
        world.collect();
        assert!(!world.terminals.is_ready(0) && !world.terminals.is_open(0), "others may have it now");

        // somebody who keeps it open has it afterwards too
        world.terminals.open(0, Some(USUAL_BAUD));
        assert!(matches!(read(&mut world, &Args::default()), Ok(Answer::Now(_))));
        assert!(world.terminals.is_open(0));

        // the board is built again, and nothing of it is in this computer any more
        world.rebuild(world.plan.clone()).unwrap();
        world.collect();
        assert_eq!(world.terminals.count(), 0);
        std::fs::remove_file(board).unwrap();
        std::fs::remove_file(program).unwrap();
    }
}
