//! What hands do on the board: buttons, switches, knobs and plugs. Which finger is where, and what the board was told last.
use crate::link::{Asked, Link};
use crate::live::{Board, Grip, Now};
use eframe::egui::Event;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// What can keep a button down at the same time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finger {
    /// The mouse or a finger on the picture.
    Pointer = 1,
    /// Space or enter while the keyboard is at the button.
    Focus = 2,
    /// The key for the button that is chosen.
    Key = 4,
    /// The button beside the board.
    Beside = 8,
}

/// What a click takes on the board at least, however short it was and however slow the board is: a program that looks at a button every few milliseconds, and waits
/// until it has stopped bouncing, has to see it.
const DOWN_MS: f64 = 100.0;
const UP_MS: f64 = 50.0;

/// Where the mouse goes after a click that came with all of itself between two pictures: that is for the next picture, because the click is where the mouse is
/// in this one. The place of the first such event.
pub fn after_a_click(events: &[Event]) -> Option<usize> {
    let (mut is_down, mut is_over) = (None, false);
    events.iter().position(|event| {
        match event {
            Event::PointerButton { button, pressed: true, .. } => is_down = Some(*button),
            Event::PointerButton { button, pressed: false, .. } => is_over |= is_down == Some(*button),
            Event::PointerMoved(_) | Event::PointerGone => return is_over,
            _ => {}
        }
        false
    })
}

#[derive(Debug, Default)]
pub struct Hands {
    /// Fingers on each button, as bits.
    down: BTreeMap<String, u8>,
    /// Buttons that stay down until somebody lets them go here.
    kept: BTreeSet<String>,
    /// The button whose click has just kept it down or let it go. The finger that did it does nothing more until it has left,
    /// whether or not shift is still held.
    settled: Option<String>,
    /// What a part was last told, until the board shows it.
    told: BTreeMap<String, Value>,
    asked: Vec<(String, Asked)>,
}

impl Hands {
    pub fn is_held(&self, now: &Now, part: &str) -> bool {
        self.told.get(part).map_or_else(|| now.is_closed(part), |told| *told == true)
    }
    /// Held by a finger right now, not only kept down.
    pub fn is_pressed(&self, part: &str) -> bool {
        self.down.get(part).is_some_and(|fingers| *fingers != 0)
    }
    /// Kept down from here, with no finger on it.
    pub fn is_kept(&self, now: &Now, part: &str) -> bool {
        self.kept.contains(part) && self.is_held(now, part) && !self.is_pressed(part)
    }
    /// The position of a switch among its own, or of a knob from 0 to 1.
    pub fn position<'a>(&'a self, now: &'a Now, part: &str) -> &'a Value {
        self.told.get(part).unwrap_or(&now.state(part)["position"])
    }
    pub fn place_of(&self, now: &Now, part: &str, positions: &[Value]) -> usize {
        if positions.first().is_some_and(|first| first == "open") {
            let closed = self.told.get(part).map_or_else(|| now.is_closed(part), |told| *told == "closed");
            return usize::from(closed);
        }
        let at = self.position(now, part);
        positions
            .iter()
            .position(|position| position == at || position.as_f64().is_some() && position.as_f64() == at.as_f64())
            .unwrap_or(0)
    }

    /// A finger is on a button, or has left it. One that is held already lets go when the finger comes up.
    pub fn finger(&mut self, link: &Link, now: &Now, part: &str, finger: Finger, on: bool) {
        if finger == Finger::Pointer && self.settled.as_deref() == Some(part) {
            if !on {
                self.settled = None;
            }
            return;
        }
        let before = self.down.get(part).copied().unwrap_or(0);
        let after = if on { before | finger as u8 } else { before & !(finger as u8) };
        if before == after {
            return;
        }
        if after == 0 {
            self.down.remove(part);
            self.kept.remove(part);
            self.close(link, part, false);
        } else {
            if before == 0 && !self.is_held(now, part) {
                self.close(link, part, true);
            }
            self.down.insert(part.to_owned(), after);
        }
    }
    /// A click that was over before a picture showed it: `is_new` says that no picture has. With `keeps` the button stays down, or is let go.
    pub fn is_new(&self, part: &str) -> bool {
        !self.is_pressed(part) && self.settled.as_deref() != Some(part)
    }
    pub fn tap(&mut self, link: &Link, now: &Now, part: &str, finger: Finger, keeps: bool) {
        if keeps {
            return self.hold(link, now, part);
        }
        self.finger(link, now, part, finger, true);
        self.finger(link, now, part, finger, false);
    }
    /// The same with the mouse, whose button is still down.
    pub fn hold_by_click(&mut self, link: &Link, now: &Now, part: &str) {
        self.hold(link, now, part);
        self.settled = Some(part.to_owned());
    }
    /// Keeps a button down until somebody lets it go.
    pub fn hold(&mut self, link: &Link, now: &Now, part: &str) {
        let held = self.is_held(now, part);
        self.down.remove(part);
        if held {
            self.kept.remove(part)
        } else {
            self.kept.insert(part.to_owned())
        };
        self.close(link, part, !held);
    }
    fn close(&mut self, link: &Link, part: &str, closed: bool) {
        self.told.insert(part.to_owned(), closed.into());
        let (command, least) = if closed { ("hold", UP_MS) } else { ("release", DOWN_MS) };
        let asked = link.touch(command, json!({ "part": part, "least": least }));
        self.asked.push((part.to_owned(), asked));
    }
    pub fn switch(&mut self, link: &Link, part: &str, to: &Value) {
        self.told.insert(part.to_owned(), to.clone());
        self.asked.push((part.to_owned(), link.touch("switch", json!({ "part": part, "position": to }))));
    }
    pub fn plug(&mut self, link: &Link, plug: &str, into: bool) {
        self.asked.push((plug.to_owned(), link.touch(if into { "plug" } else { "unplug" }, json!({ "part": plug }))));
    }

    /// Nobody can hold a button through a window that is not there.
    pub fn let_go(&mut self, link: &Link) {
        for part in std::mem::take(&mut self.down).into_keys() {
            self.close(link, &part, false);
        }
    }
    /// Forgets what the board shows by now, and returns what went wrong.
    pub fn catch_up(&mut self, board: &Board, now: &Now) -> Option<String> {
        let shows = |part: &String, told: &Value| match board.control(part).map(|control| &control.is) {
            Some(Grip::Button) => *told == now.is_closed(part),
            Some(Grip::Switch(positions)) if positions.first().is_some_and(|first| first == "open") => {
                (*told == "closed") == now.is_closed(part)
            }
            _ => told.as_f64() == now.state(part)["position"].as_f64(),
        };
        self.told.retain(|part, told| !shows(part, told));
        let mut trouble = None;
        let told = &mut self.told;
        self.asked.retain(|(part, asked)| match asked.take() {
            None => true,
            Some(Ok(_)) => false,
            Some(Err(error)) => {
                told.remove(part);
                trouble = Some(error);
                false
            }
        });
        trouble
    }
}
