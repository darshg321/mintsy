//! The web page and its data.
use crate::artwork::Artwork;
use crate::geometry::{self, Geometry};
use crate::http::{Request, Response, reader};
use crate::runner::{Action, Handle, State};
use crate::usb;
use crate::video::Picture;
use crate::view;
use board::{BoardSpec, Ns};
use kicad::{Copper, Layout};
use serde_json::{Map, Value, json};
use std::io::{self, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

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
    ("/logic.js", JS, include_str!("../web/logic.js")),
    ("/icon.svg", SVG, include_str!("../web/icon.svg")),
];

/// The page draws ten times a second; numbers changing faster cannot be read.
const UPDATE_EVERY: Duration = Duration::from_millis(100);
const KEEP_ALIVE: Duration = Duration::from_secs(2);
/// Closes connections a browser left open.
const IDLE: Duration = Duration::from_secs(60);

pub struct Site {
    pub handle: Handle,
    pub layout: Layout,
    /// From `catalog::for_page`.
    pub library: Value,
    pub routing: Vec<Copper>,
    /// Filled in when `kicad-cli` is done; the page works without it.
    pub artwork: RwLock<Option<Artwork>>,
    pub camera: Option<Arc<Picture>>,
}

pub fn listen(listener: &TcpListener, site: &Arc<Site>) {
    for stream in listener.incoming().flatten() {
        let site = site.clone();
        std::thread::spawn(move || {
            let _ = serve(stream, &site); // the browser closed the connection
        });
    }
}

fn serve(stream: TcpStream, site: &Site) -> io::Result<()> {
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
        match request.path.as_str() {
            "/usb" if request.wants_websocket() => return usb::websocket(&request, output, &site.handle),
            "/events" => return events(&mut output, &site.handle),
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
            ("POST", "/act") if request.is_same_host() => match serde_json::from_slice::<Action>(&request.body) {
                Ok(action) => match self.handle.act(action) {
                    Ok(()) => Response::ok(JSON, "{}"),
                    Err(error) => Response::error(400, &error),
                },
                Err(error) => Response::error(400, &format!("not understood: {error}")),
            },
            ("POST", "/act") => Response::error(403, "not from this page"),
            _ => Response::error(405, "not supported"),
        }
    }

    fn get(&self, path: &str, request: &Request) -> Response {
        if let Some((_, kind, text)) = FILES.iter().find(|(name, ..)| *name == path) {
            return Response::ok(kind, *text);
        }
        match path {
            "/geometry.json" => json_response(&Geometry::new(&self.layout)),
            "/library.json" => Response::ok(JSON, self.library.to_string()),
            "/copper.json" => json_response(&self.copper(request.param("net").unwrap_or_default())),
            "/board.json" => {
                let state = self.handle.state();
                Response::ok(JSON, board_json(&state).to_string())
            }
            "/video.png" => {
                let view = view::of(&self.handle.state(), self.camera.as_ref());
                match view.render().png() {
                    Ok(png) => Response::ok("image/png", png),
                    Err(error) => Response::error(500, &error),
                }
            }
            "/capture.json" => self.capture(request),
            _ => {
                let name = path.strip_prefix("/art/").and_then(|p| p.strip_suffix(".svg"));
                let artwork = self.artwork.read().unwrap_or_else(PoisonError::into_inner);
                match name.and_then(|n| artwork.as_ref()?.layer(n)) {
                    Some(svg) => Response::ok(SVG, svg),
                    None => Response::error(404, "nothing here"),
                }
            }
        }
    }

    /// The routed copper of a net, with the nets a fault joined to it.
    fn copper(&self, net: &str) -> Vec<geometry::Piece> {
        let merged = &self.handle.state().merged_nets;
        let belongs = |copper: &&Copper| {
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
        geometry::pieces(&self.layout, self.routing.iter().filter(belongs))
    }

    fn capture(&self, request: &Request) -> Response {
        let nets: Vec<String> = request.query.iter().filter(|(k, _)| k == "net").map(|(_, v)| v.clone()).collect();
        let length = request.param("ms").and_then(|ms| ms.parse::<f64>().ok()).filter(|ms| *ms > 0.0 && *ms <= 1000.0);
        let Some(length) = length else { return Response::error(400, "the length must be 0 to 1000 ms") };
        if nets.is_empty() {
            return Response::error(400, "no nets chosen");
        }
        match self.handle.capture(nets, (length * 1e6) as Ns) {
            Ok(capture) => Response::ok(JSON, capture.to_string()),
            Err(error) => Response::error(400, &error),
        }
    }
}

fn json_response(value: &impl serde::Serialize) -> Response {
    match serde_json::to_vec(value) {
        Ok(body) => Response::ok(JSON, body),
        Err(error) => Response::error(500, &error.to_string()),
    }
}

/// What stays the same until the board is rebuilt.
fn board_json(state: &State) -> Value {
    let spec: &BoardSpec = &state.spec;
    json!({ "generation": state.generation, "spec": spec })
}

/// Server-sent events: the whole state first, then only what changed.
fn events(output: &mut TcpStream, handle: &Handle) -> io::Result<()> {
    output.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
    )?;
    let mut shown: Option<Arc<State>> = None;
    loop {
        let sequence = shown.as_ref().map_or(0, |s| s.sequence);
        let Some(state) = handle.next_state(sequence, KEEP_ALIVE) else {
            output.write_all(b":\n\n")?; // notices a closed page while the board is paused
            continue;
        };
        let update = update_json(&state, shown.as_deref());
        output.write_all(format!("data: {update}\n\n").as_bytes())?;
        shown = Some(state);
        std::thread::sleep(UPDATE_EVERY); // limits the rate; a newer state replaces this one meanwhile
    }
}

fn update_json(state: &State, before: Option<&State>) -> Value {
    let before = before.filter(|b| b.generation == state.generation);
    let volts: Vec<Value> = state.spec.nets.iter().map(|net| rounded(&state.describe["nets"][net.as_str()]["volts"])).collect();
    let empty = Map::new();
    let old_parts = before.and_then(|b| b.describe["parts"].as_object()).unwrap_or(&empty);
    let parts: Map<String, Value> = state.describe["parts"]
        .as_object()
        .unwrap_or(&empty)
        .iter()
        .filter(|(name, part)| old_parts.get(name.as_str()) != Some(part))
        .map(|(name, part)| (name.clone(), view::part_for_page(part)))
        .collect();
    let attitude = [state.attitude.roll, state.attitude.pitch, state.attitude.yaw].map(f64::to_degrees);
    let mut update = json!({
        "generation": state.generation,
        "ns": state.now,
        "running": state.running,
        "max_speed": state.max_speed,
        "ratio": state.ratio,
        "error": state.error,
        "notice": state.notice,
        "attitude": attitude,
        "usb": { "ready": state.usb_ready, "client": state.usb_client },
        "status": state.status,
        "volts": volts,
        "parts": parts,
        "video": view::path_json(state),
    });
    if before.is_none_or(|b| b.describe["findings"] != state.describe["findings"]) {
        update["findings"] = state.describe["findings"].clone();
    }
    update
}

fn rounded(volts: &Value) -> Value {
    volts.as_f64().map_or(Value::Null, |v| json!((v * 1000.0).round() / 1000.0))
}
