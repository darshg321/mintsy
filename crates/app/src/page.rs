//! The web page and its data. What it can do are the commands of the table; what it shows while the board runs comes as a
//! stream of events.
use crate::files::{self, Shelf};
use crate::http::{Request, Response, reader};
use crate::{callers, events, serial_socket};
use control::commands::{all, png};
use control::{Desk, Drawn, Kind, Live};
use serde_json::{Map, Value, json};
use std::io;
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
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
pub const FILES: &[(&str, &str, &str)] = &[
    ("/", HTML, include_str!("../web/index.html")),
    ("/style.css", CSS, include_str!("../web/style.css")),
    ("/app.js", JS, include_str!("../web/app.js")),
    ("/board.js", JS, include_str!("../web/board.js")),
    ("/console.js", JS, include_str!("../web/console.js")),
    ("/controls.js", JS, include_str!("../web/controls.js")),
    ("/dom.js", JS, include_str!("../web/dom.js")),
    ("/find.js", JS, include_str!("../web/find.js")),
    ("/forms.js", JS, include_str!("../web/forms.js")),
    ("/glance.js", JS, include_str!("../web/glance.js")),
    ("/hands.js", JS, include_str!("../web/hands.js")),
    ("/inspect.js", JS, include_str!("../web/inspect.js")),
    ("/live.js", JS, include_str!("../web/live.js")),
    ("/model.js", JS, include_str!("../web/model.js")),
    ("/paths.js", JS, include_str!("../web/paths.js")),
    ("/plan.js", JS, include_str!("../web/plan.js")),
    ("/signals.js", JS, include_str!("../web/signals.js")),
    ("/start.js", JS, include_str!("../web/start.js")),
    ("/tools.js", JS, include_str!("../web/tools.js")),
    ("/icon.svg", SVG, include_str!("../web/icon.svg")),
];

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
    let site = Arc::new(Site { desk: desk.clone(), drawing: Mutex::default(), shelf: Shelf::usual() });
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
    /// The last board that was drawn: its version and the drawing as JSON.
    pub drawing: Mutex<Option<(String, Arc<Vec<u8>>)>>,
    pub shelf: Shelf,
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
            "/events" => return events::stream(&mut output, &site.desk, touch),
            _ => {}
        }
        let response = site.answer(&request, callers::is_here(&output, &request));
        let keep_alive = request.keeps_alive();
        response.write(&mut output, keep_alive, request.method != "HEAD")?;
        if !keep_alive {
            return Ok(());
        }
    }
}

impl Site {
    /// `is_here`: the caller sits at this computer.
    fn answer(&self, request: &Request, is_here: bool) -> Response {
        match (request.method.as_str(), request.path.as_str()) {
            ("GET" | "HEAD", path) => self.get(path, request, is_here),
            // Another site's page must not press buttons here.
            ("POST", path) if request.is_same_host() => match path.strip_prefix("/api/") {
                Some(command) => match self.command(command, &request.body, is_here) {
                    Ok(result) => Response::ok(JSON, result.to_string()),
                    Err(error) => Response::error(400, &error),
                },
                // a board file names other files, which could be read out of the board then
                None if path == "/drop" && !is_here => {
                    Response::error(403, "a board can only be dropped on the computer that runs boardsim; load it by its path")
                }
                None if path == "/drop" => {
                    let given = |name: &str| request.param(name).unwrap_or_default();
                    match self.shelf.keep(given("name"), given("path"), &request.body) {
                        Ok(folder) => Response::ok(JSON, json!({ "folder": folder }).to_string()),
                        Err(error) => Response::error(400, &error),
                    }
                }
                None => Response::error(404, "nothing here"),
            },
            ("POST", _) => Response::error(403, "not from this page"),
            _ => Response::error(405, "not supported"),
        }
    }

    fn command(&self, name: &str, body: &[u8], is_here: bool) -> Result<Value, String> {
        let mut given = serde_json::from_slice::<Map<String, Value>>(body).map_err(|error| format!("not understood: {error}"))?;
        if !is_here {
            callers::check(name, &given)?;
        }
        if name != "load" {
            return self.desk.call(name, given);
        }
        let path = given.get("board").and_then(Value::as_str).unwrap_or_default().to_owned();
        given.insert("board".into(), json!(files::expand(&path)));
        // The page shows one board. The one before would go on running where nobody sees it, and take the computer's time.
        let before = self.desk.session().map(|(name, _)| name);
        let result = self.desk.call(name, given)?;
        if let Some(before) = before.filter(|before| result["name"] != before.as_str()) {
            let _ = self.desk.call("stop", Map::from_iter([("name".to_owned(), json!(before))])); // it may have ended by itself
        }
        Ok(result)
    }

    fn get(&self, path: &str, request: &Request, is_here: bool) -> Response {
        if let Some((_, kind, text)) = FILES.iter().find(|(name, ..)| *name == path) {
            return Response::ok(kind, *text);
        }
        match path {
            "/commands.json" => return Response::ok(JSON, commands(is_here).to_string()),
            "/start.json" => return Response::ok(JSON, self.start(is_here).to_string()),
            "/files.json" => {
                let folder = request.param("in").unwrap_or_default();
                return Response::ok(JSON, json!(files::inside(folder, request.param("boards").is_some())).to_string());
            }
            _ => {}
        }
        let Some((name, session)) = self.desk.session() else {
            return if path == "/board.json" {
                Response::ok(JSON, "{\"none\":true}")
            } else {
                Response::error(404, "nothing here")
            };
        };
        let live = session.live();
        match path {
            "/board.json" => match self.board(&name, &live) {
                Ok(board) => Response::ok(JSON, board.to_string()),
                Err(error) => Response::error(500, &error),
            },
            "/drawing.json" => match self.drawing(&live.drawn) {
                Ok(drawing) => Response::ok(JSON, drawing.as_slice()),
                Err(error) => Response::error(404, &error),
            },
            "/screen.png" => {
                let Some(screen) = request.param("part").and_then(|part| live.screens.get(part)) else {
                    return Response::error(404, "no such screen");
                };
                match png(screen.width, screen.height, &screen.rgb) {
                    Ok(png) => Response::ok("image/png", png),
                    Err(error) => Response::error(500, &error),
                }
            }
            _ => Response::error(404, "nothing here"),
        }
    }

    /// Drawn when somebody asks for it first. Whoever comes meanwhile waits.
    fn drawing(&self, files: &Drawn) -> Result<Arc<Vec<u8>>, String> {
        let version = version(files);
        let mut known = self.drawing.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, drawing)) = known.as_ref().filter(|(old, _)| *old == version) {
            return Ok(drawing.clone());
        }
        let mut drawing = kicad::draw(&files.pcb).map_err(|error| format!("{error:#}"))?;
        drawing.add_inner(&files.inner);
        let drawing = Arc::new(serde_json::to_vec(&drawing).map_err(|error| error.to_string())?);
        *known = Some((version, drawing.clone()));
        Ok(drawing)
    }

    /// What stays the same until the board is switched on again from the start.
    fn board(&self, name: &str, live: &Live) -> Result<Value, String> {
        let ask = |command: &str| self.desk.call(command, Map::new());
        let (mut about, mut settings, mut controls) = (ask("board")?, ask("settings")?, ask("controls")?);
        Ok(json!({
            "name": name, "board": format!("{name} {}", live.generation), "spec": *live.spec, "merged": live.drawn.merged_nets,
            "drawn": version(&live.drawn), "settings": settings["settings"].take(), "controls": controls["controls"].take(),
            "plugs": controls["plugs"].take(), "supplies": about["supplies"].take(), "lacks": about["library_lacks"].take(),
            "simulated": about["simulated"].take(), "programs": about["programs"].take(), "next": about["next"].take(),
        }))
    }

    /// Boards to go on with.
    fn start(&self, is_here: bool) -> Value {
        let here = |name: &Value| self.desk.session().is_some_and(|(own, _)| *name == own.as_str());
        let mut running = self.desk.call("sessions", Map::new()).unwrap_or_default()["sessions"].take();
        for session in running.as_array_mut().into_iter().flatten() {
            session["here"] = json!(here(&session["name"]));
        }
        let mut projects = self.desk.call("projects", Map::new()).unwrap_or_default()["projects"].take();
        let there = projects.as_array_mut().into_iter().flatten().filter(|project| project["trouble"].is_null());
        let boards: Vec<Value> = there.map(|project| json!({ "name": project["name"], "path": project["folder"] })).collect();
        json!({ "boards": boards, "running": running, "can_drop": is_here })
    }
}

/// Changes when the board file is another one or was saved again, and when parts of modules come or go.
fn version(files: &Drawn) -> String {
    let changed = std::fs::metadata(&files.pcb).and_then(|meta| meta.modified()).ok();
    let changed = changed.and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).unwrap_or_default();
    let inner: Vec<&str> = files.inner.iter().map(|part| part.reference.as_str()).collect();
    format!("{} {} {}", files.pcb.display(), changed.as_millis(), inner.join(" "))
}

/// The table of commands, for the page to make forms of. A caller from elsewhere gets those that he may give.
fn commands(is_here: bool) -> Value {
    let command = |command: &control::Command| {
        let arg = |arg: &control::Arg| {
            let choices = if let Kind::One(choices) = arg.kind { json!(choices) } else { Value::Null };
            let kind = format!("{:?}", arg.kind);
            let kind = kind.split('(').next().unwrap_or_default().to_lowercase();
            json!({ "name": arg.name, "about": arg.about, "needed": arg.needed, "kind": kind, "choices": choices })
        };
        json!({ "name": command.name, "word": command.word(), "about": command.about, "args": command.args.iter().filter(|arg| is_here || callers::takes(arg.name)).map(arg).collect::<Vec<_>>() })
    };
    all().iter().filter(|command| is_here || callers::offers(command)).map(command).collect()
}
