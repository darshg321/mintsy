//! What the page is told while the board runs, as server-sent events: everything first, then only what is new.
use control::{Desk, Live, Terminal};
use serde_json::{Map, Value, json};
use std::io::{self, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The least time between two updates. The board publishes itself ten times a second and after every command.
const UPDATE_EVERY: Duration = Duration::from_millis(60);
const KEEP_ALIVE: Duration = Duration::from_secs(2);
/// Between two looks for a board while there is none.
const LOOK: Duration = Duration::from_millis(200);

/// Follows the chosen board, from one to the next. `used` is called now and then for as long as somebody listens.
pub fn stream(output: &mut TcpStream, desk: &Arc<Desk>, used: fn()) -> io::Result<()> {
    output.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
    )?;
    let mut shown: Option<(String, Arc<Live>)> = None;
    let mut told_none = false;
    let mut last = Instant::now();
    loop {
        used();
        let session = desk.session().filter(|(_, session)| !session.live().ended);
        let Some((name, session)) = session else {
            shown = None;
            if !std::mem::replace(&mut told_none, true) {
                output.write_all(b"data: {\"none\":true}\n\n")?;
            } else if last.elapsed() > KEEP_ALIVE {
                last = Instant::now();
                output.write_all(b":\n\n")?;
            }
            std::thread::sleep(LOOK);
            continue;
        };
        told_none = false;
        shown.take_if(|(old, _)| *old != name);
        let sequence = shown.as_ref().map_or(0, |(_, live)| live.sequence);
        let Some(live) = session.watch().next(sequence, KEEP_ALIVE) else {
            output.write_all(b":\n\n")?; // notices a closed page while the board is paused
            continue;
        };
        if live.ended {
            continue;
        }
        let news = news(&name, &live, shown.as_ref().map(|(_, live)| live.as_ref()));
        output.write_all(format!("data: {news}\n\n").as_bytes())?;
        shown = Some((name, live));
        std::thread::sleep(UPDATE_EVERY); // limits the rate; a newer state replaces this one meanwhile
    }
}

/// The time, and whatever is different from `before`.
pub fn news(name: &str, live: &Live, before: Option<&Live>) -> Value {
    let before = before.filter(|b| b.generation == live.generation);
    let empty = Map::new();
    let old = |key: &str| before.map_or(&Value::Null, |b| &b.describe[key]);
    let volts = |live: &Live, net: &str| rounded(&live.describe["nets"][net]["volts"]);
    let nets = live.spec.nets.iter().enumerate();
    let nets = nets.map(|(index, net)| (index, volts(live, net), before.map(|b| volts(b, net))));
    let volts: Vec<Value> =
        nets.filter(|(_, now, then)| then.as_ref() != Some(now)).map(|(index, now, _)| json!([index, now])).collect();
    let parts = live.describe["parts"].as_object().unwrap_or(&empty).iter();
    let parts: Map<String, Value> = parts
        .filter(|(name, part)| old("parts").get(name.as_str()) != Some(part))
        .map(|(name, part)| (name.clone(), part.clone()))
        .collect();
    let mut news = json!({ "ns": live.now });
    let mut tell = |key: &str, value: Value| news[key] = value;
    if before.is_none() {
        tell("board", json!(format!("{name} {}", live.generation)));
    }
    if !volts.is_empty() {
        tell("volts", volts.into());
    }
    if !parts.is_empty() {
        tell("parts", parts.into());
    }
    if before.is_none_or(|b| (b.running, b.speed, b.ratio, &b.trouble) != (live.running, live.speed, live.ratio, &live.trouble)) {
        tell("running", json!(live.running));
        tell("speed", json!(live.speed));
        tell("ratio", json!((live.ratio * 100.0).round() / 100.0));
        tell("trouble", json!(live.trouble));
    }
    if before.is_none() || old("findings") != &live.describe["findings"] {
        tell("findings", live.describe["findings"].clone());
    }
    if before.is_none_or(|b| b.status != live.status) {
        tell("status", live.status.clone());
    }
    let screens = |live: &Live| -> Value {
        live.screens
            .iter()
            .map(|(part, screen)| (part.clone(), json!([screen.width, screen.height, screen.version])))
            .collect::<Map<_, _>>()
            .into()
    };
    if before.is_none_or(|b| screens(b) != screens(live)) {
        tell("screens", screens(live));
    }
    let ports = ports(live, before);
    let is_new =
        |b: &Live| ports.iter().any(|port| port["text"] != "") || self::ports(b, Some(b)) != self::ports(live, Some(live));
    if before.is_none_or(is_new) {
        tell("ports", ports.into());
    }
    news
}

/// The serial ports, each with the text that came since `before`. Its characters stand for bytes 0 to 255: a character of
/// several bytes may be cut in two here, and the page puts it together again.
fn ports(live: &Live, before: Option<&Live>) -> Vec<Value> {
    let port = |(index, terminal): (usize, &Terminal)| {
        let seen = before.and_then(|b| b.terminals.get(index)).map_or(0, |old| old.received);
        let text: String = terminal.after(seen).iter().map(|byte| char::from(*byte)).collect();
        json!({
            "name": terminal.name, "path": terminal.path, "own": terminal.own, "ready": terminal.ready, "taken": terminal.taken,
            "baud": terminal.baud, "trouble": terminal.trouble, "text": text,
        })
    };
    live.terminals.iter().enumerate().map(port).collect()
}

/// To a millivolt: less is noise of the solver to a reader.
fn rounded(volts: &Value) -> Value {
    volts.as_f64().map_or(Value::Null, |v| json!((v * 1000.0).round() / 1000.0 + 0.0))
}
