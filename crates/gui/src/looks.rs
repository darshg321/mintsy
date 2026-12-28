//! How a project was looked at: what was open, chosen and shown, and where the board was in the window. It is kept with the
//! project, in its `view.toml`, and is there again the next time.
use crate::app::App;
use crate::clock::Instant;
use crate::live::Board;
use crate::middle::Middle;
use crate::stage::{Spot, Thing};
use crate::tools::Tool;
use eframe::egui::Ui;
use serde_json::{Map, Value, json};
use std::time::Duration;

/// Between two times that it is written.
const EVERY: Duration = Duration::from_secs(2);

#[derive(Debug, Default)]
pub struct Looks {
    now: Map<String, Value>,
    saved: Map<String, Value>,
    when: Option<Instant>,
}

impl Looks {
    pub fn of(board: &Board) -> Self {
        Self { now: board.view.clone(), saved: board.view.clone(), when: None }
    }
    /// The file has no word for nothing, so what is nothing is left out.
    pub fn set(&mut self, key: &str, value: Value) {
        match without_nothing(value) {
            Some(value) => _ = self.now.insert(key.to_owned(), value),
            None => _ = self.now.remove(key),
        }
    }
    pub fn get(&self, key: &str) -> &Value {
        self.now.get(key).unwrap_or(&Value::Null)
    }
    pub fn is_empty(&self) -> bool {
        self.now.is_empty()
    }
    /// What has to be written, if anything has changed.
    fn news(&mut self) -> Option<Value> {
        if self.now == self.saved {
            return None;
        }
        self.saved.clone_from(&self.now);
        self.when = Some(Instant::now());
        Some(json!({ "set": self.now }))
    }
}
fn without_nothing(value: Value) -> Option<Value> {
    match value {
        Value::Null => None,
        Value::Array(list) => Some(list.into_iter().filter_map(without_nothing).collect()),
        Value::Object(table) => {
            let table: Map<_, _> = table.into_iter().filter_map(|(key, value)| Some((key, without_nothing(value)?))).collect();
            Some(table.into())
        }
        value => Some(value),
    }
}

impl App {
    /// What is kept for this board.
    pub fn keep(&mut self, key: &str, value: Value) {
        self.looks.set(key, value);
    }
    pub fn kept(&self, key: &str) -> &Value {
        self.looks.get(key)
    }

    /// Everything as it was when this project was looked at last.
    pub fn look_again(&mut self, board: &Board) {
        self.looks = Looks::of(board);
        self.stage.recall(self.looks.get("layers"));
        let looks = &self.looks;
        let is = |key: &str| looks.get(key) == true;
        let text = |key: &str| looks.get(key).as_str();
        let number = |index: usize| looks.get("place").get(index).and_then(Value::as_f64).map(|number| number as f32);
        let place = number(0).zip(number(1)).zip(number(2)).map(|((x, y), scale)| ([x, y], scale));
        self.stage.begin(Spot { back: is("back"), place });
        self.stage.highlight = text("bright").map(str::to_owned);
        self.docks.middle = text("middle").and_then(Middle::named).unwrap_or_default();
        self.on_sheets = self.docks.middle == Middle::Schematic;
        let sheet = board
            .schematic
            .as_ref()
            .and_then(|drawn| drawn.pages.iter().position(|page| Some(page.path.as_str()) == text("sheet")));
        self.sheets.open(sheet.unwrap_or(0));
        if looks.is_empty() {
            return; // nobody has looked at it yet: the docks stay as they are
        }
        self.docks.layers = is("layers_open");
        self.docks.left = is("left");
        self.docks.right = is("right");
        self.docks.tool = text("tool").and_then(Tool::named);
        let part = text("part").map(|name| Thing::Part { name: name.to_owned(), pad: text("pin").map(str::to_owned) });
        self.chosen = part.or_else(|| text("net").map(|net| Thing::Net(net.to_owned())));
    }

    /// Notes how things are now, and has it written once in a while. `at_once`: the board is about to be left.
    pub fn note_looks(&mut self, ui: &Ui, at_once: bool) {
        let Some(is_project) = self.board.as_ref().map(|board| board.project.is_some()) else { return };
        if ui.input(|input| input.pointer.any_down()) && !at_once {
            return;
        }
        let yes = |is: bool| if is { json!(true) } else { Value::Null };
        let (part, pin, net) = match &self.chosen {
            Some(Thing::Part { name, pad }) => (json!(name), json!(pad), Value::Null),
            Some(Thing::Net(net)) => (Value::Null, Value::Null, json!(net)),
            None => (Value::Null, Value::Null, Value::Null),
        };
        let Spot { back, place } = self.stage.spot();
        let round = |number: f32| json!((f64::from(number) * 100.0).round() / 100.0);
        let place = place.map_or(Value::Null, |([x, y], scale)| json!([round(x), round(y), round(scale)]));
        let pages = self.board.as_ref().and_then(|board| board.schematic.as_ref()).map(|drawn| &drawn.pages);
        // the first one is open unless somebody has opened another
        let sheet = Some(self.sheets.now_open()).filter(|sheet| *sheet > 0);
        let sheet = sheet.and_then(|sheet| Some(&pages?.get(sheet)?.path));
        let now = [
            ("left", yes(self.docks.left)),
            ("layers_open", yes(self.docks.layers)),
            ("right", yes(self.docks.right)),
            ("tool", json!(self.docks.tool.map(Tool::title))),
            ("part", part),
            ("pin", pin),
            ("net", net),
            ("bright", json!(self.stage.highlight)),
            ("back", yes(back)),
            ("middle", json!(Some(self.docks.middle).filter(|middle| *middle != Middle::Board).map(Middle::word))),
            ("sheet", json!(sheet)),
            ("place", place),
        ];
        for (key, value) in now {
            self.looks.set(key, value);
        }
        if !is_project {
            return;
        }
        let left = self.looks.when.map_or(Duration::ZERO, |when| EVERY.saturating_sub(when.elapsed()));
        if left.is_zero() || at_once {
            if let Some(news) = self.looks.news() {
                self.tell("project view", news);
            }
        } else if self.looks.now != self.looks.saved {
            ui.request_repaint_after(left);
        }
    }
    /// The window closes: what has not been written yet is written now.
    pub fn keep_looks_at_the_end(&mut self) {
        let is_project = self.board.as_ref().is_some_and(|board| board.project.is_some());
        if let Some(news) = self.looks.news().filter(|_| is_project) {
            // that it could not be written is no reason to stay
            let _ = self.link.call("project view", news);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_nothing_is_not_written() {
        let mut looks = Looks::default();
        assert_eq!(looks.news(), None);
        looks.set("part", json!("U1"));
        looks.set("ignored", json!([{ "kind": "power", "nets": [], "parts": null }]));
        looks.set("port", Value::Null);
        assert_eq!(looks.news(), Some(json!({ "set": { "part": "U1", "ignored": [{ "kind": "power", "nets": [] }] } })));
        assert_eq!(looks.news(), None, "it is written already");
        looks.set("part", Value::Null);
        assert_eq!(looks.news().unwrap()["set"].get("part"), None);
        // the format of the file can hold it
        assert!(toml::to_string(&looks.now).is_ok());
    }
}
