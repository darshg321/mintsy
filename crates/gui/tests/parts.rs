//! What a person does with parts in the app: one that the library lacks, a value that the drawing does not say, and something new in a connector.
#![allow(clippy::unwrap_used)]
mod bench;
use bench::{Bench, CTRL, volts};
use eframe::egui;
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, pos2};
use egui_kittest::kittest::Queryable as _;
use gui::stage::Thing;
use serde_json::json;

/// A regulator that nobody knows, and one of the library.
const MYSTERY: (&str, &str) = ("XQ9114", "Mystery:XQ9114");
const KNOWN: (&str, &str) = ("AP2112K-3.3", "Regulator_Linear:AP2112K-3.3");

/// A socket for 5 V, a regulator, a crystal without a frequency, a button.
fn netlist((regulator, symbol): (&str, &str)) -> String {
    let part = |name: &str, value: &str, footprint: &str, symbol: &str| {
        let (library, symbol) = symbol.split_once(':').unwrap();
        format!(
            "(comp (ref \"{name}\") (value \"{value}\") (footprint \"{footprint}\") (libsource (lib \"{library}\") (part \"{symbol}\") (description \"\")))"
        )
    };
    let parts = [
        part("J1", "Conn_01x02", "Connector_PinHeader_2.54mm:PinHeader_1x02", "Connector_Generic:Conn_01x02"),
        part("J2", "Conn_01x03", "Connector_PinHeader_2.54mm:PinHeader_1x03", "Connector_Generic:Conn_01x03"),
        part("U1", regulator, "Package_TO_SOT_SMD:SOT-23-5", symbol),
        part("Y1", "ABM3-ODD", "Crystal:Crystal_SMD_3225-2Pin", "Device:Crystal"),
        part("SW1", "SW_Push", "Button_Switch_SMD:SW_SPST_B3U-1000P", "Switch:SW_Push"),
        part("R1", "10k", "Resistor_SMD:R_0402_1005Metric", "Device:R"),
        part("R2", "1k", "Resistor_SMD:R_0402_1005Metric", "Device:R"),
    ];
    let nets = [
        ("+5V", "J1.1 U1.1.IN U1.3.EN"),
        ("GND", "J1.2 J2.2 U1.2.GND SW1.2 R2.2"),
        ("+3V3", "U1.5.OUT J2.3 R1.1 R2.1"),
        ("/KEY", "SW1.1 J2.1 R1.2"),
        ("/X1", "Y1.1"),
        ("/X2", "Y1.2"),
    ];
    let node = |text: &str| {
        let words: Vec<&str> = text.split('.').collect();
        let name = words.get(2).map_or(String::new(), |name| format!("(pinfunction \"{name}\")"));
        format!("(node (ref \"{}\") (pin \"{}\") {name} (pintype \"passive\"))", words[0], words[1])
    };
    let net = |(at, (name, pins)): (usize, &(&str, &str))| {
        format!("(net (code \"{at}\") (name \"{name}\") {})", pins.split(' ').map(node).collect::<String>())
    };
    format!(
        "(export (version \"E\") (components {}) (nets {}))",
        parts.concat(),
        nets.iter().enumerate().map(net).collect::<String>()
    )
}

/// Settings and parts of its own for this program, before anything looks for those of whoever runs the tests.
fn library() -> std::path::PathBuf {
    static OWN: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let make = || {
        let folder = bench::folder();
        std::fs::create_dir_all(folder.join("library")).unwrap();
        let settings = format!("[library]\nfolder = {:?}\n[simulation]\nusb = false\n", folder.join("library"));
        std::fs::write(folder.join("settings.toml"), settings).unwrap();
        control::config::use_file(folder.join("settings.toml"));
        folder.join("library")
    };
    OWN.get_or_init(make).clone()
}

/// The app with that board.
fn bench() -> Bench {
    bench_with(MYSTERY)
}
fn bench_with(regulator: (&str, &str)) -> Bench {
    library();
    let mut bench = Bench::empty(gui::shelf::Shelf::none());
    let board = bench.folder.join("lamp.net");
    std::fs::write(&board, netlist(regulator)).unwrap();
    bench.app_mut().look(&board.to_string_lossy());
    bench.wait("the board", |app| app.board.is_some());
    bench
}

#[test]
fn a_part_that_the_library_lacks_is_described_in_the_app() {
    let mut bench = bench();
    bench.app_mut().describe("U1");
    bench.wait_for("Voltage regulator, linear (LDO)");
    let first = "Ldo: Voltage regulator, linear (LDO)";
    assert!(bench.place(first).top() < bench.place("LoadSwitch: Switch for a supply (load switch)").top(), "the usual one first");
    bench.click_on(first);
    bench.wait_for("Still to fill in");
    let text =
        |bench: &Bench| bench.harness.get_by_role_and_label(Role::MultilineTextInput, "Text of the entry").value().unwrap();
    let made = text(&bench);
    assert!(made.contains("model = \"Ldo\"") && made.contains("volts = { value = \"?\""), "{made}");
    // a click on what is open goes there
    bench.click_on("volts");
    bench.write("3.3"); // it takes the place of the question mark, inside of the quotation marks
    let volts_line = |bench: &Bench| text(bench).lines().find(|line| line.starts_with("volts =")).unwrap().to_owned();
    assert!(volts_line(&bench).starts_with("volts = { value = \"3.3\""), "{}", volts_line(&bench));

    // the rest with what a data sheet says; it is written and judged by itself
    let mut done = made.replace("url = \"?\"", "url = \"https://example.com/a.pdf\"");
    for (name, value) in [("volts", "3.3"), ("dropout", "0.2"), ("vin_min", "1.8"), ("vin_max", "5.5")] {
        done = done.replace(&format!("{name} = {{ value = \"?\""), &format!("{name} = {{ value = {value}"));
    }
    let done = done.replace("\"?\"", "\"as on page 1\"");
    bench.harness.get_by_role_and_label(Role::MultilineTextInput, "Text of the entry").focus();
    bench.harness.step();
    bench.key(CTRL, Key::A);
    bench.write(&done);
    bench.wait_for("It works");
    let file = library().join("xq9114/part.toml");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), done);
    bench.click_on("Use it for U1");
    bench.wait("the part", |app| app.board.as_ref().is_some_and(|board| board.lacks.is_empty()));

    // it opens again as it is, and nobody asks a second time what it does
    bench.app_mut().close_entry();
    bench.app_mut().describe("U1");
    bench.wait_for("It works");
    bench.app_mut().close_entry();

    // now that it is known that J1 feeds a regulator, a supply is offered there. Somebody may want something else, or his own supply: the
    // pins of the connector say what they are
    bench.app_mut().choose(Some(gui::stage::Thing::part("J1")));
    bench.wait_for("Plug something else in");
    let offer = bench.place_above("Plug in 5 V supply", "Plug something else in");
    assert!((offer.left() - bench.place("Plug something else in").left()).abs() < 40.0, "right above it: {offer:?}");
    bench.click_on("Plug something else in");
    bench.wait_for("POS 1  +5V");
    assert!(bench.is_there("NEG 2  GND"));
    bench.click_on("Plug it in");
    bench.wait("3.3 V", |app| volts(app, "+3V3").is_some_and(|volts| (volts - 3.3).abs() < 0.05));
}

/// A connector that feeds something offers the supply for it, by the name of its net.
#[test]
fn the_supply_that_a_connector_asks_for_is_one_click() {
    let mut bench = bench_with(KNOWN);
    bench.app_mut().choose(Some(gui::stage::Thing::part("J1")));
    bench.wait_for("Plug something else in");
    assert!(volts(bench.app_mut(), "+5V").is_none_or(|volts| volts < 0.1));
    let offer = bench.place_above("Plug in 5 V supply", "Plug something else in").center();
    bench.click(offer);
    bench.wait("5 V", |app| volts(app, "+5V").is_some_and(|volts| (volts - 5.0).abs() < 0.05));
    bench.wait("3.3 V", |app| volts(app, "+3V3").is_some_and(|volts| (volts - 3.3).abs() < 0.05));
    // it is in, so the connector is taken
    bench.wait_for("Pull out 5 V supply");
    assert!(!bench.is_there("Plug something"));
}

#[test]
fn something_new_goes_into_any_connector() {
    let mut bench = bench();
    bench.app_mut().choose(Some(gui::stage::Thing::part("J2")));
    bench.harness.step();
    bench.click_on("Plug something in");
    bench.wait_for("POS 3  +3V3");
    assert!(bench.is_there("NEG 2  GND") && bench.is_there("What goes in: Supply"));
    // a module is wired by the names of its contacts, and what has no pin of its name waits for somebody to choose one
    bench.click_on("What goes in: Supply");
    // the list is long, so one types what one looks for
    bench.wait_for("OLED module with SSD1306");
    bench.write("ssd1306 oled");
    bench.pass(20);
    assert!(!bench.is_there("Battery"), "only what is called that");
    bench.click_on("OLED module with SSD1306");
    bench.wait_for("VDD 3  +3V3");
    assert!(bench.is_there("GND 2  GND") && bench.is_there("SDA not connected") && !bench.is_there("Voltage"));
    bench.click_on("What goes in: OLED module with SSD1306");
    bench.click_on("Supply");
    bench.wait_for("POS 3  +3V3");
    bench.click_on("Plug it in");
    bench.wait("the supply", |app| app.board.as_ref().is_some_and(|board| board.part("SUPPLY-J2").is_some()));
    bench.wait("3.3 V", |app| volts(app, "+3V3").is_some_and(|volts| (volts - 3.3).abs() < 0.05));

    // what somebody has put there he can take away again, and then the connector is free
    bench.app_mut().choose(Some(Thing::part("J2")));
    bench.wait_for("Remove Supply");
    bench.click_on("Remove Supply");
    bench.wait("the connector to be free", |app| app.board.as_ref().is_some_and(|board| board.part("SUPPLY-J2").is_none()));
    bench.wait_for("Plug something in");
}

/// Every sensor of the library can go anywhere, but what this connector is not made for comes last and says so.
#[test]
fn a_sensor_is_found_by_its_name() {
    let mut bench = bench();
    bench.app_mut().choose(Some(Thing::part("J2")));
    bench.harness.step();
    bench.click_on("Plug something in");
    bench.wait_for("What goes in: Supply");
    bench.click_on("What goes in: Supply");
    bench.wait_for("Not made for this connector");
    let place = |bench: &Bench, label: &str| bench.harness.get_by_label(label).rect().top();
    assert!(place(&bench, "Supply") < place(&bench, "Not made for this connector"));
    bench.write("sht4");
    bench.pass(20);
    assert!(!bench.is_there("Nothing here is called that"));
    bench.write("xyz");
    bench.pass(20);
    assert!(bench.is_there("Nothing here is called that"));
    (0..3).for_each(|_| bench.key(Modifiers::NONE, Key::Backspace));
    bench.key(Modifiers::NONE, Key::Enter);
    bench.wait_for("What goes in: SHT4");
}

/// The same project again, after a change in `KiCad`: the board is switched on as it is drawn now.
/// The display of the demo board: its module lies as in the hand, and somebody can turn it all the same.
#[test]
fn the_picture_of_a_display_can_be_turned() {
    let mut bench = Bench::empty(gui::shelf::Shelf::none());
    bench.app_mut().look(concat!(env!("CARGO_MANIFEST_DIR"), "/../../boards/demo/board.toml"));
    bench.wait("the board", |app| app.now.screens.contains_key("DS1"));
    let size = |app: &gui::app::App| app.now.screens.get("DS1").map(|screen| (screen.width, screen.height));
    assert_eq!((size(bench.app()), &bench.app().now.state("DS1")["turned"]), (Some((128, 64)), &serde_json::json!(0)));
    bench.app_mut().choose(Some(Thing::part("DS1")));
    bench.wait_for("Turn its picture");
    bench.click_on("Turn its picture");
    bench.wait("it to stand on its side", |app| size(app) == Some((64, 128)) && app.now.state("DS1")["turned"] == 90);
    for _ in 0..3 {
        let before = bench.app().now.state("DS1")["turned"].clone();
        bench.click_on("Turn its picture");
        bench.wait("the next quarter", |app| app.now.state("DS1")["turned"] != before);
    }
    assert_eq!(size(bench.app()), Some((128, 64)), "four quarters are none");
}

#[test]
fn a_board_that_is_opened_again_is_read_again() {
    let mut bench = bench();
    let (board, project) = (bench.folder.join("lamp.net"), bench.folder.join("project"));
    bench.app_mut().load_into(&board.to_string_lossy(), &project);
    bench.wait("the project", |app| app.board.as_ref().is_some_and(|board| board.project.is_some()));
    let value = |app: &gui::app::App| app.board.as_ref().and_then(|board| Some(board.part("R2")?.value.clone()));
    assert_eq!(value(bench.app()).as_deref(), Some("1k"));
    std::fs::write(&board, netlist(MYSTERY).replace("\"1k\"", "\"2k2\"")).unwrap();
    bench.app_mut().load(&board.to_string_lossy());
    bench.wait("the new value", |app| value(app).as_deref() == Some("2k2"));
}

/// Two projects whose sessions want the same name, one after the other: what is opened again is the one that is open.
#[test]
fn a_board_is_not_taken_for_one_of_the_same_name() {
    let mut bench = bench();
    let folder = bench.folder.clone();
    let project = |app: &gui::app::App| app.board.as_ref().and_then(|board| board.project.clone());
    for (place, name) in [("one", "lamp"), ("two", "Lamp")] {
        std::fs::create_dir_all(folder.join(place)).unwrap();
        std::fs::write(folder.join(place).join("lamp.net"), netlist(MYSTERY)).unwrap();
        let (board, own) = (folder.join(place).join("lamp.net"), folder.join(place).join(name));
        bench.app_mut().load_into(&board.to_string_lossy(), &own);
        bench.wait("the project", |app| project(app).as_deref() == Some(own.as_path()));
    }
    let board = folder.join("two/lamp.net");
    std::fs::write(&board, netlist(MYSTERY).replace("\"1k\"", "\"2k2\"")).unwrap();
    bench.app_mut().load(&board.to_string_lossy());
    let value = |app: &gui::app::App| app.board.as_ref().and_then(|board| Some(board.part("R2")?.value.clone()));
    bench.wait("the new value", |app| value(app).as_deref() == Some("2k2"));
    assert_eq!(project(bench.app()), Some(folder.join("two/Lamp")));
}

#[test]
fn a_value_is_said_beside_the_part() {
    let mut bench = bench();
    bench.app_mut().choose(Some(gui::stage::Thing::part("Y1")));
    bench.wait_for("so it does not oscillate");
    bench.click_on("Give its value");
    bench.pass(20);
    bench.write("12MHz");
    bench.key(Modifiers::NONE, Key::Enter);
    let value = |app: &gui::app::App| app.board.as_ref().and_then(|board| Some(board.part("Y1")?.value.clone()));
    bench.wait("the value", |app| value(app).as_deref() == Some("12MHz"));
    bench.pass(100);
    assert!(!bench.is_there("does not oscillate"));
}

/// Press, release and the way to somewhere else, all before the next picture, as it is when drawing is slow.
#[test]
fn a_click_between_two_pictures_reaches_the_board() {
    let mut bench = bench();
    let app = bench.app_mut();
    app.tell("plug", json!({ "part": "BENCH", "model": "Resistor", "wires": { "1": "J1.1", "2": "SW1.1" } }));
    app.tell("plug", json!({ "part": "CELL", "model": "Battery", "at": "J1", "params": { "volts": 5 } }));
    bench.wait("5 V", |app| volts(app, "/KEY").is_some_and(|volts| volts > 4.5));
    let button = bench.place("Button SW1 KEY").center();
    // nothing passes on the board until the click is over: it is as slow as can be
    bench.app_mut().tell("pause", json!({}));
    bench.wait("it to pause", |app| !app.now.running);
    let press =
        |pressed| Event::PointerButton { pos: button, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let mut input = egui::RawInput {
        events: vec![Event::PointerMoved(button), press(true), press(false), Event::PointerMoved(pos2(5.0, 300.0))],
        ..egui::RawInput::default()
    };
    let ctx = bench.harness.ctx.clone();
    eframe::App::raw_input_hook(bench.app_mut(), &ctx, &mut input);
    assert_eq!(input.events.len(), 3, "the way off the button is for the next picture");
    input.events.into_iter().for_each(|event| bench.harness.event(event));
    bench.harness.step();
    let pressed = bench.app().now.ns;
    bench.wait("the button to close", |app| app.now.is_closed("SW1"));
    for _ in 0..2 {
        let before = bench.app().now.ns;
        bench.app_mut().tell("step", json!({ "seconds": 0.045 }));
        bench.wait("some time", |app| app.now.ns > before);
        assert!(bench.app().now.is_closed("SW1"), "after {} ns", bench.app().now.ns - pressed);
    }
    bench.app_mut().tell("run", json!({}));
    bench.wait("the button to open", |app| !app.now.is_closed("SW1"));
    let mut next = egui::RawInput::default();
    eframe::App::raw_input_hook(bench.app_mut(), &ctx, &mut next);
    assert_eq!(next.events, [Event::PointerMoved(pos2(5.0, 300.0))]);
}

#[test]
fn a_path_can_be_typed_at_once() {
    let mut bench = bench();
    bench.key(CTRL, Key::O);
    bench.write("/tmp/x");
    assert_eq!(bench.harness.get_by_label("Folder or file").value().as_deref(), Some("/tmp/x"));
    assert!(bench.app().palette.is_none());
}

#[test]
fn a_window_over_the_board_keeps_the_mouse_off_it() {
    let mut bench = bench();
    let button = bench.place("Button SW1 KEY").center();
    bench.pointer(button, false, Modifiers::NONE);
    bench.harness.step();
    assert!(bench.is_there("Keep SW1 KEY down"), "what the mouse gets on the board");
    bench.key(CTRL, Key::Comma);
    bench.pass(60);
    assert!(!bench.is_there("Keep SW1 KEY down"), "nothing of the board shows");
    // beside the window: it goes, and the board has not felt anything
    let beside = pos2(12.0, 400.0);
    bench.click(beside);
    bench.wait("the window to go", |app| app.settings.page.is_none());
}
