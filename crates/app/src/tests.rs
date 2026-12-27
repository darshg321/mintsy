//! The servers and the simulation thread together, with a stand-in board.
use crate::fake::FakeSim;
use crate::motion::Mount;
use crate::runner::{self, Action, Handle};
use crate::server::{self, Site};
use crate::sim::{Builder, Built};
use crate::usb;
use board::{BoardSpec, PartSpec, PinSpec};
use kicad::Layout;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::{Message, WebSocket};

const PATIENCE: Duration = Duration::from_secs(10);

fn spec(faults: &[String]) -> BoardSpec {
    let part = |reference: &str, model: &str, external: bool, pins: &[(&str, &str)]| PartSpec {
        reference: reference.into(),
        model: model.into(),
        external,
        pins: pins
            .iter()
            .map(|(name, net)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) })
            .collect(),
        ..PartSpec::default()
    };
    BoardSpec {
        name: "Bench".into(),
        nets: ["GND", "+BATT", "+5V", "VBUS", "/ICM_SCK", "/ICM_SDO", "/ICM_SDI", "/ICM_CS", "/MTR1"].map(String::from).to_vec(),
        parts: vec![
            part("U2", "ICM42688P", false, &[("SCLK", "/ICM_SCK"), ("SDO", "/ICM_SDO"), ("SDI", "/ICM_SDI"), ("CS", "/ICM_CS")]),
            part("BAT1", "Battery", true, &[("POS", "+BATT"), ("NEG", "GND")]),
            part("USB1", "UsbHost", true, &[("VBUS", "VBUS"), ("GND", "GND")]),
        ],
        faults: faults.to_vec(),
        ..BoardSpec::default()
    }
}

struct Bench {
    handle: Handle,
    page: SocketAddr,
    usb: SocketAddr,
}

impl Bench {
    fn start() -> Self {
        let builder: Builder = Box::new(|faults| {
            if faults.iter().any(|f| f == "nonsense") {
                return Err("fault 'nonsense' is not understood".into());
            }
            Ok(Built {
                sim: Box::new(FakeSim::new(spec(faults))),
                spec: spec(faults),
                merged_nets: BTreeMap::new(),
                notice: None,
            })
        });
        let options = runner::Options { faults: Vec::new(), max_speed: false, mount: Mount::default() };
        let handle = runner::spawn(builder, options).unwrap();
        handle.next_state(0, PATIENCE).unwrap();
        let site = Arc::new(Site {
            handle: handle.clone(),
            layout: Layout::default(),
            library: json!({ "U2": { "name": "ICM-42688-P" } }),
            routing: Vec::new(),
            artwork: RwLock::new(None),
            camera: None,
        });
        let listener = || TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let (page, port) = (listener(), listener());
        let bench = Self { handle: handle.clone(), page: page.local_addr().unwrap(), usb: port.local_addr().unwrap() };
        std::thread::spawn(move || server::listen(&page, &site));
        std::thread::spawn(move || usb::listen(&port, &handle));
        bench
    }

    /// Status and body.
    fn ask(&self, head: &str, body: &str) -> (u16, Vec<u8>) {
        let mut stream = connect(self.page);
        write!(
            stream,
            "{head} HTTP/1.1\r\nHost: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.page,
            body.len()
        )
        .unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).unwrap();
        let split = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let status = String::from_utf8_lossy(&answer[9..12]).parse().unwrap();
        (status, answer[split + 4..].to_vec())
    }
    fn get(&self, path: &str) -> (u16, Vec<u8>) {
        self.ask(&format!("GET {path}"), "")
    }
    fn json(&self, path: &str) -> Value {
        serde_json::from_slice(&self.get(path).1).unwrap()
    }
    fn volts(&self, net: &str) -> f64 {
        self.handle.state().describe["nets"][net]["volts"].as_f64().unwrap()
    }
    fn websocket(address: &str, origin: &str) -> tungstenite::Result<WebSocket<TcpStream>> {
        let mut request = address.into_client_request().unwrap();
        request.headers_mut().insert("Sec-WebSocket-Protocol", HeaderValue::from_static("binary"));
        request.headers_mut().insert("Origin", HeaderValue::from_str(origin).unwrap());
        let host = address.trim_start_matches("ws://").split('/').next().unwrap().parse().unwrap();
        match tungstenite::client(request, connect(host)) {
            Ok((socket, answer)) => {
                assert_eq!(answer.headers()["Sec-WebSocket-Protocol"], "binary", "browsers hang up without it");
                Ok(socket)
            }
            Err(tungstenite::HandshakeError::Failure(error)) => Err(error),
            Err(error) => panic!("{error}"),
        }
    }
}

fn connect(address: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect(address).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    stream
}

fn wait_for(what: &str, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < PATIENCE, "still waiting: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn echo(mut stream: &TcpStream, text: &[u8]) {
    stream.write_all(text).unwrap();
    let mut answer = vec![0; text.len()];
    stream.read_exact(&mut answer).unwrap();
    assert_eq!(answer, text);
}

#[test]
fn serves_the_page_and_its_data() {
    let bench = Bench::start();
    let (status, page) = bench.get("/");
    assert_eq!(status, 200);
    let page = String::from_utf8(page).unwrap();
    assert!(!page.contains("http://") && !page.contains("https://"), "the page works offline");
    for name in ["/app.js", "/board.js", "/controls.js", "/logic.js", "/style.css", "/icon.svg"] {
        assert_eq!(bench.get(name).0, 200, "{name}");
    }
    assert_eq!(bench.json("/board.json")["spec"]["name"], "Bench");
    assert_eq!(bench.json("/library.json")["U2"]["name"], "ICM-42688-P");
    assert_eq!(bench.get("/nothing").0, 404);
    assert_eq!(bench.get("/../Cargo.toml").0, 404);
    let (status, png) = bench.get("/video.png");
    assert_eq!((status, &png[1..4]), (200, &b"PNG"[..]));
}

#[test]
fn actions_reach_the_board_and_errors_come_back() {
    let bench = Bench::start();
    let act = |body: &Value| bench.ask("POST /act", &body.to_string());
    assert_eq!(act(&json!({ "do": "set", "part": "BAT1", "key": "volts", "value": 8.2 })).0, 200);
    wait_for("the new battery voltage", || (bench.volts("+BATT") - 8.2).abs() < 1e-9);
    let (status, text) = act(&json!({ "do": "set", "part": "U99", "key": "volts", "value": 1 }));
    assert_eq!((status, text.as_slice()), (400, &b"no part U99"[..]));
    assert_eq!(act(&json!({ "do": "dance" })).0, 400);

    let foreign =
        format!("POST /act HTTP/1.1\r\nHost: {}\r\nOrigin: https://example.com\r\nConnection: close\r\nX: ", bench.page);
    let mut stream = connect(bench.page);
    write!(stream, "{foreign}\r\nContent-Length: 0\r\n\r\n").unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
}

#[test]
fn faults_rebuild_the_board_and_keep_the_settings() {
    let bench = Bench::start();
    bench.handle.act(Action::Set { part: "BAT1".into(), key: "volts".into(), value: json!(7.9) }).unwrap();
    let before = bench.handle.state().generation;
    bench.handle.act(Action::Restart { faults: vec!["cut U2.1".into()] }).unwrap();
    wait_for("the rebuilt board", || bench.handle.state().generation > before);
    assert_eq!(bench.json("/board.json")["spec"]["faults"], json!(["cut U2.1"]));
    assert!((bench.volts("+BATT") - 7.9).abs() < 1e-9);
    let error = bench.handle.act(Action::Restart { faults: vec!["nonsense".into()] }).unwrap_err();
    assert!(error.contains("not understood"));
    bench.handle.act(Action::Restart { faults: Vec::new() }).unwrap();
    assert!(bench.handle.state().error.is_none());
}

#[test]
fn power_cycle_takes_every_supply_away_for_a_moment() {
    let bench = Bench::start();
    bench.handle.act(Action::PowerCycle).unwrap();
    wait_for("power off", || bench.volts("+BATT") == 0.0 && bench.volts("VBUS") == 0.0);
    wait_for("power on", || bench.volts("+BATT") > 7.0 && bench.volts("VBUS") > 4.0);
}

#[test]
fn keeps_to_real_time_and_pauses() {
    let bench = Bench::start();
    let (wall, from) = (Instant::now(), bench.handle.state().now);
    wait_for("some simulated time", || bench.handle.state().now > from + 300_000_000);
    assert!(wall.elapsed() > Duration::from_millis(250), "ran ahead of the clock");
    bench.handle.act(Action::Run { on: false }).unwrap();
    wait_for("the pause", || !bench.handle.state().running);
    let paused = bench.handle.state().now;
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(bench.handle.state().now, paused);
    bench.handle.act(Action::Speed { max: true }).unwrap();
    bench.handle.act(Action::Run { on: true }).unwrap();
    wait_for("more than real time", || bench.handle.state().now > paused + 5_000_000_000);
}

#[test]
fn events_send_everything_once_and_then_changes() {
    let bench = Bench::start();
    let mut stream = connect(bench.page);
    write!(stream, "GET /events HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let mut lines =
        BufReader::new(stream).lines().map(Result::unwrap).filter_map(|l| l.strip_prefix("data: ").map(str::to_owned));
    let mut next = || -> Value { serde_json::from_str(&lines.next().unwrap()).unwrap() };
    let first = next();
    assert_eq!(first["volts"].as_array().unwrap().len(), 9);
    assert!(first["parts"]["BAT1"].is_object() && first["findings"].is_array());
    let second = next();
    assert!(second["ns"].as_u64() > first["ns"].as_u64());
    assert!(second["parts"]["BAT1"].is_null() && second["findings"].is_null(), "unchanged");
}

#[test]
fn records_edges_and_bytes() {
    let bench = Bench::start();
    let capture = bench.json("/capture.json?ms=2&net=%2FICM_SCK&net=%2FICM_SDO&net=%2FICM_CS");
    let rows = capture["rows"].as_array().unwrap();
    assert_eq!(rows.iter().map(|r| r["net"].as_str().unwrap()).collect::<Vec<_>>(), ["/ICM_SCK", "/ICM_SDO", "/ICM_CS"]);
    // 8 kHz gyro reads of 13 bytes, 16 clock edges per byte
    assert!(rows[0]["edges"].as_array().unwrap().len() > 14 * 13 * 16);
    assert!(rows[1]["notes"].as_array().unwrap().len() > 14 * 13);
    assert!(rows[2]["edges"].as_array().unwrap().len() > 28);
    assert_eq!(bench.get("/capture.json?ms=2&net=nope").0, 400);
    assert_eq!(bench.get("/capture.json?ms=0&net=GND").0, 400);
}

#[test]
fn usb_port_over_tcp_newest_client_wins() {
    let bench = Bench::start();
    let first = connect(bench.usb);
    echo(&first, b"$M<\x00\x01\x01");
    let second = connect(bench.usb);
    echo(&second, b"#\r\n");
    assert_eq!((&first).read(&mut [0; 8]).unwrap(), 0, "the first client was let go");
    drop(second);
    wait_for("a free port", || !bench.handle.state().usb_client);
    echo(&connect(bench.usb), b"again");
}

#[test]
fn usb_port_over_websocket_for_the_betaflight_app() {
    let bench = Bench::start();
    // The app connects to the serial port's own number; /usb on the page's port does the same.
    for address in [format!("ws://{}", bench.usb), format!("ws://{}/usb", bench.page)] {
        let mut socket = Bench::websocket(&address, "https://app.betaflight.com").unwrap();
        socket.send(Message::binary(&b"$M<\x00\x01\x01"[..])).unwrap();
        assert_eq!(socket.read().unwrap(), Message::binary(&b"$M<\x00\x01\x01"[..]));
        socket.close(None).unwrap();
        while socket.read().is_ok() {}
    }
    assert!(Bench::websocket(&format!("ws://{}", bench.usb), "https://example.com").is_err());
}
