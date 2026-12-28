//! The web page and its data. What it can do are the commands of the table; what it shows while the board runs comes as a
//! stream of events.
use crate::artwork::Artwork;
use crate::geometry::{self, Geometry};
use crate::http::{Request, Response, reader};
use crate::serial_socket;
use control::commands::{all, png};
use control::{Desk, Drawn, Kind, Live, Terminal};
use serde_json::{Map, Value, json};
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

const HTML: &str = "text/html; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
const JSON: &str = "application/json";
const SVG: &str = "image/svg+xml";

/// Files of the page, part of the program.
const FILES: &[(&str, &str, &str)] = &[
    ("/", HTML, include_str!("../web/index.html")),
    ("/style.css", CSS, include_str!("../web/style.css")),
    ("/app.js", JS, include_str!("../web/app.js")),
    ("/board.js", JS, include_str!("../web/board.js")),
    ("/controls.js", JS, include_str!("../web/controls.js")),
    ("/forms.js", JS, include_str!("../web/forms.js")),
    ("/logic.js", JS, include_str!("../web/logic.js")),
    ("/model.js", JS, include_str!("../web/model.js")),
    ("/panels.js", JS, include_str!("../web/panels.js")),
    ("/icon.svg", SVG, include_str!("../web/icon.svg")),
];

/// The page draws ten times a second; numbers changing faster cannot be read.
const UPDATE_EVERY: Duration = Duration::from_millis(100);
const KEEP_ALIVE: Duration = Duration::from_secs(2);
/// Closes connections a browser left open.
const IDLE: Duration = Duration::from_secs(60);
const FIRST_PORT: u16 = 8420;
/// Ports that are tried when others are in use.
const PORTS: u16 = 40;

// ---- one page for all boards of a program ----------------------------------------------------------------------
#[derive(Debug, Clone, Default)]
pub struct Listen {
    port: Option<u16>,
    addresses: Vec<IpAddr>,
}

static LISTEN: OnceLock<Listen> = OnceLock::new();
static ADDRESS: OnceLock<Option<String>> = OnceLock::new();
/// Seconds since `STARTED` at the last request.
static USED: AtomicU64 = AtomicU64::new(0);
static STARTED: OnceLock<Instant> = OnceLock::new();

/// Takes `--port N` and `--listen ADDRESS` out of the words.
pub fn options(words: Vec<String>) -> Result<(Vec<String>, Listen), String> {
    let (mut rest, mut listen) = (Vec::new(), Listen::default());
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        let mut value = || words.next().ok_or_else(|| format!("{word} needs a value"));
        match word.as_str() {
            "--port" => listen.port = Some(value()?.parse().map_err(|_| "--port is a number up to 65535".to_owned())?),
            "--listen" => listen.addresses.push(value()?.parse().map_err(|_| "--listen is an IP address".to_owned())?),
            _ => rest.push(word),
        }
    }
    Ok((rest, listen))
}
pub fn listen(listen: Listen) {
    let _ = LISTEN.set(listen); // only `run` sets it, once
}

pub fn idle() -> Option<Duration> {
    Some(STARTED.get()?.elapsed().saturating_sub(Duration::from_secs(USED.load(Ordering::Relaxed))))
}
fn touch() {
    USED.store(STARTED.get_or_init(Instant::now).elapsed().as_secs(), Ordering::Relaxed);
}

/// Starts the page of this program if it does not run yet, and returns its address.
pub fn start(desk: &Arc<Desk>, _board: &str) -> Option<String> {
    ADDRESS.get_or_init(|| open(desk, LISTEN.get().cloned().unwrap_or_default())).clone()
}

fn open(desk: &Arc<Desk>, listen: Listen) -> Option<String> {
    let addresses = if listen.addresses.is_empty() { usual_addresses() } else { listen.addresses };
    let ports = listen.port.map_or(FIRST_PORT..FIRST_PORT + PORTS, |port| port..port.saturating_add(1));
    let bind = |port: u16| -> io::Result<Vec<TcpListener>> { addresses.iter().map(|a| TcpListener::bind((*a, port))).collect() };
    let Some(listeners) = ports.into_iter().find_map(|port| bind(port).ok()) else {
        eprintln!("boardsim: there is no page, because no port is free for it");
        return None;
    };
    touch();
    let address = listeners.first()?.local_addr().ok()?;
    let site = Arc::new(Site { desk: desk.clone(), artwork: Mutex::default() });
    for listener in listeners {
        let site = site.clone();
        std::thread::spawn(move || serve(&listener, &site));
    }
    Some(format!("http://{address}"))
}

/// This computer, and its address in the Tailscale network when there is one.
fn usual_addresses() -> Vec<IpAddr> {
    let answer = Command::new("tailscale").args(["ip", "-4"]).output().ok().filter(|o| o.status.success());
    let tailscale = answer.and_then(|o| String::from_utf8_lossy(&o.stdout).lines().next()?.trim().parse::<Ipv4Addr>().ok());
    // 100.64.0.0/10, the range Tailscale uses
    let tailscale = tailscale.filter(|a| a.octets()[0] == 100 && a.octets()[1] & 0xC0 == 64);
    [Some(Ipv4Addr::LOCALHOST), tailscale].into_iter().flatten().map(IpAddr::V4).collect()
}

// ---- requests ----------------------------------------------------------------------------------------------------
pub struct Site {
    pub desk: Arc<Desk>,
    /// Copper and silkscreen of one board, once `KiCad` has drawn them.
    pub artwork: Mutex<Option<(std::path::PathBuf, Arc<Artwork>)>>,
}

pub fn serve(listener: &TcpListener, site: &Arc<Site>) {
    for stream in listener.incoming().flatten() {
        let site = site.clone();
        std::thread::spawn(move || {
            let _ = talk(stream, &site); // the browser closed the connection
        });
    }
}

fn talk(stream: TcpStream, site: &Site) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(IDLE))?;
    let mut input = reader(&stream)?;
    let mut output = stream;
    loop {
        let request = match Request::read(&mut input) {
            Ok(Some(request)) => request,
            Ok(None) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                return Response::error(400, &format!("{error}\n")).write(&mut output, false, true);
            }
            Err(error) => return Err(error),
        };
        touch();
        // A name that somebody else's DNS points here would make another site look like this one.
        if !request.is_known_host() {
            return Response::error(403, "open this page by its address").write(&mut output, false, true);
        }
        match request.path.as_str() {
            "/serial" if request.wants_websocket() => {
                let port = request.param("port").and_then(|port| port.parse().ok()).unwrap_or(0);
                let Some((_, session)) = site.desk.session() else { return Ok(()) };
                return serial_socket::websocket(&request, output, &session, port);
            }
            "/events" => return events(&mut output, &site.desk),
            _ => {}
        }
        let response = site.answer(&request);
        let keep_alive = request.keeps_alive();
        response.write(&mut output, keep_alive, request.method != "HEAD")?;
        if !keep_alive {
            return Ok(());
        }
    }
}

impl Site {
    fn answer(&self, request: &Request) -> Response {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET" | "HEAD", path) => self.get(path, request),
            // Another site's page must not press buttons here.
            ("POST", path) if path.starts_with("/api/") && request.is_same_host() => {
                let given = match serde_json::from_slice::<Map<String, Value>>(&request.body) {
                    Ok(given) => given,
                    Err(error) => return Response::error(400, &format!("not understood: {error}")),
                };
                match self.desk.call(&path["/api/".len()..], given) {
                    Ok(result) => Response::ok(JSON, result.to_string()),
                    Err(error) => Response::error(400, &error),
                }
            }
            ("POST", _) => Response::error(403, "not from this page"),
            _ => Response::error(405, "not supported"),
        }
    }

    fn get(&self, path: &str, request: &Request) -> Response {
        if let Some((_, kind, text)) = FILES.iter().find(|(name, ..)| *name == path) {
            return Response::ok(kind, *text);
        }
        if path == "/commands.json" {
            return Response::ok(JSON, commands().to_string());
        }
        let Some((name, session)) = self.desk.session() else { return Response::error(404, "no board is running") };
        let live = session.live();
        match path {
            "/board.json" => match self.board(&name, &live) {
                Ok(board) => Response::ok(JSON, board.to_string()),
                Err(error) => Response::error(500, &error),
            },
            "/geometry.json" => json_response(&Geometry::new(&live.drawn.layout)),
            "/copper.json" => json_response(&copper(&live.drawn, request.param("net").unwrap_or_default())),
            "/screen.png" => {
                let Some(screen) = request.param("part").and_then(|part| live.screens.get(part)) else {
                    return Response::error(404, "no such screen");
                };
                match png(screen.width, screen.height, &screen.rgb) {
                    Ok(png) => Response::ok("image/png", png),
                    Err(error) => Response::error(500, &error),
                }
            }
            _ => {
                let name = path.strip_prefix("/art/").and_then(|p| p.strip_suffix(".svg"));
                match name.and_then(|n| self.art(&live.drawn)?.layer(n).map(str::to_owned)) {
                    Some(svg) => Response::ok(SVG, svg),
                    None => Response::error(404, "nothing here"),
                }
            }
        }
    }

    /// Drawn when somebody asks for it first. Whoever comes meanwhile waits.
    fn art(&self, drawn: &Drawn) -> Option<Arc<Artwork>> {
        let mut known = self.artwork.lock().unwrap_or_else(PoisonError::into_inner);
        if known.as_ref().is_none_or(|(pcb, _)| *pcb != drawn.pcb) {
            *known = Some((drawn.pcb.clone(), Arc::new(Artwork::plot(&drawn.pcb).unwrap_or_default())));
        }
        known.as_ref().map(|(_, artwork)| artwork.clone())
    }

    /// What stays the same until the board is switched on again from the start.
    fn board(&self, name: &str, live: &Live) -> Result<Value, String> {
        let settings = self.desk.call("settings", Map::new())?["settings"].take();
        let about = self.desk.call("board", Map::new())?;
        Ok(json!({
            "name": name, "generation": live.generation, "spec": *live.spec, "settings": settings, "supplies": about["supplies"],
            "library_lacks": about["library_lacks"],
        }))
    }
}

/// The table of commands, for the page to make forms of.
fn commands() -> Value {
    let command = |command: &control::Command| {
        let arg = |arg: &control::Arg| {
            let choices = if let Kind::One(choices) = arg.kind { json!(choices) } else { Value::Null };
            let kind = format!("{:?}", arg.kind);
            let kind = kind.split('(').next().unwrap_or_default().to_lowercase();
            json!({ "name": arg.name, "about": arg.about, "needed": arg.needed, "kind": kind, "choices": choices })
        };
        json!({ "name": command.name, "word": command.word(), "about": command.about, "args": command.args.iter().map(arg).collect::<Vec<_>>() })
    };
    all().iter().map(command).collect()
}

/// The routed copper of a net, with the nets a fault joined to it.
fn copper(drawn: &Drawn, net: &str) -> Vec<geometry::Piece> {
    let merged = &drawn.merged_nets;
    let belongs = |copper: &&kicad::Copper| {
        let mut name = copper.net.as_deref();
        // A net can be merged into one that was itself merged. The count guards against a circle.
        for _ in 0..=merged.len() {
            if name == Some(net) {
                return true;
            }
            name = name.and_then(|n| merged.get(n)).map(String::as_str);
        }
        false
    };
    geometry::pieces(&drawn.layout, drawn.routing.iter().filter(belongs))
}

fn json_response(value: &impl serde::Serialize) -> Response {
    match serde_json::to_vec(value) {
        Ok(body) => Response::ok(JSON, body),
        Err(error) => Response::error(500, &error.to_string()),
    }
}

// ---- events ------------------------------------------------------------------------------------------------------
/// Server-sent events: the whole state first, then only what changed. Follows the chosen board.
fn events(output: &mut TcpStream, desk: &Arc<Desk>) -> io::Result<()> {
    output.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
    )?;
    let mut shown: Option<(String, Arc<Live>)> = None;
    loop {
        touch();
        let Some((name, session)) = desk.session() else {
            output.write_all(b"data: {\"ended\":true}\n\n")?;
            return Ok(());
        };
        if shown.as_ref().is_some_and(|(old, _)| *old != name) {
            shown = None;
        }
        let sequence = shown.as_ref().map_or(0, |(_, live)| live.sequence);
        let Some(live) = session.next(sequence, KEEP_ALIVE) else {
            output.write_all(b":\n\n")?; // notices a closed page while the board is paused
            continue;
        };
        let update = update(&name, &live, shown.as_ref().map(|(_, live)| live.as_ref()));
        output.write_all(format!("data: {update}\n\n").as_bytes())?;
        shown = Some((name, live));
        std::thread::sleep(UPDATE_EVERY); // limits the rate; a newer state replaces this one meanwhile
    }
}

fn update(name: &str, live: &Live, before: Option<&Live>) -> Value {
    let before = before.filter(|b| b.generation == live.generation);
    let volts: Vec<Value> = live.spec.nets.iter().map(|net| rounded(&live.describe["nets"][net.as_str()]["volts"])).collect();
    let empty = Map::new();
    let old_parts = before.and_then(|b| b.describe["parts"].as_object()).unwrap_or(&empty);
    let parts: Map<String, Value> = live.describe["parts"]
        .as_object()
        .unwrap_or(&empty)
        .iter()
        .filter(|(name, part)| old_parts.get(name.as_str()) != Some(part))
        .map(|(name, part)| (name.clone(), part.clone()))
        .collect();
    let screens: Map<String, Value> =
        live.screens.iter().map(|(part, screen)| (part.clone(), json!([screen.width, screen.height, screen.version]))).collect();
    let mut update = json!({
        "board": format!("{name} {}", live.generation), "ns": live.now, "running": live.running, "speed": live.speed, "ratio": live.ratio,
        "trouble": live.trouble, "status": live.status, "volts": volts, "parts": parts, "screens": screens, "ports": ports(live, before),
    });
    if before.is_none_or(|b| b.describe["findings"] != live.describe["findings"]) {
        update["findings"] = live.describe["findings"].clone();
    }
    update
}

/// The serial ports, each with the text that came since `before`. Its characters stand for bytes 0 to 255: a character of
/// several bytes may be cut in two here, and the page puts it together again.
fn ports(live: &Live, before: Option<&Live>) -> Vec<Value> {
    let port = |(index, terminal): (usize, &Terminal)| {
        let seen = before.and_then(|b| b.terminals.get(index)).map_or(0, |old| old.received);
        let text: String = terminal.after(seen).iter().map(|byte| char::from(*byte)).collect();
        json!({
            "name": terminal.name, "path": terminal.path, "ready": terminal.ready, "taken": terminal.taken, "baud": terminal.baud,
            "text": text,
        })
    };
    live.terminals.iter().enumerate().map(port).collect()
}

fn rounded(volts: &Value) -> Value {
    volts.as_f64().map_or(Value::Null, |v| json!((v * 1000.0).round() / 1000.0))
}
