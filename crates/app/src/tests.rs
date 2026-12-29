//! The three ways to the table of commands, on a small board that is written down as a netlist (`tests/demo`).
use crate::files::Shelf;
use crate::page::{FILES, Site, serve};
use crate::{cli, mcp};
use control::{Desk, Keep};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(60);

/// A copy of the demo board that a test may add files to. Goes away with the test.
struct Demo(PathBuf);

impl Demo {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("boardsim-demo-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/demo/demo.net");
        std::fs::copy(demo, folder.join("demo.net")).unwrap();
        std::fs::write(folder.join("blink.bin"), blinker()).unwrap();
        Self(folder)
    }
    fn file(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
}
impl Drop for Demo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Toggles PA0 of an STM32F405 as fast as eight instructions allow, after switching on the clock of port A.
fn blinker() -> Vec<u8> {
    let code: [u16; 14] = [
        0x4806, // ldr r0, =RCC_AHB1ENR
        0x2101, // movs r1, #1
        0x6001, // str r1, [r0]
        0x4806, // ldr r0, =GPIOA_MODER
        0x4A06, // ldr r2, =0xA8000001
        0x6002, // str r2, [r0]
        0x4A06, // ldr r2, =0x00010000 (BSRR, reset PA0)
        0x6181, // loop: str r1, [r0, #0x18]
        0xBF00, 0xBF00, 0x6182, // str r2, [r0, #0x18]
        0xBF00, 0xE7F9, // b loop
        0xBF00,
    ];
    let mut image = Vec::new();
    image.extend(0x2000_1000_u32.to_le_bytes());
    image.extend(0x0800_0009_u32.to_le_bytes());
    image.extend(code.iter().flat_map(|half| half.to_le_bytes()));
    for word in [0x4002_3830_u32, 0x4002_0000, 0xA800_0001, 0x0001_0000] {
        image.extend(word.to_le_bytes());
    }
    image
}

/// An agent that knows nothing but the protocol.
struct Agent {
    desk: Arc<Desk>,
    id: u64,
}

impl Agent {
    fn new() -> Self {
        control::keep_apart();
        linked::register();
        Self { desk: Desk::new(Keep::Here, None), id: 0 }
    }
    fn ask(&mut self, method: &str, params: &Value) -> Value {
        self.id += 1;
        let request = json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params });
        let mut output = Vec::new();
        mcp::serve(&self.desk, format!("{request}\n").as_bytes(), &mut output).unwrap();
        let mut reply: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(reply["id"], self.id);
        reply["result"].take()
    }
    fn tool(&mut self, name: &str, arguments: &Value) -> Result<Value, String> {
        let result = self.ask("tools/call", &json!({ "name": name, "arguments": arguments }));
        let text = result["content"][0]["text"].as_str().unwrap();
        if result["isError"] == true { Err(text.to_owned()) } else { Ok(serde_json::from_str(text).unwrap()) }
    }
    fn must(&mut self, name: &str, arguments: &Value) -> Value {
        self.tool(name, arguments).unwrap_or_else(|error| panic!("{name} {arguments}: {error}"))
    }
}

/// From a board that nobody has prepared to a judgement, through MCP only.
#[test]
fn an_agents_journey() {
    let demo = Demo::new("journey");
    let mut agent = Agent::new();
    let hello =
        agent.ask("initialize", &json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t" } }));
    assert_eq!((&hello["protocolVersion"], &hello["serverInfo"]["name"]), (&json!("2025-06-18"), &json!("boardsim")));
    let tools = agent.ask("tools/list", &json!({}));
    assert!(tools["tools"].as_array().unwrap().iter().all(|tool| tool["inputSchema"]["type"] == "object"));

    // it does not know the way yet, and every answer says what to do next
    assert!(agent.tool("load", &json!({ "board": demo.file("nothing.kicad_sch") })).unwrap_err().contains("nothing.kicad_sch"));
    // nobody but the user says where the project of a board is
    let refused = agent.tool("load", &json!({ "board": demo.file("demo.net") })).unwrap_err();
    assert!(refused.contains("no project yet") && refused.contains("`project`") && refused.contains("`temporary`"), "{refused}");
    let planned = agent.must("project_plan", &json!({ "board": demo.file("demo.net"), "folder": demo.0 }));
    assert_eq!((&planned["folder"], &planned["is_new"]), (&json!(demo.0.join("demo")), &json!(true)), "{planned}");
    assert!(!demo.0.join("demo").exists());
    let board = agent.must("load", &json!({ "board": demo.file("demo.net"), "project": demo.0, "paused": true }));
    assert_eq!((&board["project"]["folder"], &board["is_new_project"]), (&planned["folder"], &json!(true)));
    let missing = &board["library_lacks"]["missing"];
    assert_eq!(
        (&missing[0]["parts"], &missing[0]["value"], missing.as_array().unwrap().len()),
        (&json!(["U3"]), &json!("XY1234"), 1)
    );
    let next = board["next"].as_array().unwrap();
    assert!(
        next[0].as_str().unwrap().contains("does not have U3") && next[1].as_str().unwrap().contains("`program`"),
        "{next:?}"
    );
    // its USB socket has a cable without anybody saying so; pulled out, nothing supplies the board
    assert_eq!(board["processors"]["U1"]["state"], "starting");
    let controls = agent.must("controls", &json!({}));
    assert_eq!((&controls["controls"][0]["part"], &controls["controls"][0]["is"]), (&json!("SW1"), &json!("button")));
    assert_eq!((&controls["plugs"][0]["at"], &controls["plugs"][0]["plugged_in"]), (&json!(["J1"]), &json!(true)));
    let pulled = agent.must("unplug", &json!({ "part": "J1" }));
    assert!(pulled["changed"]["volts"]["+3V3"]["was"].as_f64().unwrap() > 3.2, "{pulled}");
    assert_eq!(agent.must("state", &json!({}))["processors"]["U1"]["state"], "no power");
    let dead = agent.must("measure", &json!({ "at": "+3V3" }));
    assert!(dead["volts"].is_null() && dead["note"].as_str().unwrap().contains("floating"), "{dead}");

    // the part that the library lacks: an entry next to the board is enough
    std::fs::create_dir_all(demo.0.join("library/sensors/xy1234")).unwrap();
    std::fs::write(
        demo.0.join("library/sensors/xy1234/part.toml"),
        "name = \"XY1234\"\ndescription = \"A thermometer nobody knows\"\nstatus = \"assumed\"\nmodel = \"Resistor\"\n\
         params = { ohms = 1000 }\n\n[[package]]\nfootprint = [\"*SOIC-8*\"]\npads = { 1 = \"1\", 4 = \"2\" }\n\n\
         [[match]]\nwhen = [{ id = [\"XY1234*\"] }]\n",
    )
    .unwrap();
    agent.must("reset", &json!({}));
    assert_eq!(agent.must("board", &json!({}))["library_lacks"]["missing"], json!([]));

    // supply and program
    let plugs = agent.must("plugs", &json!({}));
    assert!(plugs["models_and_their_wires"]["UsbHost"].as_array().unwrap().contains(&json!("VBUS")));
    let wires = json!({ "VBUS": "J1.A4", "GND": "J1.A1", "DP": "J1.A6", "DM": "J1.A7", "CC": "J1.A5" });
    assert!(
        agent
            .tool("plug", &json!({ "part": "PC1", "model": "UsbHost", "wires": { "PLUS": "J1.A4" } }))
            .unwrap_err()
            .contains("VBUS")
    );
    agent.must("plug", &json!({ "part": "PC1", "model": "UsbHost", "wires": wires }));
    assert!(agent.tool("program", &json!({ "processor": "U2", "file": demo.file("blink.bin") })).unwrap_err().contains("U1 can"));
    agent.must("program", &json!({ "processor": "U1", "file": demo.file("blink.bin") }));

    // it runs: 3.3 V, and the LED as fast as the program toggles it, a turn of some 15 cycles at 16 MHz
    let ran = agent.must("run", &json!({ "seconds": 0.05 }));
    assert_eq!((&ran["time"], &ran["trouble"]), (&json!(0.05), &Value::Null));
    let volts = agent.must("measure", &json!({ "at": "U1.VDD" }))["volts"].as_f64().unwrap();
    assert!((volts - 3.3).abs() < 0.07, "{volts}");
    assert_eq!(agent.must("state", &json!({}))["processors"]["U1"]["state"], "running");
    let logic = agent.must("capture", &json!({ "nets": ["/LED"], "seconds": 0.0002 }));
    let hertz = logic["nets"][0]["rises_per_second"].as_f64().unwrap();
    assert!((0.7e6..2.5e6).contains(&hertz), "{logic}");

    // hands and instruments
    assert_eq!(agent.must("measure", &json!({ "at": "/BUTTON" }))["volts"], json!(volts));
    let scope = json!({ "nets": ["/BUTTON"], "seconds": 0.02, "samples": 20, "full": true });
    let pressed = agent.must("press", &json!({ "part": "SW1", "ms": 20 }));
    assert!(pressed["while_pressed"]["volts"]["/BUTTON"]["is"].as_f64().unwrap() < 0.01, "{pressed}");
    assert_eq!(pressed["after_release"], "as before");
    agent.must("hold", &json!({ "part": "SW1" }));
    assert!(agent.must("scope", &scope)["nets"][0]["highest"].as_f64().unwrap() < 0.01);
    // no time passes for somebody who does not want to wait, so there is nothing to tell either
    let before = agent.must("state", &json!({}))["time"].clone();
    let released = agent.must("release", &json!({ "part": "SW1", "react": 0 }));
    assert_eq!((&released["time"], released.get("changed")), (&before, None));
    assert!(agent.tool("press", &json!({ "part": "U1" })).unwrap_err().contains("there are: SW1"));
    assert!(agent.tool("switch", &json!({ "part": "SW1" })).unwrap_err().contains("push button"));
    assert_eq!(agent.must("scope", &scope)["nets"][0]["volts"].as_array().unwrap().len(), 20);
    assert!(agent.tool("set", &json!({ "part": "SW1", "key": "open", "value": 1 })).unwrap_err().contains("closed"));

    // where the power goes: what the cable delivers is what the parts take, here 33 mA through the button, 5 mA for the AMS1117 itself, 5 mA for
    // an STM32F405 at 16 MHz, 3.3 mA for U3, which its entry above makes a resistor of 1 kohm, and 1.2 mA for the LED while it is lit
    agent.must("fault", &json!({ "fault": "value R2 100" }));
    agent.must("hold", &json!({ "part": "SW1" }));
    let power = agent.must("consumption", &json!({ "full": true }));
    let (supply, taken) = (&power["supplies"][0], power["watts_in_all_parts"].as_f64().unwrap());
    assert_eq!(supply["part"], "PC1");
    let wanted = 5.0 * 0.0463; // from 5 V, whatever the regulator turns into heat
    assert!((supply["watts"].as_f64().unwrap() / wanted - 1.0).abs() < 0.1, "{power}");
    assert!((supply["watts"].as_f64().unwrap() - taken).abs() < 0.02 * taken + 1e-4, "{power}");
    let regulator = agent.must("measure", &json!({ "at": "U2" }));
    assert!(regulator["watts"].as_f64().unwrap() > 0.0 && regulator["celsius"].as_f64().unwrap() >= 25.0, "{regulator}");
    let pin = agent.must("measure", &json!({ "at": "U2.OUT" }));
    assert!(pin["amps"].as_f64().unwrap() < 0.0 && pin["volts"].as_f64().unwrap() > 3.2, "current comes out of it: {pin}");
    assert!(agent.tool("measure", &json!({ "at": "U2", "against": "GND" })).unwrap_err().contains("U2.1"));
    // nobody knows what the chip U3 takes, and that is said instead of shown as nothing
    assert!(power["not_counted"].as_str().unwrap().ends_with(": U3"), "{power}");
    assert!(agent.must("measure", &json!({ "at": "U3" }))["note"].as_str().unwrap().contains("no figure"));
    agent.must("release", &json!({ "part": "SW1" }));
    agent.must("repair", &json!({}));

    // it breaks something, reads what is wrong with which net, and repairs it
    let broken = agent.must("fault", &json!({ "fault": "short +3V3 GND" }));
    assert_eq!(broken["faults"], json!(["short +3V3 GND"]));
    agent.must("run", &json!({ "seconds": 0.05 }));
    let findings = agent.must("findings", &json!({}));
    let shorted =
        |f: &Value| f["severity"] == "error" && f["kind"] == "power" && f["parts"].as_array().unwrap().contains(&json!("U2"));
    assert!(findings["findings"].as_array().unwrap().iter().any(shorted), "{findings}");
    assert_eq!(agent.must("state", &json!({}))["processors"]["U1"]["state"], "no power");
    agent.must("repair", &json!({}));
    agent.must("run", &json!({ "seconds": 0.05 }));
    let findings = agent.must("findings", &json!({}));
    assert!(findings["findings"].as_array().unwrap().iter().all(|f| f["severity"] != "error"), "{findings}");

    // tomorrow it goes on with what is plugged in, programmed and broken today
    agent.must("fault", &json!({ "fault": "value R2 100" }));
    agent.must("run", &json!({ "seconds": 0.05 }));
    let capture = agent.must("capture", &json!({ "nets": ["/LED"], "seconds": 0.0002 }));
    assert!(Path::new(capture["file"].as_str().unwrap()).starts_with(demo.0.join("demo/recordings")), "{capture}");
    agent.must("project_view", &json!({ "set": { "zoom": 2.5 } }));
    agent.must("stop", &json!({}));
    let projects = agent.must("projects", &json!({}));
    let mine = projects["projects"].as_array().unwrap().iter().find(|project| project["folder"] == planned["folder"]).unwrap();
    assert!(mine["last_run"]["seconds"].as_f64().unwrap() > 0.0 && mine["running"].is_null(), "{mine}");
    // found by the drawing it was made from, and by its name
    let board = agent.must("load", &json!({ "board": demo.file("demo.net"), "paused": true }));
    assert_eq!((&board["faults"], &board["plugs"]["PC1"]), (&json!(["value R2 100"]), &json!("UsbHost")), "{board}");
    assert_eq!((&board["is_new_project"], &board["view"]["zoom"]), (&json!(false), &json!(2.5)));
    let recordings = agent.must("recordings", &json!({}));
    let levels = recordings["recordings"].as_array().unwrap().iter().find(|own| own["kind"] == "levels").unwrap();
    let shown = agent.must("recording", &json!({ "name": levels["name"] }));
    assert!(shown["nets"][0]["edge_list"].as_array().is_some_and(|edges| edges.len() > 100), "{shown}");
    agent.must("run", &json!({ "seconds": 0.05 }));
    assert_eq!(agent.must("state", &json!({}))["processors"]["U1"]["state"], "running");
    agent.must("stop", &json!({}));
    let left = agent.must("sessions", &json!({}));
    // other tests in this program have boards of their own there
    assert!(left["sessions"].as_array().unwrap().iter().all(|session| session["name"] != board["name"]), "{left}");
}

/// Somebody else's board must not feel what was meant for one that has been switched off.
#[test]
fn a_board_that_is_off_is_not_replaced_by_another() {
    let demo = Demo::new("gone");
    let load = |agent: &mut Agent, name: &str| {
        agent.must("load", &json!({ "board": demo.file("demo.net"), "paused": true, "name": name, "temporary": true }))
    };
    let (mut mine, mut other) = (Agent::new(), Agent::new());
    load(&mut mine, "test-gone-mine");
    load(&mut other, "test-gone-other");
    mine.must("stop", &json!({}));
    for (tool, given) in [("stop", json!({})), ("press", json!({ "part": "SW1" })), ("state", json!({}))] {
        let error = mine.tool(tool, &given).unwrap_err();
        assert!(error.contains("test-gone-mine has been switched off") && error.contains("`use`"), "{tool}: {error}");
    }
    assert_eq!(other.must("state", &json!({}))["time"], 0.0, "nobody has touched it");
    // on purpose it goes
    mine.must("use", &json!({ "name": "test-gone-other" }));
    mine.must("press", &json!({ "part": "SW1", "ms": 1, "react": 0 }));
    other.must("stop", &json!({}));
}

// ---- the page --------------------------------------------------------------------------------------------------
struct Bench {
    page: SocketAddr,
    desk: Arc<Desk>,
    _demo: Demo,
}

impl Bench {
    fn new(name: &str) -> Self {
        control::keep_apart();
        linked::register();
        let demo = Demo::new(name);
        let file = "[board]\nname = \"demo\"\nschematic = \"demo.net\"\n[program.U1]\nfile = \"blink.bin\"\n\
                    [plugs.PC1]\nmodel = \"UsbHost\"\n\
                    wires = { VBUS = \"J1.A4\", GND = \"J1.A1\", DP = \"J1.A6\", DM = \"J1.A7\", CC = \"J1.A5\" }\n";
        std::fs::write(demo.0.join("board.toml"), file).unwrap();
        let desk = Desk::new(Keep::Here, None);
        let name = format!("test-{}-{name}", std::process::id());
        let given = json!({ "board": demo.file("board.toml"), "name": name, "temporary": true });
        desk.call("load", given.as_object().unwrap().clone()).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let page = listener.local_addr().unwrap();
        let site = Arc::new(Site { desk: desk.clone(), drawing: Mutex::default(), shelf: Shelf::new(demo.0.join("state")) });
        std::thread::spawn(move || serve(&listener, &site));
        Self { page, desk, _demo: demo }
    }
    /// Status and body.
    fn ask(&self, head: &str, more: &str, body: &str) -> (u16, Vec<u8>) {
        let mut stream = TcpStream::connect(self.page).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        write!(stream, "{head} HTTP/1.1\r\n{more}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        let mut answer = Vec::new();
        stream.read_to_end(&mut answer).unwrap();
        let split = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (String::from_utf8_lossy(&answer[9..12]).parse().unwrap(), answer[split + 4..].to_vec())
    }
    fn get(&self, path: &str) -> (u16, Vec<u8>) {
        self.ask(&format!("GET {path}"), &format!("Host: {}\r\n", self.page), "")
    }
    fn json(&self, path: &str) -> Value {
        serde_json::from_slice(&self.get(path).1).unwrap()
    }
    fn call(&self, command: &str, given: &Value) -> Result<Value, String> {
        let (status, body) = self.ask(&format!("POST /api/{command}"), &format!("Host: {}\r\n", self.page), &given.to_string());
        if status == 200 { Ok(serde_json::from_slice(&body).unwrap()) } else { Err(String::from_utf8(body).unwrap()) }
    }
}
impl Drop for Bench {
    fn drop(&mut self) {
        let _ = self.desk.call("stop", Map::new());
    }
}

/// A feature that is missing in one of the three would be a mistake.
#[test]
fn command_line_agents_and_page_offer_the_same() {
    let table: BTreeSet<String> = control::commands::all().iter().map(control::Command::word).collect();
    let names = |list: &Value, key: &str| -> BTreeSet<String> {
        list.as_array().unwrap().iter().map(|entry| entry[key].as_str().unwrap().to_owned()).collect()
    };
    let tools = Agent::new().ask("tools/list", &json!({}));
    assert_eq!(names(&tools["tools"], "name"), table);
    let bench = Bench::new("same");
    let page = bench.json("/commands.json");
    assert_eq!(names(&page, "word"), table);
    let help = cli::overview();
    for (command, tool) in control::commands::all().iter().zip(tools["tools"].as_array().unwrap()) {
        assert!(help.contains(&format!("  {} ", command.name)), "{}", command.name);
        // and each of them takes the same arguments
        let own: BTreeSet<&str> = command.args.iter().map(|arg| arg.name).collect();
        let tool: BTreeSet<&str> = tool["inputSchema"]["properties"].as_object().unwrap().keys().map(String::as_str).collect();
        let page = page.as_array().unwrap().iter().find(|entry| entry["name"] == command.name).unwrap();
        let page: BTreeSet<&str> = page["args"].as_array().unwrap().iter().map(|arg| arg["name"].as_str().unwrap()).collect();
        assert_eq!((&own, &own), (&tool, &page), "{}", command.name);
    }
}

#[test]
fn the_page_has_its_data_and_carries_commands() {
    let bench = Bench::new("data");
    let (status, page) = bench.get("/");
    assert_eq!(status, 200);
    let page = String::from_utf8(page).unwrap();
    assert!(!page.contains("http://") && !page.contains("https://"), "the page works offline");
    let board = bench.json("/board.json");
    assert_eq!(board["spec"]["name"], "demo");
    assert_eq!(board["supplies"], json!(["+3V3", "VBUS"]));
    assert!(board["settings"]["SW1"][0]["key"] == "closed" && board["settings"]["U2"].is_null());
    assert_eq!(bench.get("/nothing").0, 404);
    assert_eq!(bench.get("/../Cargo.toml").0, 404);

    assert_eq!(bench.call("pause", &json!({})).unwrap()["running"], false);
    assert!(bench.call("measure", &json!({ "at": "VBUS" })).unwrap()["volts"].as_f64().unwrap() > 4.5);
    assert!(bench.call("dance", &json!({})).unwrap_err().contains("no command dance"));

    // without a board file there is no drawing, and the page makes one of the schematic
    assert_eq!(bench.get("/drawing.json").0, 404);
    let start = bench.json("/start.json");
    assert!(start["boards"].is_array() && start["running"].as_array().unwrap().iter().any(|session| session["here"] == true));
    let folder = format!("{}/", env!("CARGO_MANIFEST_DIR"));
    let found = bench.json(&format!("/files.json?in={folder}"));
    assert!(found.as_array().unwrap().contains(&json!(format!("{folder}web/"))));

    // what somebody else's page must not do: press buttons here, or pass for this one under a name of its own
    let foreign = format!("Host: {}\r\nOrigin: https://example.com\r\n", bench.page);
    assert_eq!(bench.ask("POST /api/pause", &foreign, "{}").0, 403);
    assert_eq!(bench.ask("POST /drop?name=1&path=a.kicad_pcb", &foreign, "x").0, 403);
    assert_eq!(bench.ask("GET /board.json", "Host: evil.example.com\r\n", "").0, 403);
}

/// The page answers in the whole Tailscale network without a password: from there a board can be used, this computer cannot.
#[test]
fn another_computer_can_use_the_board_but_not_this_computer() {
    let bench = Bench::new("elsewhere");
    // what a proxy on this computer adds for a caller from elsewhere
    let phone = format!("Host: {}\r\nX-Forwarded-For: 100.101.102.103\r\n", bench.page);
    let ask = |command: &str, given: &Value| {
        let (status, body) = bench.ask(&format!("POST /api/{command}"), &phone, &given.to_string());
        (status, String::from_utf8(body).unwrap())
    };
    let written = |name: &str| std::env::temp_dir().join(format!("boardsim-elsewhere-{}-{name}", std::process::id()));
    let (made, saved) = (written("exec"), written("vcd"));
    for name in ["exec", "EXEC", "ex%65c", "program", "exec_read"] {
        let given = json!({ "board": "x", "program": ["touch", made], "processor": "U1", "file": "/etc/hostname", "into": "U1" });
        let (status, says) = ask(name, &given);
        assert!(
            status == 400 && (says.contains("only on the computer") || says.contains("no command")),
            "{name}: {status} {says}"
        );
    }
    let (status, says) = ask("capture", &json!({ "nets": ["/LED"], "seconds": 0.0001, "file": saved }));
    assert!(status == 400 && says.contains("writes to the disk"), "{says}");
    // a card writes its contents where it is told, starts with what it is told, and a keyboard types into the computer that it is plugged into
    let card = |image: &str| json!({ "part": "CARD1", "model": "MicroSd", "at": "J1", "params": { "image": image } });
    for (name, given, why) in [
        ("set", json!({ "part": "U1", "key": "save", "value": saved }), "writes to the disk"),
        ("plug", card("/etc/hostname"), "names a file"),
        ("plug", card(".."), "names a file"),
        ("usb connect", json!({}), "only on the computer"),
    ] {
        let (status, says) = ask(name.replace(' ', "_").as_str(), &given);
        assert!(status == 400 && says.contains(why), "{name}: {status} {says}");
    }
    assert!(!made.exists() && !saved.exists());
    assert_eq!(bench.ask("POST /drop?name=1&path=board.toml", &phone, "x").0, 403);
    // everything that a hand and a meter do goes on working, and the page does not offer the rest
    assert_eq!(ask("capture", &json!({ "nets": ["/LED"], "seconds": 0.0001 })).0, 200);
    assert_eq!(ask("hold", &json!({ "part": "SW1", "react": 0 })).0, 200);
    let (_, offered) = bench.ask("GET /commands.json", &phone, "");
    let offered: Value = serde_json::from_slice(&offered).unwrap();
    let is_offered = |name: &str| offered.as_array().unwrap().iter().any(|command| command["name"] == name);
    assert!(is_offered("press") && !is_offered("exec") && !is_offered("program"));
    assert!(offered.as_array().unwrap().iter().flat_map(|c| c["args"].as_array().unwrap()).all(|arg| arg["name"] != "file"));
    // here nothing is refused
    bench.call("capture", &json!({ "nets": ["/LED"], "seconds": 0.0001, "file": saved })).unwrap();
    assert!(saved.exists());
    let _ = std::fs::remove_file(saved);
}

/// Every file of the page is part of the program, and together they stay small.
#[test]
fn the_page_is_whole_and_small() {
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
    for entry in std::fs::read_dir(web).unwrap().map(Result::unwrap).filter(|entry| entry.path().is_file()) {
        let name = entry.file_name().into_string().unwrap();
        let served = if name == "index.html" { "/".to_owned() } else { format!("/{name}") };
        assert!(FILES.iter().any(|(path, ..)| *path == served), "{name} is not served");
    }
    let size: usize = FILES.iter().map(|(.., text)| text.len()).sum();
    assert!(size < 160_000, "{size} bytes");
    let strange = |text: &str| text.replace("http://www.w3.org/2000/svg", "").contains("//cdn") || text.contains("@import");
    assert!(FILES.iter().all(|(.., text)| !strange(text)), "it needs nothing from elsewhere");
}

#[test]
fn events_send_everything_once_and_then_changes() {
    let bench = Bench::new("events");
    let mut stream = TcpStream::connect(bench.page).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    write!(stream, "GET /events HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
    let lines = BufReader::new(stream).lines().map(Result::unwrap);
    let mut lines = lines.filter_map(|line| line.strip_prefix("data: ").map(str::to_owned));
    let mut next = || -> Value { serde_json::from_str(&lines.next().unwrap()).unwrap() };
    let first = next();
    let nets = bench.json("/board.json")["spec"]["nets"].as_array().unwrap().len();
    assert_eq!(first["volts"].as_array().unwrap().len(), nets);
    assert!(first["parts"]["U2"].is_object() && first["findings"].is_array());
    let second = next();
    assert!(second["ns"].as_u64() > first["ns"].as_u64());
    assert!(second["parts"]["R3"].is_null() && second["findings"].is_null(), "unchanged");
    // built again: everything once more
    assert!(second["board"].is_null() && second["volts"].as_array().is_none_or(|volts| volts.len() < nets / 2), "{second}");
    let given = json!({ "fault": "remove R1" });
    bench.call("fault", &given).unwrap();
    let again = std::iter::repeat_with(next).find(|update| update["board"].is_string()).unwrap();
    assert!(again["parts"]["U2"].is_object() && again["parts"]["R1"].is_null());
}

/// The scripts of the page, with node and a stand-in for the browser's document. Skipped where there is no node.
#[test]
fn the_page_runs() {
    let folders = std::env::var_os("PATH").map_or_default(|path| std::env::split_paths(&path).collect::<Vec<_>>());
    let home = std::env::home_dir().unwrap_or_default().join(".local/node/bin");
    let Some(node) = folders.into_iter().chain([home]).map(|folder| folder.join("node")).find(|node| node.is_file()) else {
        return testbench::missing("node, which runs the scripts of the page");
    };
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
    let bench = Bench::new("runs");
    let page = || format!("http://{}", bench.page).into();
    let runs: [(&str, Vec<std::ffi::OsString>); 4] = [
        ("test/model.mjs", vec![web.join("model.js").into()]),
        ("../../online/tests/worker.mjs", Vec::new()),
        ("test/run.mjs", vec![page(), "phone".into()]),
        ("test/run.mjs", vec![page()]), // switches the board off at the end
    ];
    for (script, arguments) in runs {
        let run = std::process::Command::new(&node).arg(web.join(script)).args(&arguments).output().unwrap();
        let printed = [run.stdout, run.stderr].concat();
        assert!(run.status.success(), "{script} {arguments:?}: {}", String::from_utf8_lossy(&printed));
    }
}
