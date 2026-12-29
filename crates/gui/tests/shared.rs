//! One board, seen by the app and by somebody else at once: a terminal or an agent.
#![allow(clippy::unwrap_used)]
mod bench;
use bench::{Bench, demo, folder, volts};
use control::{Desk, Keep};
use gui::shelf::Shelf;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::time::Duration;

/// Another program: it has a desk of its own, and reaches the boards of the app through their sockets only.
struct Other(Arc<Desk>);
impl Other {
    fn new() -> Self {
        linked::register();
        control::keep_apart();
        Self(Desk::new(Keep::Here, None))
    }
    fn call(&self, command: &str, given: Value) -> Value {
        let given = if let Value::Object(given) = given { given } else { Map::new() };
        self.0.call(command, given).unwrap_or_else(|error| panic!("{command}: {error}"))
    }
    fn volts(&self, net: &str) -> f64 {
        self.call("measure", json!({ "at": net }))["volts"].as_f64().unwrap()
    }
}

#[test]
fn a_board_of_another_program_is_shown_live_and_goes_on_without_the_window() {
    let (agent, place) = (Other::new(), folder());
    let board = demo(&place);
    agent.call("load", json!({ "board": board, "project": place.join("shared-lamp") }));
    let mut bench = Bench::empty(Shelf::none());
    bench.wait("the list", |app| app.start.projects.iter().any(|project| project.name == "shared-lamp"));
    bench.wait_for("Running");
    bench.app_mut().load(&board);
    bench.wait("the board", |app| app.board.as_ref().is_some_and(|board| board.is_elsewhere));
    bench.wait("3.3 V", |app| volts(app, "+3V3").is_some_and(|volts| volts > 3.2));
    assert!(bench.is_there("it goes on when this window is closed"), "it is said");
    assert_eq!(bench.app().link.count(), 0, "there is no second one");

    // what a hand does in the window arrives there
    bench.app().link.ask("hold", json!({ "part": "SW1" }));
    bench.wait("SW1 to close", |app| app.now.is_closed("SW1"));
    assert!(agent.volts("/BUTTON") < 0.5);
    // and the other way round, as it happens
    agent.call("release", json!({ "part": "SW1" }));
    bench.wait("SW1 to open", |app| !app.now.is_closed("SW1"));
    agent.call("pause", json!({}));
    bench.wait("the pause", |app| !app.now.running);
    agent.call("run", json!({}));
    // built again: the window asks everything about it once more
    let before = bench.app().board.as_ref().unwrap().generation;
    agent.call("reset", json!({}));
    bench.wait("the new one", |app| app.board.as_ref().is_some_and(|board| board.generation != before));

    bench.app().link.end();
    let time = || agent.call("state", json!({}))["time"].as_f64().unwrap();
    let before = time();
    std::thread::sleep(Duration::from_millis(300));
    assert!(time() > before, "closing the window leaves it on");
    agent.0.end();
    std::fs::remove_dir_all(place).unwrap();
}

#[test]
fn a_board_that_stops_leaves_the_window_and_the_list_at_once() {
    let (agent, place) = (Other::new(), folder());
    let board = demo(&place);
    let mut bench = Bench::empty(Shelf::none());
    let is_running = |app: &gui::app::App, name: &str| app.start.running().any(|other| other == name);
    // one that nothing is kept of is only a running board
    agent.call("load", json!({ "board": board, "temporary": true, "name": "shared-loose" }));
    bench.wait("it to be listed by itself", |app| is_running(app, "shared-loose"));
    bench.click_on("shared-loose ");
    bench.wait("the board", |app| app.board.as_ref().is_some_and(|board| board.name == "shared-loose"));
    agent.call("stop", json!({}));
    bench.wait("the page without a board", |app| app.board.is_none());
    assert!(bench.is_there("shared-loose has been switched off."));
    bench.wait("the list to know it", |app| !is_running(app, "shared-loose"));

    // the same for a project, while only the list is looked at
    agent.call("load", json!({ "board": board, "project": place.join("shared-kept") }));
    bench.wait("it to run", |app| is_running(app, "shared-kept"));
    agent.call("stop", json!({}));
    bench.wait("it to be off", |app| !is_running(app, "shared-kept"));
    assert!(bench.app().start.projects.iter().any(|project| project.name == "shared-kept"), "the project stays");
    std::fs::remove_dir_all(place).unwrap();
}

#[test]
fn an_agent_works_on_the_board_of_the_window() {
    let mut bench = Bench::new();
    let agent = Other::new();
    let name = bench.app().shown().unwrap();
    agent.call("use", json!({ "name": name }));
    agent.call("hold", json!({ "part": "SW1" }));
    bench.wait("SW1 to close", |app| app.now.is_closed("SW1"));
    bench.app().link.ask("release", json!({ "part": "SW1" }));
    bench.wait("SW1 to open", |app| !app.now.is_closed("SW1"));
    bench.pass(Duration::from_millis(100).as_millis() as u64);
    assert!(agent.volts("/BUTTON") > 3.0);
}
