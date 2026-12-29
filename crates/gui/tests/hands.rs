//! What a person does with the app, on a small running board: no window, but real pointer and key events.
#![allow(clippy::unwrap_used)]
mod bench;
use bench::{Bench, CTRL, CTRL_SHIFT, PATIENCE, demo, folder, volts};
use control::commands::all;
use eframe::egui;
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, vec2};
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use gui::app::App;
use gui::middle::Middle;
use gui::shelf::Shelf;
use gui::stage::Thing;
use std::path::Path;
use std::time::{Duration, Instant};

#[test]
fn a_button_is_down_for_as_long_as_it_is_pressed() {
    let mut bench = Bench::new();
    let (other, boot) = (bench.place("Button SW1 BUTTON").center(), bench.place("Button SW2 BOOT0").center());
    bench.pointer(other, true, Modifiers::NONE);
    bench.wait("SW1 to close", |app| app.now.is_closed("SW1"));
    bench.wait("its line to fall", |app| volts(app, "/BUTTON").is_some_and(|volts| volts < 0.5));
    bench.pass(150);
    assert!(bench.app().now.is_closed("SW1"), "it stays down with the finger on it");
    bench.pointer(other, false, Modifiers::NONE);
    bench.wait("SW1 to open", |app| !app.now.is_closed("SW1"));

    // hold BOOT while the other one is pressed and let go, as for a boot loader
    bench.pointer(boot, true, Modifiers::SHIFT);
    bench.pointer(boot, false, Modifiers::SHIFT);
    bench.wait("BOOT to stay down", |app| app.now.is_closed("SW2") && volts(app, "/BOOT0").is_some_and(|volts| volts > 3.0));
    bench.pointer(other, true, Modifiers::NONE);
    bench.wait("both to be down", |app| app.now.is_closed("SW1") && app.now.is_closed("SW2"));
    bench.pointer(other, false, Modifiers::NONE);
    bench.wait("the other one to open again", |app| !app.now.is_closed("SW1"));
    assert!(bench.app().now.is_closed("SW2"), "BOOT is still held");
    bench.click_on("Keep SW2 BOOT0 down");
    bench.wait("BOOT to open", |app| !app.now.is_closed("SW2"));
}

#[test]
fn the_keyboard_presses_buttons_too() {
    let mut bench = Bench::new();
    bench.harness.get_by_label("Button SW1 BUTTON").focus();
    bench.harness.step();
    bench.harness.key_down(Key::Space);
    bench.wait("SW1 to close", |app| app.now.is_closed("SW1"));
    bench.harness.key_up(Key::Space);
    bench.wait("SW1 to open", |app| !app.now.is_closed("SW1"));
    // the chosen button has keys of its own
    bench.key(CTRL, Key::P);
    bench.write("sw2");
    bench.key(Modifiers::NONE, Key::Enter);
    bench.key(Modifiers::NONE, Key::H);
    bench.wait("SW2 to stay down", |app| app.now.is_closed("SW2"));
    bench.key(Modifiers::NONE, Key::H);
    bench.wait("SW2 to open", |app| !app.now.is_closed("SW2"));
    bench.harness.key_down(Key::B);
    bench.wait("SW2 to close", |app| app.now.is_closed("SW2"));
    // a window that loses the keyboard leaves no finger on a button
    bench.harness.input_mut().focused = false;
    bench.wait("SW2 to open", |app| !app.now.is_closed("SW2"));
}

#[test]
fn without_its_plug_the_board_is_off() {
    let mut bench = Bench::new();
    // what takes long says how far it is in the same place, also for the board of another test
    bench.wait_for("Running");
    bench.click_on("USB in");
    bench.wait("the supply to fall", |app| volts(app, "+3V3").unwrap_or(0.0) < 0.5);
    assert!(bench.is_there("USB out") && bench.is_there("No power"));
    bench.key(Modifiers::NONE, Key::P);
    bench.wait("the supply to come back", |app| volts(app, "+3V3").is_some_and(|volts| volts > 3.2));
    assert!(bench.is_there("USB in"));
}

#[test]
fn a_click_measures_and_a_second_one_opens_the_part() {
    let mut bench = Bench::new();
    let board = bench.app().board.clone().unwrap();
    let part = board.picture.find("D1").unwrap();
    let pad = board.picture.parts[part].pads[0].at;
    let net = board.net_name(board.net_of_pad(part, 0).unwrap()).to_owned();
    let at = bench.app().stage.on_screen(pad).unwrap();
    bench.harness.event(Event::PointerMoved(at));
    bench.harness.step();
    bench.click(at);
    assert_eq!(bench.app().chosen.as_ref().map(|thing| thing.name().to_owned()), Some(net), "a pad stands for its net");
    // the dock has made the board move, and the hand has not
    bench.click(at);
    assert_eq!(bench.app().chosen.as_ref().map(|thing| thing.name().to_owned()), Some("D1".to_owned()));
    assert!(bench.app().docks.right && bench.is_there("Nothing is wrong with it."));
    bench.key(Modifiers::NONE, Key::Escape);
    assert!(bench.app().chosen.is_none() && !bench.app().docks.right);
}

#[test]
fn run_and_pause() {
    let mut bench = Bench::new();
    bench.click_on("Pause");
    bench.wait("it to stand still", |app| !app.now.running);
    // what is measured again and again is that of now, and not of the last time that it was asked while the board ran
    let is_of_now = |app: &App| {
        let time = app.supplied.reads.as_ref().and_then(|reads| reads["time"].as_f64());
        time == Some((app.now.ns / 1000) as f64 / 1e6)
    };
    let soon = |start: Instant| assert!(start.elapsed() < Duration::from_secs(8), "it was asked by the clock on the wall");
    let start = Instant::now();
    bench.wait("what the supplies deliver", is_of_now);
    soon(start);
    let at = bench.app().now.ns;
    bench.pass(200);
    assert_eq!(bench.app().now.ns, at);
    // with nothing to show there is nothing to draw
    assert!(!bench.harness.ctx.has_requested_repaint(), "{:?}", bench.harness.ctx.repaint_causes());
    bench.key(Modifiers::NONE, Key::F10);
    let start = Instant::now();
    bench.wait("a millisecond to pass", |app| app.now.ns == at + 1_000_000);
    bench.wait("what the supplies deliver after it", is_of_now);
    soon(start);
    bench.key(Modifiers::NONE, Key::F5);
    bench.wait("it to run", |app| app.now.running && app.now.ns > at + 2_000_000);
}

#[test]
fn every_command_is_found_and_has_a_form() {
    let mut bench = Bench::new();
    for command in all() {
        bench.command(command.name);
        let form = |label: &str| bench.harness.query_all_by_label(label).next().is_some();
        // the app's own words come before the same ones of the table, and do the same
        if !form("Do it") && !form("Working") {
            let own = [
                "run",
                "pause",
                "step",
                "reset",
                "power",
                "stop",
                "load",
                "faults",
                "use",
                "speed",
                "net",
                "set",
                "switch",
                "screen",
                "setup usb",
                "settings",
            ];
            assert!(own.contains(&command.name), "{} is not found by its name", command.name);
            bench.app_mut().show_form(command.name);
            bench.harness.step();
            bench.harness.step();
        }
        for arg in command.args {
            let name = arg.name.replace('_', " ");
            assert!(
                bench.harness.query_all_by_label_contains(&name).next().is_some(),
                "{} has no field for {name}",
                command.name
            );
        }
        bench.key(Modifiers::NONE, Key::Escape);
        if bench.app().palette.is_some() {
            bench.key(Modifiers::NONE, Key::Escape);
        }
        assert!(bench.app().board.is_some(), "{} has switched the board off without a click", command.name);
    }
}

/// The magnifier is where everybody looks for a part first.
#[test]
fn the_magnifier_finds_what_is_on_the_board() {
    let mut bench = Bench::new();
    for (wanted, is_it) in [
        ("U1", (|thing| matches!(thing, Thing::Part { name, .. } if name == "U1")) as fn(&Thing) -> bool),
        ("+3V3", |thing| matches!(thing, Thing::Net(net) if net == "+3V3")),
    ] {
        bench.click_on("Find anything");
        bench.write(wanted);
        bench.key(Modifiers::NONE, Key::Enter);
        assert!(bench.app().chosen.as_ref().is_some_and(is_it), "{wanted}: {:?}", bench.app().chosen);
    }
}

#[test]
fn a_form_carries_out_its_command() {
    let mut bench = Bench::new();
    bench.app_mut().show_form("measure");
    bench.harness.step();
    bench.harness.step();
    bench.write("+3V3");
    bench.click_on("Do it");
    let start = Instant::now();
    while !bench.is_there("3.3") && start.elapsed() < PATIENCE {
        bench.pass(20);
    }
    assert!(bench.is_there("volts") && bench.is_there("3.3"));
}

#[test]
fn problems_are_marked_listed_and_visited() {
    let mut bench = Bench::new();
    bench.app_mut().tell("fault", serde_json::json!({ "fault": "short +3V3 GND" }));
    bench.wait("a problem", |app| app.now.serious().next().is_some());
    bench.pass(300);
    bench.key(CTRL_SHIFT, Key::D);
    let message = bench.app().now.serious().next().unwrap().message.clone();
    assert!(bench.is_there(&message), "{message}");
    bench.key(Modifiers::NONE, Key::F8);
    let app = bench.app();
    let is_first = |problem: &&gui::live::Problem| app.problem.as_ref().is_some_and(|last| problem.is_still(last));
    let first = app.now.serious().find(is_first).unwrap_or_else(|| panic!("{:?} is none of {:?}", app.problem, app.now.problems));
    assert_eq!(app.chosen.as_ref().map(gui::stage::Thing::name), first.parts.first().or(first.nets.first()).map(String::as_str));
    // a part that the library does not have is said to be missing
    assert!(bench.is_there("not in the library yet"));
}

#[test]
fn faults_are_made_and_mended() {
    let mut bench = Bench::new();
    bench.key(CTRL_SHIFT, Key::F);
    bench.click_on("Pin, like U1.5");
    bench.write("D1.1");
    bench.click_on("Break it");
    bench.wait("the fault", |app| app.board.as_ref().is_some_and(|board| board.spec.faults.len() == 1));
    assert!(bench.is_there("cut D1.1"));
    bench.click_on("Mend");
    bench.wait("the board as it was", |app| app.board.as_ref().is_some_and(|board| board.spec.faults.is_empty()));
}

#[test]
fn every_tool_opens() {
    let mut bench = Bench::new();
    let tabs = ["Problems", "Signals", "Power", "Programs", "Faults"];
    bench.key(CTRL_SHIFT, Key::D);
    for tab in tabs {
        let at = bench
            .harness
            .get_all_by_label(tab)
            .find(|node| node.accesskit_node().role() == Role::Button)
            .unwrap()
            .rect()
            .center();
        bench.click(at);
        bench.pass(50);
        assert_eq!(bench.app().docks.tool.map(gui::tools::Tool::title), Some(tab));
    }
    bench.key(CTRL_SHIFT, Key::W);
    let start = Instant::now();
    while !bench.is_there("µW") && !bench.is_there("mW") && start.elapsed() < PATIENCE {
        bench.pass(50);
    }
    assert!(bench.is_there("Fed by") && bench.is_there("3.30 V"));
    // the recorder draws what moves, and says so if nothing does
    bench.key(CTRL, Key::R);
    let start = Instant::now();
    while !bench.is_there("Nothing moved") && start.elapsed() < PATIENCE {
        bench.pass(50);
    }
    assert!(bench.is_there("Nothing moved"));
}

#[test]
fn the_window_is_as_it_was_left() {
    let kept = folder();
    let mut bench = Bench::empty(Shelf::at(&kept));
    let board = demo(&kept);
    bench.app_mut().look(&board);
    bench.wait("the board", |app| app.board.is_some());
    bench.key(CTRL, Key::B);
    bench.key(CTRL, Key::Plus);
    bench.key(CTRL_SHIFT, Key::W);
    let size = |bench: &Bench| bench.app().settings.config.number("appearance.size");
    let (docks, larger) = (bench.app().docks.clone(), size(&bench));
    assert!(docks.left && larger > 1.0);
    bench.pass(30);
    drop(bench);
    let bench = Bench::empty(Shelf::at(&kept));
    let now = bench.app();
    assert_eq!((now.docks.left, now.docks.tool, size(&bench)), (docks.left, docks.tool, larger));
    let _ = std::fs::remove_dir_all(kept);
}

#[test]
fn settings_act_at_once_and_are_kept() {
    let kept = folder();
    let mut bench = Bench::empty(Shelf::at(&kept));
    let is_dark = |bench: &Bench| bench.harness.ctx.global_style().visuals.dark_mode;
    let was = is_dark(&bench);
    bench.key(CTRL, Key::Comma);
    assert!(bench.is_there("Size of the interface") && bench.is_there("Dark theme"));
    // found by a word, in any group
    bench.write("wheel");
    assert!(bench.is_there("Speed of zooming") && !bench.is_there("Dark theme"));
    bench.key(Modifiers::NONE, Key::Escape);
    assert!(!bench.is_there("Speed of zooming"));
    bench.app_mut().set("appearance.theme", Some(&(if was { "light" } else { "dark" }).into()));
    bench.pass(30);
    assert_ne!(is_dark(&bench), was);
    let file = kept.join("settings.toml");
    assert!(std::fs::read_to_string(&file).unwrap().contains("theme = "));

    // `boardsim config` or an editor changes the file: the window follows, and so does a theme of one's own
    std::fs::create_dir_all(kept.join("themes")).unwrap();
    std::fs::write(kept.join("themes/mine.toml"), "name = \"Mine\"\ndark = true\n[colours]\npanel = \"#102030\"\n").unwrap();
    std::fs::write(&file, "[appearance]\ntheme = \"dark\"\ndark = \"Mine\"\nsize = 1.25\n").unwrap();
    let panel = egui::Color32::from_rgb(0x10, 0x20, 0x30);
    let start = Instant::now();
    while bench.harness.ctx.global_style().visuals.panel_fill != panel {
        assert!(start.elapsed() < PATIENCE, "the file was not read again");
        bench.pass(20);
    }
    bench.pass(20); // the size comes with the next picture
    assert_eq!(bench.harness.ctx.zoom_factor(), 1.25);
    // a mistake is told, and nothing breaks
    std::fs::write(&file, "[appearance\n").unwrap();
    bench.wait("a word about the mistake", |app| app.notice.is_some());
    let _ = std::fs::remove_dir_all(kept);
}

#[test]
fn a_key_can_be_changed() {
    let mut bench = Bench::new();
    bench.key(CTRL, Key::K);
    bench.write("run or pause");
    bench.click_on("Run or pause F5");
    bench.key(Modifiers::NONE, Key::F7);
    bench.key(Modifiers::NONE, Key::Escape);
    bench.key(Modifiers::NONE, Key::F7);
    bench.wait("it to stand still", |app| !app.now.running);
}

#[test]
fn a_right_click_gives_what_fits() {
    let mut bench = Bench::new();
    let board = bench.app().board.clone().unwrap();
    let part = &board.picture.parts[board.picture.find("SW1").unwrap()];
    let at = bench.app().stage.on_screen(part.middle()).unwrap();
    let right = |bench: &mut Bench, at: Pos2| {
        bench.harness.event(Event::PointerMoved(at));
        bench.harness.step();
        for pressed in [true, false] {
            bench.harness.event(Event::PointerButton {
                pos: at,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            bench.harness.step();
        }
        bench.harness.step();
    };
    right(&mut bench, at);
    assert!(bench.is_there("Hold it down") && bench.is_there("Take it off the board"));
    bench.click_on("Hold it down H");
    bench.wait("SW1 to stay down", |app| app.now.is_closed("SW1"));
    // on nothing it is the menu of the view
    right(&mut bench, egui::pos2(300.0, 400.0));
    assert!(bench.is_there("Show the whole board") && !bench.is_there("Take it off the board"));
}

#[test]
fn the_menu_has_everything_in_its_place() {
    let mut bench = Bench::new();
    bench.key(Modifiers::NONE, Key::F1);
    for (group, inside) in [
        ("File", "Settings"),
        ("View", "Turn the board over"),
        ("Board", "Take all power away and back"),
        ("Tools", "Record"),
        ("Help", "About boardsim"),
    ] {
        // the bar at the bottom has a button for the tools as well
        let mut entries = bench.harness.get_all_by_label(group).map(|node| node.rect().center());
        let at = entries.find(|at| at.y < 300.0).unwrap();
        drop(entries);
        bench.click(at);
        bench.pass(20);
        assert!(bench.is_there(inside), "{group} has no {inside}");
    }
}

#[test]
fn layers_are_shown_and_hidden() {
    let mut bench = Bench::new();
    assert!(bench.is_there("USB cable"));
    bench.key(CTRL, Key::L);
    bench.click_on("Plugs and their cables, shown");
    bench.pass(20);
    assert!(!bench.is_there("Pull out") && bench.is_there("Plugs and their cables, hidden"));
    bench.click_on("Reset all");
    bench.pass(20);
    assert!(bench.is_there("Pull out"));
    // what a click may choose
    let board = bench.app().board.clone().unwrap();
    let part = board.picture.find("U1").unwrap();
    bench.click_on("Pads");
    let pad = bench.app().stage.on_screen(board.picture.parts[part].pads[0].at).unwrap();
    bench.click(pad);
    assert_eq!(
        bench.app().chosen.as_ref().map(gui::stage::Thing::name),
        Some("U1"),
        "pads are not to be chosen, so it is the part"
    );
}

#[test]
fn the_ruler_measures_and_the_bar_says_where_the_mouse_is() {
    let mut bench = Bench::new();
    let at = |bench: &Bench, x: f32, y: f32| bench.app().stage.on_screen([x, y]).unwrap();
    let (from, to) = (at(&bench, 2.0, 1.0), at(&bench, 5.0, 5.0));
    bench.harness.event(Event::PointerMoved(from));
    bench.pass(20);
    assert!(bench.is_there("2.00, 1.00 mm"), "{:?}", bench.app().stage.pointer);
    bench.key(Modifiers::NONE, Key::Space);
    bench.harness.event(Event::PointerMoved(to));
    bench.pass(20);
    assert!(bench.is_there("5.00 mm   x 3.00   y 4.00"));
    bench.key(CTRL, Key::U);
    assert!(bench.is_there("mil"));
    bench.key(CTRL_SHIFT, Key::M);
    bench.click(from);
    bench.click(to);
    let ends = bench.app().stage.ruler.unwrap().ends(None).unwrap();
    assert!((ends.0[0] - 2.0).abs() < 0.01 && (ends.1[1] - 5.0).abs() < 0.01, "{ends:?}");
    assert!(bench.app().chosen.is_none(), "the clicks were for the ruler");
    bench.key(Modifiers::NONE, Key::Escape);
    assert!(bench.app().stage.ruler.is_none());
}

/// A small project with sheets on sheets, and a board file.
fn with_sheets() -> Bench {
    let mut bench = Bench::empty(Shelf::none());
    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../kicad/tests/files/kicad10/small.kicad_sch");
    bench.app_mut().look(&project.to_string_lossy());
    bench.wait("the board", |app| app.board.is_some());
    bench
}
#[test]
fn nothing_overlaps_in_the_title_bar_of_a_narrow_window() {
    let mut bench = with_sheets();
    for (width, has_tabs) in [(1366.0, true), (700.0, true), (560.0, false)] {
        bench.harness.set_size(vec2(width, 500.0));
        bench.pass(30);
        let tab = bench.harness.query_all_by_label("See both").next().map(|tab| tab.rect());
        assert_eq!(tab.is_some(), has_tabs, "{width}");
        let find = bench.harness.query_all_by_label_contains("Find anything").next().unwrap().rect();
        assert!(tab.is_none_or(|tab| tab.right() <= find.left()), "{width}: {tab:?} {find:?}");
    }
}
#[test]
fn board_and_schematic_show_the_same_thing() {
    let mut bench = with_sheets();
    assert_eq!(bench.app().middle(), Middle::Board);
    bench.key(CTRL, Key::Num2);
    bench.pass(20);
    assert!(bench.app().middle() == Middle::Schematic && bench.app().on_sheets);
    let board = bench.app().board.clone().unwrap();
    let pages = &board.schematic.as_ref().unwrap().pages;
    // the tree of the sheets
    bench.key(CTRL, Key::B);
    bench.pass(20);
    let inner = pages.iter().position(|page| page.parent.is_some()).unwrap();
    let names = bench.harness.query_all_by_label(&format!("Sheet {}", pages[inner].name)).next().unwrap().rect().center();
    bench.click(names);
    assert_eq!(pages[bench.app().sheets.now_open()].name, pages[inner].name);
    // and back to where its box is
    let open = bench.app().sheets.now_open();
    bench.key(Modifiers::ALT, Key::Backspace);
    assert_eq!(Some(bench.app().sheets.now_open()), pages[open].parent);
    // a part that is chosen anywhere is found on its sheet
    let (sheet, part) = pages
        .iter()
        .enumerate()
        .filter(|(sheet, _)| *sheet != bench.app().sheets.now_open())
        .find_map(|(sheet, page)| Some((sheet, page.symbols.iter().find(|symbol| symbol.is_part)?.name.clone())))
        .unwrap();
    let all: Vec<usize> = board.schematic.as_ref().unwrap().sheets_with(&part).collect();
    assert!(all.contains(&sheet));
    bench.app_mut().choose(Some(Thing::part(&part)));
    bench.pass(20);
    assert!(all.contains(&bench.app().sheets.now_open()), "{part} is on {all:?}");
    // side by side, keys are for the one that the mouse is over
    bench.key(CTRL, Key::Num3);
    bench.pass(20);
    // each keeps its share of the room when a dock opens or closes
    let share = |bench: &Bench| {
        let (board, dock) = (bench.app().stage.view.area.unwrap(), bench.app().docks.right_size);
        let end = bench.harness.ctx.content_rect().right() - dock;
        (end - board.right()) / (end - board.left())
    };
    let before = share(&bench);
    bench.key(CTRL, Key::B);
    bench.pass(20);
    assert!((share(&bench) - before).abs() < 0.01 && (before - 0.5).abs() < 0.01, "{before}");
    bench.key(CTRL, Key::B);
    bench.pass(20);
    let window = bench.harness.ctx.content_rect();
    for (x, is_schematic) in [(0.45, false), (0.7, true)] {
        bench.harness.event(Event::PointerMoved(egui::pos2(window.width() * x, window.center().y)));
        bench.pass(20);
        assert_eq!(bench.app().on_sheets, is_schematic, "at {x}");
        let before = bench.app().stage.view.place.unwrap().scale;
        bench.key(Modifiers::NONE, Key::Plus);
        assert_eq!(bench.app().stage.view.place.unwrap().scale > before, !is_schematic);
    }
}

#[test]
fn a_problem_that_is_ignored_is_not_counted_but_still_shown() {
    let mut bench = Bench::new();
    bench.app_mut().tell("fault", serde_json::json!({ "fault": "short +3V3 GND" }));
    // the short, and the regulator that gets hot of it
    bench.wait("both problems", |app| app.now.serious().count() >= 2);
    bench.pass(100);
    bench.key(CTRL_SHIFT, Key::D);
    let message = bench.app().now.serious().next().unwrap().message.clone();
    let at = bench.harness.get_all_by_label(&message).next().unwrap().rect().center();
    bench.harness.event(Event::PointerMoved(at));
    bench.harness.step();
    for pressed in [true, false] {
        bench.harness.event(Event::PointerButton {
            pos: at,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        bench.harness.step();
    }
    bench.harness.step();
    bench.click_on("Ignore it for this project");
    // others may come meanwhile, as the board goes on
    bench.wait("it to be gone", |app| app.now.serious().all(|problem| problem.message != message));
    assert!(bench.is_there("1 ignored for this project"));
}

#[test]
fn a_net_stays_bright_while_something_else_is_chosen() {
    let mut bench = Bench::new();
    let board = bench.app().board.clone().unwrap();
    let part = board.picture.find("D1").unwrap();
    let at = bench.app().stage.on_screen(board.picture.parts[part].pads[0].at).unwrap();
    bench.harness.event(Event::PointerMoved(at));
    bench.harness.step();
    bench.key(Modifiers::NONE, Key::Backtick);
    let net = board.net_name(board.net_of_pad(part, 0).unwrap()).to_owned();
    assert_eq!(bench.app().stage.highlight.as_ref(), Some(&net));
    bench.app_mut().choose(None);
    bench.pass(20);
    assert_eq!(bench.app().stage.highlight.as_ref(), Some(&net));
    bench.key(Modifiers::NONE, Key::Escape);
    assert_eq!(bench.app().stage.highlight, None);
}

#[test]
fn another_board_takes_the_place_of_the_first() {
    let mut bench = Bench::new();
    let (first, more) = (bench.app().board.as_ref().unwrap().name.clone(), folder());
    let board = demo(&more);
    bench.app_mut().look(&board);
    bench.wait("the other one", |app| app.board.as_ref().is_some_and(|board| board.name != first));
    // what nobody sees does not go on running
    bench.wait("the first to end", |app| app.link.count() == 1);
    let _ = std::fs::remove_dir_all(more);
}

/// What was under the last click belongs to the board that has gone, and the next one may have fewer parts.
#[test]
fn a_click_at_the_same_place_is_a_first_one_on_another_board() {
    let mut bench = Bench::new();
    let board = bench.app().board.clone().unwrap();
    let part = board.picture.find("D1").unwrap();
    let at = bench.app().stage.on_screen(board.picture.parts[part].pads[0].at).unwrap();
    bench.harness.event(Event::PointerMoved(at));
    bench.harness.step();
    bench.click(at);
    assert!(bench.app().chosen.is_some());
    let lamp = bench.folder.join("lamp.net");
    std::fs::write(&lamp, LAMP).unwrap();
    bench.app_mut().look(&lamp.to_string_lossy());
    let count = |app: &App| app.board.as_ref().map(|board| board.picture.parts.len());
    bench.wait("one with fewer parts", |app| count(app).is_some_and(|parts| parts <= part));
    bench.click(at);
    assert_ne!(bench.app().chosen, Some(Thing::part("D1")));
}

/// On a busy computer a picture can take so long that the new board and the answer to `load` are both there at the next one.
#[test]
fn the_first_board_ends_also_when_a_picture_takes_long() {
    let mut bench = Bench::new();
    let (first, more) = (bench.app().shown().unwrap(), folder());
    let board = demo(&more);
    bench.app_mut().look(&board);
    let start = Instant::now();
    while bench.app().link.seen().board.is_none_or(|board| board.name == first) {
        assert!(start.elapsed() < PATIENCE, "the other one does not come");
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(300)); // for the answer
    bench.wait("the first to end", |app| app.link.count() == 1 && app.shown().is_some_and(|name| name != first));
    let _ = std::fs::remove_dir_all(more);
}

#[test]
fn a_program_that_is_dropped_waits_in_the_field_of_its_processor() {
    let mut bench = Bench::new();
    let file = bench.folder.join("new.elf");
    std::fs::write(&file, "").unwrap();
    bench.app_mut().offer_programs(std::slice::from_ref(&file));
    bench.pass(20);
    assert_eq!(bench.app().docks.tool, Some(gui::tools::Tool::Programs));
    let label = format!("Program for {}", bench.app().board.as_ref().unwrap().spec.processors[0]);
    let field = bench.harness.get_by_label(&label).accesskit_node().value().unwrap_or_default();
    assert!(field.ends_with("new.elf"), "{field}");
    let drawing = bench.folder.join("other.kicad_pcb");
    assert!(!bench.app_mut().offer_programs(std::slice::from_ref(&drawing)), "that is a board");
}

/// Boot loader, partition table and application of an ESP32-C3, as a web flasher has them: dropped together, each has its address.
#[test]
fn a_program_in_several_files_is_dropped_at_once() {
    let mut bench = Bench::new();
    let put = |name: &str, bytes: &[u8]| {
        let file = bench.folder.join(name);
        std::fs::write(&file, bytes).unwrap();
        file
    };
    let mut app = vec![0; 300];
    app[0] = 0xE9;
    app[0x20..0x24].copy_from_slice(&0xABCD_5432_u32.to_le_bytes());
    let files = [
        put("current.bin", &app),
        put("0-bootloader.bin", &[0xE9; 9]),
        put("notes.pdf", b""),
        put("8000-partitions.bin", b"\xAA\x50"),
    ];
    // somebody drops them on the window: the picture that is no program does not matter
    #[derive(Debug)]
    struct Dropped(std::path::PathBuf);
    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            std::fs::read(&self.0).map_err(|error| error.to_string())
        }
    }
    let dropped = files.iter().map(|file| std::sync::Arc::new(Dropped(file.clone())) as egui::DroppedFileHandle);
    bench.harness.input_mut().dropped_files = dropped.collect();
    bench.harness.step();
    let chip = bench.app().board.as_ref().unwrap().spec.processors[0].clone();
    bench.wait("their addresses", |app| app.programs.pieces.contains_key(&chip));
    let address = |bench: &Bench, name: &str| {
        bench.harness.get_by_label(&format!("Address of {name}")).accesskit_node().value().unwrap_or_default()
    };
    let all = ["0-bootloader.bin", "8000-partitions.bin", "current.bin"].map(|name| address(&bench, name));
    assert_eq!(all, ["0x0", "0x8000", "0x10000"]);
    assert!(bench.is_there("3 files, together one image of the flash"));
    bench.click_on("Cancel");
    assert!(!bench.is_there("Address of") && bench.is_there(&format!("Program for {chip}")));
}

#[test]
fn escape_closes_the_menu_and_nothing_behind_it() {
    let mut bench = Bench::new();
    bench.app_mut().choose(Some(Thing::part("U1")));
    bench.app_mut().open(Some(gui::tools::Tool::Problems));
    bench.click_on("Menu");
    bench.wait_for("View");
    bench.key(Modifiers::NONE, Key::Escape);
    bench.pass(50);
    assert!(!bench.is_there("View"), "the menu is closed");
    let docks = bench.app().docks.clone();
    assert!(docks.right && docks.tool.is_some() && bench.app().chosen.is_some(), "and all else as it was");
    bench.key(Modifiers::NONE, Key::Escape);
    assert!(!bench.app().docks.right, "the next one closes what is there");
}

/// The potentiometer of the demo board, with the wheel and with the hand around it.
#[test]
fn a_knob_is_turned_with_the_wheel_and_around() {
    let mut bench = Bench::empty(Shelf::none());
    bench.app_mut().look(concat!(env!("CARGO_MANIFEST_DIR"), "/../../boards/demo/board.toml"));
    bench.wait("the board", |app| app.board.is_some());
    bench.pass(50);
    let label = bench.harness.query_all_by_label_contains("Knob RV").next().unwrap().accesskit_node().label().unwrap();
    let knob = label.rsplit_once(',').unwrap().0.trim_start_matches("Knob ").split(' ').next().unwrap().to_owned();
    let place = |bench: &Bench| bench.harness.query_all_by_label_contains(&format!("Knob {knob}")).next().unwrap().rect();
    let stands = |bench: &Bench| {
        bench
            .harness
            .query_all_by_label_contains(&format!("Knob {knob}"))
            .next()
            .unwrap()
            .accesskit_node()
            .numeric_value()
            .unwrap()
    };
    let (at, before, view) = (place(&bench).center(), stands(&bench), place(&bench));
    bench.harness.event(Event::PointerMoved(at));
    bench.harness.step();
    let turn = |lines: f32| Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, lines),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: Modifiers::NONE,
    };
    for _ in 0..2 {
        bench.harness.event(turn(1.0));
        bench.pass(60);
    }
    let after = stands(&bench);
    assert!((after - before - 0.1).abs() < 0.03, "two clicks of the wheel: {before} to {after}");
    assert_eq!(place(&bench), view, "and the board stays where it is");
    // beside it the same wheel zooms
    bench.harness.event(Event::PointerMoved(at + vec2(view.width() * 2.0, 0.0)));
    bench.harness.step();
    bench.harness.event(turn(3.0));
    bench.pass(100);
    assert!(place(&bench).width() > view.width() || place(&bench).center() != at, "the board moves");
}

/// Everything in a folder and below it.
fn files(folder: &Path) -> usize {
    let inside = |entry: std::fs::DirEntry| if entry.path().is_dir() { files(&entry.path()) } else { 1 };
    std::fs::read_dir(folder).into_iter().flatten().flatten().map(inside).sum()
}
#[test]
fn a_new_board_is_asked_for_its_folder_and_comes_back_as_it_was_left() {
    let (source, place) = (folder(), folder());
    let board = demo(&source);
    let mut bench = Bench::empty(Shelf::none());
    bench.app_mut().load(&board);
    bench.wait("the question", |app| app.start.question.is_some());
    bench.click_on("Create");
    bench.pass(50);
    assert!(bench.app().start.question.is_some(), "no folder has been chosen yet, and none is made up");
    let wanted = place.join("lamp");
    bench.click_on("Folder for this project");
    bench.write(&wanted.to_string_lossy());
    bench.wait_for("This folder will be made:");
    assert!(!wanted.exists(), "nothing is written before somebody says so");
    bench.click_on("Create");
    bench.wait("the board", |app| app.board.is_some());
    assert!(wanted.join("board.toml").is_file());
    assert_eq!(files(&source), 1, "the KiCad files are only read");
    // somebody looks around
    bench.app_mut().choose(Some(Thing::part("U2")));
    bench.key(CTRL, Key::L);
    bench.key(Modifiers::NONE, Key::Plus);
    bench.app_mut().stage.highlight = Some("/BUTTON".into());
    bench.pass(20);
    let scale = bench.app().stage.view.place.unwrap().scale;
    let view = wanted.join("view.toml");
    let is_kept = |_: &App| {
        std::fs::read_to_string(&view).is_ok_and(|text| ["U2", "place", "BUTTON"].iter().all(|word| text.contains(word)))
    };
    bench.wait("the view to be kept", is_kept);
    drop(bench);

    let mut bench = Bench::empty(Shelf::none());
    let is_listed = |app: &App| app.start.projects.iter().any(|project| project.name == "lamp");
    bench.wait("the list", is_listed);
    // the same KiCad project finds its own
    bench.app_mut().load(&board);
    bench.wait("the board", |app| app.board.is_some());
    let app = bench.app();
    assert!(app.docks.left && app.docks.layers && app.docks.right);
    assert_eq!((&app.chosen, app.stage.highlight.as_deref()), (&Some(Thing::part("U2")), Some("/BUTTON")));
    assert!((app.stage.view.place.unwrap().scale - scale).abs() < 0.1);
    drop(bench);
    let _ = (std::fs::remove_dir_all(source), std::fs::remove_dir_all(place));
}
#[test]
fn a_recording_is_kept_with_the_project_and_can_be_opened_again() {
    let (source, place) = (folder(), folder());
    let mut bench = Bench::empty(Shelf::none());
    let board = demo(&source);
    bench.app_mut().load_into(&board, &place.join("lamp"));
    bench.wait("the board", |app| app.board.is_some());
    bench.app_mut().record(&["/BUTTON".to_owned()]);
    bench.app_mut().signals.nets = vec!["/BUTTON".into()];
    bench.pass(20);
    bench.click_on("Record");
    let is_kept = |_: &App| files(&place.join("lamp/recordings")) > 1;
    bench.wait("the recording", is_kept);
    // meanwhile somebody looks at something else
    bench.app_mut().signals.nets = vec!["/BOOT0".into()];
    bench.pass(50);
    bench.click_on("Earlier recordings");
    bench.wait_for("   BUTTON");
    let entry = bench.harness.query_all_by_label_contains("   BUTTON").next().unwrap().rect().center();
    bench.click(entry);
    bench.wait("the nets of the recording", |app| app.signals.nets == ["/BUTTON"]);
    drop(bench);
    let _ = (std::fs::remove_dir_all(source), std::fs::remove_dir_all(place));
}
#[test]
fn a_board_can_be_looked_at_without_keeping_anything() {
    let source = folder();
    let board = demo(&source);
    let mut bench = Bench::empty(Shelf::none());
    bench.app_mut().load(&board);
    bench.wait("the question", |app| app.start.question.is_some());
    bench.click_on("Cancel");
    bench.pass(50);
    assert!(bench.app().board.is_none() && bench.is_there("Open a KiCad project"));
    bench.app_mut().load(&board);
    bench.wait("the question", |app| app.start.question.is_some());
    bench.click_on("Just look, save nothing");
    bench.wait("the board", |app| app.board.is_some());
    assert!(bench.app().board.as_ref().unwrap().project.is_none());
    bench.pass(100);
    assert_eq!(files(&source), 1);
    let _ = std::fs::remove_dir_all(source);
}

#[test]
fn a_board_that_cannot_be_loaded_is_explained() {
    let mut bench = Bench::empty(Shelf::none());
    bench.click_on("Folder or file");
    bench.write("/no/such/board");
    bench.key(Modifiers::NONE, Key::Enter);
    let start = Instant::now();
    while !bench.is_there("/no/such/board") || bench.is_there("Loading") {
        assert!(start.elapsed() < PATIENCE);
        bench.pass(20);
    }
    assert!(bench.is_there("Open a KiCad project"));
}

/// Ultisense prints what its sensors feel. Skipped where the project is not at hand.
#[test]
fn the_console_shows_what_a_real_board_prints() {
    let board = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards/ultisense/board.toml");
    let mut bench = Bench::empty(Shelf::none());
    bench.app_mut().look(&board.to_string_lossy());
    let start = Instant::now();
    while bench.app().board.is_none() {
        assert!(start.elapsed() < PATIENCE, "neither the board nor a reason");
        if bench.is_there("cannot read") || bench.is_there("no such") {
            return testbench::missing("the project Ultisense");
        }
        bench.pass(20);
    }
    if bench.is_there("U1 has no program") {
        return testbench::missing("the program of Ultisense, boards/ultisense/build");
    }
    bench.harness.key_press_modifiers(CTRL, Key::Backtick);
    let start = Instant::now();
    while !bench.is_there("SHT41") && !bench.is_there("Temp") {
        assert!(start.elapsed() < PATIENCE * 2, "nothing printed");
        bench.pass(100);
    }
}

/// A two-pin connector, a resistor and an LED: nothing that anybody could plug in by itself.
const LAMP: &str = r#"(export (version "E")
  (components
    (comp (ref "J1") (value "Conn_01x02") (footprint "Connector_JST:JST_PH_B2B-PH-K_1x02_P2.00mm_Vertical") (libsource (lib "Connector_Generic") (part "Conn_01x02") (description "")))
    (comp (ref "R1") (value "1k") (footprint "Resistor_SMD:R_0402_1005Metric") (libsource (lib "Device") (part "R") (description "")))
    (comp (ref "D1") (value "LED") (footprint "LED_SMD:LED_0603_1608Metric") (libsource (lib "Device") (part "LED") (description ""))))
  (nets
    (net (code "1") (name "+12V") (node (ref "J1") (pin "2") (pintype "passive")) (node (ref "R1") (pin "1") (pintype "passive")))
    (net (code "2") (name "/A") (node (ref "R1") (pin "2") (pintype "passive")) (node (ref "D1") (pin "2") (pintype "passive")))
    (net (code "3") (name "GND") (node (ref "J1") (pin "1") (pintype "passive")) (node (ref "D1") (pin "1") (pintype "passive")))))
"#;

#[test]
fn a_board_that_nothing_feeds_gets_a_supply_on_the_bench() {
    let mut bench = Bench::empty(Shelf::none());
    let board = bench.folder.join("lamp.net");
    std::fs::write(&board, LAMP).unwrap();
    bench.app_mut().look(&board.to_string_lossy());
    bench.wait("the board", |app| app.board.is_some());
    // the line over the board says what it needs, and leads there
    bench.wait_for("Nothing feeds this board.");
    bench.click_on("Give it power");
    // the pins and the voltage have been guessed from the names
    bench.wait_for("J1.2  +12V");
    assert!(bench.is_there("J1.1  GND"));
    bench.click_on("Connect");
    bench.wait("12 V", |app| volts(app, "+12V").is_some_and(|volts| (volts - 12.0).abs() < 0.1));
    bench.wait("the lamp", |app| app.now.lamps.get("D1").is_some_and(|lamps| lamps[0].share > 0.5));
    bench.pass(100);
    assert!(!bench.is_there("Nothing feeds this board."));
}

#[test]
fn the_copper_of_a_layout_can_be_asked_and_left_out() {
    let mut bench = Bench::empty(Shelf::none());
    let board = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards/long-clock/board.toml");
    bench.app_mut().look(&board.to_string_lossy());
    bench.wait("the board with its copper", |app| app.board.as_ref().is_some_and(|board| board.laid));
    // without its firmware only what is in the chip runs, which moves a few wires or none
    bench.key(CTRL_SHIFT, Key::A);
    assert_eq!(bench.app().docks.tool, Some(gui::tools::Tool::Radiation));
    bench.click_on("Listen");
    bench.wait_for("Listen again");
    assert!(bench.is_there("nothing is radiated") || bench.is_there("The strongest wires"));
    // one sentence: with the firmware, which is not in git, it comes from the layout, and without it the chip starts again and again on
    // both, or nothing has happened yet
    bench.key(CTRL_SHIFT, Key::D);
    bench.click_on("Is it the layout?");
    let start = Instant::now();
    while !["from the layout", "Both do the same for"].iter().any(|says| bench.is_there(says)) {
        assert!(start.elapsed() < PATIENCE, "waited in vain for an answer");
        bench.pass(20);
    }
    // a supply has no edges, and that is said
    bench.app_mut().show_edge("+3V3");
    bench.wait_for("Nothing is known about edges on +3V3");
    // whoever chooses a net by its name sees one of its tracks, also from close up somewhere else
    let board = bench.app().board.clone().unwrap();
    let is_in_sight = |app: &App| {
        let window = Rect::from_min_max(egui::pos2(0.0, 40.0), egui::pos2(990.0, 530.0));
        let mut tracks = board.picture.tracks(false).filter(|(net, _)| board.picture.nets[*net] == "CLK");
        tracks.any(|(_, [left, top, right, bottom])| {
            let ends = [[left, top], [right, bottom]].map(|end| app.stage.on_screen(end).unwrap());
            Rect::from_two_pos(ends[0], ends[1]).intersects(window)
        })
    };
    bench.app_mut().stage.go_to([1.0, 1.0], None, &board);
    bench.pass(30);
    assert!(!is_in_sight(bench.app()), "looking at a corner");
    bench.app_mut().choose(Some(Thing::Net("CLK".into())));
    bench.pass(30);
    assert!(is_in_sight(bench.app()));
    // with ideal wires there is nothing to listen to
    bench.command("Copper of the layout or ideal wires");
    bench.wait("ideal wires", |app| app.board.as_ref().is_some_and(|board| !board.laid));
    bench.key(CTRL_SHIFT, Key::D);
    bench.wait_for("Its wires are ideal.");
    bench.click_on("Use the copper");
    bench.wait("the copper again", |app| app.board.as_ref().is_some_and(|board| board.laid));
}

/// A Raspberry Pi Pico with an LED on one of its pins.
const PICO: &str = r#"(export (version "E")
  (components
    (comp (ref "U1") (value "RaspberryPi_Pico") (footprint "Module:RaspberryPi_Pico_Common_THT") (libsource (lib "MCU_Module") (part "RaspberryPi_Pico") (description "")))
    (comp (ref "D1") (value "LED") (footprint "LED_SMD:LED_0603_1608Metric") (libsource (lib "Device") (part "LED") (description ""))))
  (nets
    (net (code "1") (name "/A") (node (ref "U1") (pin "4") (pintype "bidirectional")) (node (ref "D1") (pin "2") (pintype "passive")))
    (net (code "2") (name "GND") (node (ref "U1") (pin "3") (pintype "power_in")) (node (ref "D1") (pin "1") (pintype "passive")))))
"#;

#[test]
fn what_is_on_a_module_can_be_chosen_like_everything_else() {
    let mut bench = Bench::empty(Shelf::none());
    let board = bench.folder.join("pico.net");
    std::fs::write(&board, PICO).unwrap();
    bench.app_mut().look(&board.to_string_lossy());
    bench.wait("the board", |app| app.board.is_some());
    bench.app_mut().choose(Some(Thing::part("U1")));
    bench.wait_for("On this module");
    assert!(bench.is_there("RP2040") && bench.is_there("small parts"));
    bench.click_on("SW1");
    assert_eq!(bench.app().chosen, Some(Thing::part("U1/SW1")));
    // and back
    bench.pass(50);
    bench.click_on("U1");
    assert_eq!(bench.app().chosen, Some(Thing::part("U1")));
}

#[test]
fn a_part_that_the_library_lacks_is_not_called_good() {
    let mut bench = Bench::new();
    bench.app_mut().choose(Some(Thing::part("U3")));
    bench.wait_for("It is not simulated, so it does nothing here.");
    assert!(!bench.is_there("Nothing is wrong with it."));
}
