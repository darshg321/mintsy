//! What a caller from another computer may do. The page answers in the whole Tailscale network, so that a phone can use the
//! board, and it asks nobody for a password. So from there a board can be used and measured, but this computer cannot: no
//! program is started, no file written, and none read that its owner has not made part of a board.
use crate::http::Request;
use control::Command;
use serde_json::{Map, Value};
use std::net::TcpStream;

/// The commands for everybody. What is not here is for this computer only, a new command as well until somebody has thought
/// about it. Missing on purpose: `exec` starts programs, `program` would put any file into a memory that can be read, and `usb connect`
/// lets the buttons of a keyboard type here.
const FOR_EVERYBODY: &[&str] = &[
    "load",
    "sessions",
    "projects",
    "project view",
    "runs",
    "recordings",
    "recording",
    "use",
    "stop",
    "check",
    "test",
    "board",
    "state",
    "findings",
    "part",
    "nets",
    "net",
    "measure",
    "consumption",
    "run",
    "pause",
    "step",
    "speed",
    "reset",
    "power",
    "settings",
    "set",
    "controls",
    "press",
    "hold",
    "release",
    "switch",
    "plug",
    "unplug",
    "plugs",
    "fault",
    "faults",
    "repair",
    "memory",
    "usb",
    "usb disconnect",
    "setup usb",
    "serial list",
    "serial read",
    "serial write",
    "serial open",
    "serial close",
    "capture",
    "scope",
    "screen",
    "sound",
    "parts list",
    "parts search",
    "parts show",
    "parts missing",
];
/// The arguments with which those commands write a file, or make a folder.
const WRITES: [&str; 2] = ["file", "project"];
/// The setting with which a card writes its contents to a file.
const SAVES: &str = "save";
/// The figures of cards, sticks and memories that name what they begin with. A bare name counts too: it is looked for where boardsim was
/// started, which may be the home folder.
const READS: [&str; 3] = ["image", "folder", "file"];

/// Whether the caller sits at this computer: he comes from it, by whatever address, and not through a proxy on it.
pub fn is_here(stream: &TcpStream, request: &Request) -> bool {
    let (Ok(peer), Ok(own)) = (stream.peer_addr(), stream.local_addr()) else { return false };
    let is_passed_on = ["x-forwarded-for", "forwarded", "tailscale-user-login"].iter().any(|name| request.header(name).is_some());
    (peer.ip().to_canonical().is_loopback() || peer.ip() == own.ip()) && !is_passed_on
}

/// Whether a command is there for callers from elsewhere.
pub fn offers(command: &Command) -> bool {
    FOR_EVERYBODY.contains(&command.name)
}
/// Whether one of its arguments is.
pub fn takes(argument: &str) -> bool {
    !WRITES.contains(&argument)
}

/// Says no to a caller from elsewhere, or nothing.
pub fn check(name: &str, given: &Map<String, Value>) -> Result<(), String> {
    // the desk says that a command does not exist, and which one was perhaps meant
    let Some(command) = control::commands::find(name) else { return Ok(()) };
    if !offers(command) {
        return Err(format!("`{}` works only on the computer that runs boardsim, not from another one", command.name));
    }
    let writes = given.keys().find(|argument| !takes(argument)).map(String::as_str);
    if let Some(argument) = writes.or_else(|| given.get("key")?.as_str().filter(|key| *key == SAVES)) {
        return Err(format!("`{argument}` writes to the disk, which only the computer that runs boardsim may do"));
    }
    // a card that is plugged in could start with any file, and be read out then
    let params = given.get("params").map(Value::to_string).unwrap_or_default();
    let names_file = || params.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| READS.contains(&word));
    if params.contains('/') || params.contains("..") || names_file() {
        return Err("`params` names a file, which only the computer that runs boardsim may do".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use control::commands::{all, find};

    #[test]
    fn from_elsewhere_no_file_of_this_computer_is_read_or_written() {
        let asks = |name: &str, given: Value| check(name, given.as_object().unwrap());
        let plug =
            |params: Value| asks("plug", serde_json::json!({ "part": "X1", "at": "J1", "model": "SdCard", "params": params }));
        assert!(plug(serde_json::json!({ "volts": 5, "called": "profile" })).is_ok());
        for params in [
            serde_json::json!({ "image": "/etc/passwd" }),
            serde_json::json!({ "image": ".netrc" }),
            serde_json::json!({ "folder": "Documents" }),
            serde_json::json!("image=.netrc"),
            serde_json::json!(["file=notes"]),
        ] {
            assert!(plug(params.clone()).is_err(), "{params}");
        }
        assert!(asks("set", serde_json::json!({ "part": "CARD1", "key": "save", "value": "x" })).is_err());
        assert!(asks("set", serde_json::json!({ "part": "SW1", "key": "closed", "value": true })).is_ok());
    }

    #[test]
    fn the_list_names_commands_and_no_dangerous_one() {
        for name in FOR_EVERYBODY {
            assert!(find(name).is_some_and(|command| command.name == *name), "{name} is no command");
        }
        for command in all().iter().filter(|command| offers(command)) {
            assert!(!command.name.starts_with("exec") && command.name != "program", "{}", command.name);
            // whatever says that it writes something here has to be the argument that is refused
            for arg in command.args.iter().filter(|arg| arg.about.contains("write ")) {
                assert!(!takes(arg.name), "{} {}: {}", command.name, arg.name, arg.about);
            }
        }
    }
}
