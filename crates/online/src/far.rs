//! The side of the simulation: gets orders from the window, lets time pass on the board, and tells what is new. Everything
//! arrives and leaves as a `Parcel`, because this runs in a worker, which shares nothing with the page.
//!
//! Orders: `{"ask": number, "command", "arguments"}`, `{"draw": number, "file"}`, `{"give": path, "for"}`, and files as `file::pack` writes them.
//! What is told, by "is": "answer" (of an order), "drawn", "live" (the board as it is now), "board" (what stays the same until it
//! is built again, after its first "live"), "gone" (no board any more), "trouble", and files that the program has written.
use crate::bring;
use crate::zip::{self, Packed};
use control::commands::{Does, find};
use control::file;
use control::parcel::{Parcel, Teller};
use control::{Asked, Desk, Keep, Live, turn};
use host::time::Duration;
use serde_json::{Map, Value, json};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

/// These take seconds in which the board would stand still. So another worker does them, with a copy of the files: it switches the
/// same project on for a moment.
const LONG: &[&str] = &["review", "compare"];

pub struct Far {
    desk: Arc<Desk>,
    /// Number of the order, and where its answer will come from.
    waiting: Vec<(u64, Receiver<Result<Value, String>>)>,
    /// Session, generation and sequence that were told last.
    told: Option<(String, u64, u64)>,
    teller: Teller,
    out: Vec<Parcel>,
    /// Orders for another worker, with the files that they need.
    aside: Vec<Parcel>,
    /// Files for the visitor, and what for: "save", "show" or "play".
    gifts: Vec<(Packed, String)>,
}

impl Default for Far {
    fn default() -> Self {
        Self::new()
    }
}

impl Far {
    pub fn new() -> Self {
        Self {
            desk: Desk::new(Keep::Here, None),
            waiting: Vec::new(),
            told: None,
            teller: Teller::default(),
            out: Vec::new(),
            aside: Vec::new(),
            gifts: Vec::new(),
        }
    }

    /// Reads the library, which the first board would have to wait for otherwise.
    pub fn warm(&self) {
        let given = json!({ "text": "resistor" });
        let _ = self.desk.call("parts search", given.as_object().cloned().unwrap_or_default());
    }

    /// Does what the window wants.
    pub fn order(&mut self, parcel: Parcel) {
        let head = &parcel.head;
        if let Some(number) = head["ask"].as_u64() {
            let given = head["arguments"].as_object().cloned().unwrap_or_default();
            let is_long = head["command"].as_str().is_some_and(|name| LONG.contains(&name)) && !given.contains_key("board");
            // one that comes from there is done here, or it would be passed on for ever
            let is_passed_on = head["aside"] == true;
            if let Some(project) = (is_long && !is_passed_on).then(|| self.project()).flatten() {
                let mut order = parcel;
                order.head["aside"] = true.into();
                let command = order.head["command"].as_str().and_then(find);
                if command.is_some_and(|command| matches!(command.does, Does::Either(..))) {
                    order.head["arguments"]["board"] = project;
                } else {
                    // it is about a board that runs, so there has to be one
                    self.aside.push(Parcel::new(json!({ "ask": 0, "command": "load", "arguments": { "board": project } })));
                }
                return self.aside.push(order);
            }
            match self.desk.ask(head["command"].as_str().unwrap_or_default(), given) {
                Asked::Now(result) => {
                    self.follow(); // what it has changed is known before the answer
                    self.answer(number, result);
                }
                Asked::Later(answer) => self.waiting.push((number, answer)),
            }
        } else if let Some(number) = head["draw"].as_u64() {
            let mut answer = Parcel::new(json!({ "is": "drawn", "number": number }));
            answer.head["drawing"] = drawing(&mut answer, kicad::draw(Path::new(head["file"].as_str().unwrap_or_default())).ok());
            self.out.push(answer);
        } else if let Some(path) = head["give"].as_str() {
            let what = head["for"].as_str().unwrap_or_default().to_owned();
            match bring::give(Path::new(path), zip::now()) {
                Ok(file) => self.gifts.push((file, what)),
                Err(error) => self.out.push(Parcel::new(json!({ "is": "trouble", "text": error }))),
            }
        } else if let Some((path, change)) = file::unpack(parcel) {
            host::memory::apply(path, change);
        }
        self.news();
    }
    /// The folder of the project that runs.
    fn project(&self) -> Option<Value> {
        let session = self.desk.session().filter(|(_, session)| !session.live().ended);
        session
            .and_then(|_| self.desk.call("board", Map::new()).ok())
            .map(|mut board| board["project"]["folder"].take())
            .filter(Value::is_string)
    }
    fn answer(&mut self, number: u64, result: Result<Value, String>) {
        self.out.push(Parcel::new(match result {
            Ok(result) => json!({ "is": "answer", "number": number, "result": result }),
            Err(error) => json!({ "is": "answer", "number": number, "error": error }),
        }));
    }

    /// Lets the board run for about this long. Returns how soon it wants that again; `None` without a board.
    pub fn turn(&mut self, time: Duration) -> Option<Duration> {
        let next = turn(time);
        self.news();
        next
    }

    /// Collects everything that the window does not know yet.
    fn news(&mut self) {
        // the board first: whoever gets an answer sees its effect in what is there already
        self.follow();
        let mut done = Vec::new();
        self.waiting.retain(|(number, answer)| match answer.try_recv() {
            Err(TryRecvError::Empty) => true,
            Err(TryRecvError::Disconnected) => {
                done.push((*number, Err("the board was switched off meanwhile".into())));
                false
            }
            Ok(result) => {
                done.push((*number, result));
                false
            }
        });
        for (number, result) in done {
            self.answer(number, result);
        }
    }
    fn follow(&mut self) {
        let session = self.desk.session().map(|(name, session)| (name, session.live())).filter(|(_, live)| !live.ended);
        let Some((name, live)) = session else {
            if self.told.take().is_some() {
                self.out.push(Parcel::new(json!({ "is": "gone" })));
            }
            return;
        };
        let known = self.told.replace((name.clone(), live.generation, live.sequence));
        let is_known = known.as_ref().is_some_and(|(own, generation, _)| (own, *generation) == (&name, live.generation));
        if is_known && known.is_some_and(|(_, _, sequence)| sequence == live.sequence) {
            return;
        }
        if !is_known {
            self.teller = Teller::default();
        }
        let mut parcel = self.teller.tell(&live);
        parcel.head["is"] = json!("live");
        self.out.push(parcel);
        if !is_known {
            let board = self.meet(&name, &live);
            self.out.push(board);
        }
    }
    /// Everything about a board that is new or has been built again.
    fn meet(&self, name: &str, live: &Live) -> Parcel {
        let mut parcel = Parcel::new(json!({ "is": "board", "name": name, "generation": live.generation }));
        for about in ["board", "settings", "controls"] {
            // only news of the same board get to the window, so nothing has changed meanwhile
            match self.desk.call(about, Map::new()) {
                Ok(result) => parcel.head[about] = result,
                Err(error) => parcel.head["trouble"] = json!(error),
            }
        }
        parcel.head["drawing"] = drawing(&mut parcel, live.drawn.drawing().ok());
        let schematic = kicad::draw_schematic(&live.drawn.schematic, live.drawn.variant.as_deref()).ok();
        let schematic = schematic.and_then(|schematic| serde_json::to_vec(&schematic).ok());
        parcel.head["schematic"] = schematic.map_or(Value::Null, |schematic| json!(parcel.add(schematic)));
        parcel
    }

    /// What there is to tell the window since the last time.
    pub fn take(&mut self) -> Vec<Parcel> {
        std::mem::take(&mut self.out)
    }
    /// Orders for another worker. First come all files, then the orders.
    pub fn aside(&mut self, folders: &[&Path]) -> Vec<Parcel> {
        let orders = std::mem::take(&mut self.aside);
        if orders.is_empty() {
            return orders;
        }
        let files = host::memory::everything(folders).into_iter().map(|(path, change)| file::pack(&path, change));
        files.chain(orders).collect()
    }
    pub fn gifts(&mut self) -> Vec<(Packed, String)> {
        std::mem::take(&mut self.gifts)
    }
    /// What the program has written below these folders since the last time, for the storage and the window.
    pub fn files(folders: &[&Path]) -> Vec<Parcel> {
        host::memory::changes(folders).into_iter().map(|(path, change)| file::pack(&path, change)).collect()
    }
}

/// Adds a drawing, and returns its place. `null` without one.
fn drawing(parcel: &mut Parcel, drawing: Option<kicad::Drawing>) -> Value {
    let drawing = drawing.and_then(|drawing| serde_json::to_vec(&drawing).ok());
    drawing.map_or(Value::Null, |drawing| json!(parcel.add(drawing)))
}
