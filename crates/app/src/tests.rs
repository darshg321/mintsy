//! The two ways to the table of commands, on a small board that is written down as a netlist (`tests/demo`).
use crate::{cli, mcp};
use control::{Desk, Keep};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
        Self { desk: Desk::new(Keep::Here), id: 0 }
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

/// A feature that is missing in one of the two would be a mistake.
#[test]
fn command_line_and_agents_offer_the_same() {
    let tools = Agent::new().ask("tools/list", &json!({}));
    let (tools, help) = (tools["tools"].as_array().unwrap(), cli::overview());
    assert_eq!(tools.len(), control::commands::all().len());
    for (command, tool) in control::commands::all().iter().zip(tools) {
        assert_eq!(tool["name"], command.word());
        assert!(help.contains(&format!("  {} ", command.name)), "{}", command.name);
        // and each of them takes the same arguments
        let own: BTreeSet<&str> = command.args.iter().map(|arg| arg.name).collect();
        let tool: BTreeSet<&str> = tool["inputSchema"]["properties"].as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(own, tool, "{}", command.name);
    }
}
