//! What the app itself can do, by name, and the keys for it. Everyone can have other keys: they are kept in a file.
use crate::tools::Tool;
use eframe::egui;
use egui::{Event, Key, Modifiers};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Action {
    Commands,
    Find,
    Close,
    RunPause,
    Step,
    Usb,
    Restart,
    PowerCycle,
    Load,
    SwitchOff,
    ShowFiles,
    Keep,
    LeftDock,
    BottomDock,
    RightDock,
    Open(Tool),
    NextProblem,
    LastProblem,
    Press,
    Hold,
    Record,
    Copper,
    Compare,
    Whole,
    Closer,
    Farther,
    GoLeft,
    GoRight,
    GoUp,
    GoDown,
    TurnOver,
    Larger,
    Smaller,
    UsualSize,
    Theme,
    Settings,
    Keys,
    Layers,
    BoardView,
    SchematicView,
    BothViews,
    LeaveSheet,
    Highlight,
    Ruler,
    Units,
    Zero,
    Menu,
    Copy,
    About,
    Quit,
}

pub struct Deed {
    pub action: Action,
    /// What it is called in the palette, in tooltips and in the file with the keys.
    pub name: &'static str,
    pub about: &'static str,
    keys: &'static [&'static str],
}
const fn deed(action: Action, name: &'static str, about: &'static str, keys: &'static [&'static str]) -> Deed {
    Deed { action, name, about, keys }
}

/// What the folder of a project can do for its owner: be opened by the program for files, or be handed over by a page.
pub const SHOW: &str = if host::IN_BROWSER { "Download" } else { "Show in files" };

pub static DEEDS: &[Deed] = &[
    deed(Action::Commands, "Commands", "Everything that can be done, by name", &["Ctrl+Shift+P"]),
    deed(Action::Find, "Find a part or net", "Parts, nets, pins, problems and settings of the board", &["Ctrl+P", "Ctrl+F", "/"]),
    deed(Action::Close, "Close", "Closes what is open: the list, what is chosen, the tool", &["Escape"]),
    deed(Action::RunPause, "Run or pause", "Lets time pass on the board, or stops it", &["F5"]),
    deed(Action::Step, "Step", "Lets a millisecond pass while the board is paused", &["F10"]),
    deed(Action::Usb, "Plug USB in or out", "Puts the USB cable into the board or pulls it out", &["P"]),
    deed(
        Action::Restart,
        "Switch on from the start",
        "As when it was loaded. Memories keep what they hold if the board has a project",
        &["Ctrl+Shift+R"],
    ),
    deed(Action::PowerCycle, "Take all power away and back", "Memories keep what is in them", &[]),
    deed(Action::Load, "Open", "A project, or a board of KiCad", &["Ctrl+O"]),
    deed(Action::ShowFiles, SHOW, "The folder of this project", &[]),
    deed(Action::Keep, "Make it a project", "Everything about this board is kept from now on, in a folder that you choose", &[]),
    // a browser closes the page with that key, whatever the page says
    deed(Action::SwitchOff, "Switch off", "Ends this board", if host::IN_BROWSER { &[] } else { &["Ctrl+W"] }),
    deed(Action::LeftDock, "Parts and nets", "The dock at the left: a list of what is on the board", &["Ctrl+B"]),
    deed(Action::BottomDock, "Tools", "The dock at the bottom", &["Ctrl+J"]),
    deed(Action::RightDock, "What is chosen", "The dock at the right: the part or net that was clicked", &["Ctrl+Alt+B"]),
    deed(Action::Open(Tool::Problems), "Problems", "What is wrong with the board", &["Ctrl+Shift+D"]),
    deed(
        Action::Open(Tool::Review),
        "Review",
        "What the layout does: what matters here, what is fine, and whether it can be made",
        &["Ctrl+Shift+V"],
    ),
    deed(Action::Open(Tool::Console), "Console", "What the board prints, and a line to answer", &["Ctrl+`"]),
    deed(Action::Open(Tool::Signals), "Signals", "Record nets: levels with decoded bytes, or voltages", &["Ctrl+Shift+S"]),
    deed(Action::Open(Tool::Power), "Power", "Voltages of the supplies, and what is drawn from them", &["Ctrl+Shift+W"]),
    deed(
        Action::Open(Tool::Radiation),
        "Radiation",
        "The radio noise that the board makes while it runs, against the limits for homes",
        &["Ctrl+Shift+A"],
    ),
    deed(
        Action::Open(Tool::Around),
        "Surroundings",
        "What the sensors feel, static electricity, and transmitters beside the board",
        &["Ctrl+Shift+E"],
    ),
    deed(Action::Open(Tool::Programs), "Programs", "What the processors run, and giving them something else", &["Ctrl+Shift+G"]),
    deed(Action::Open(Tool::Faults), "Faults", "Break something, and mend it", &["Ctrl+Shift+F"]),
    deed(Action::NextProblem, "Next problem", "Goes to the part or net that it is about", &["F8"]),
    deed(Action::LastProblem, "Last problem", "One back", &["Shift+F8"]),
    deed(Action::Press, "Press the chosen button", "It is down for as long as the key is", &["B"]),
    deed(Action::Hold, "Hold the chosen button, or let it go", "It stays down while others are pressed", &["H"]),
    deed(Action::Record, "Record", "Takes the nets of the signals tool for a moment", &["Ctrl+R"]),
    deed(
        Action::Copper,
        "Copper of the layout or ideal wires",
        "Whether edges take time and ring, and supplies sag. The board is switched on again",
        &[],
    ),
    deed(
        Action::Compare,
        "Is it the layout?",
        "Runs the board afresh with ideal wires and with its copper, and says what only one of them finds",
        &[],
    ),
    deed(Action::Whole, "Show the whole board", "As large as fits", &["Home", "0"]),
    deed(Action::Closer, "Closer", "Zooms in", &["+", "="]),
    deed(Action::Farther, "Farther", "Zooms out", &["-"]),
    deed(Action::GoLeft, "Look left", "Moves the view", &["Left"]),
    deed(Action::GoRight, "Look right", "Moves the view", &["Right"]),
    deed(Action::GoUp, "Look up", "Moves the view", &["Up"]),
    deed(Action::GoDown, "Look down", "Moves the view", &["Down"]),
    deed(Action::TurnOver, "Turn the board over", "Front and back", &["F"]),
    deed(Action::Layers, "Appearance", "Layers and kinds of things: shown, dimmed or hidden", &["Ctrl+L"]),
    deed(Action::BoardView, "Board only", "The board alone in the middle", &["Ctrl+1"]),
    deed(Action::SchematicView, "Schematic only", "The schematic alone in the middle, live like the board", &["Ctrl+2"]),
    deed(Action::BothViews, "Board and schematic", "Side by side; what is chosen in one is chosen in the other", &["Ctrl+3"]),
    deed(Action::LeaveSheet, "Up a sheet", "To the sheet that this one is drawn on as a box", &["Alt+Backspace"]),
    deed(Action::Highlight, "Highlight the net", "Keeps the net under the mouse bright and dims the rest, or no longer", &["`"]),
    deed(Action::Ruler, "Ruler", "Measures between two points, or is put away", &["Ctrl+Shift+M"]),
    deed(Action::Units, "Millimetres or mils", "For coordinates and the ruler", &["Ctrl+U"]),
    deed(Action::Zero, "Measure from here", "Distances in the status bar are told from the point under the mouse", &["Space"]),
    deed(Action::Larger, "Larger text", "Makes text, bars and signs larger", &["Ctrl++", "Ctrl+="]),
    deed(Action::Smaller, "Smaller text", "Makes text, bars and signs smaller", &["Ctrl+-"]),
    deed(Action::UsualSize, "Usual text size", "Text, bars and signs as they were at first", &["Ctrl+0"]),
    deed(Action::Theme, "Dark, light, or as the system", "Changes the theme", &[]),
    deed(Action::Settings, "Settings", "Theme, sizes, mouse and keys", &["Ctrl+,"]),
    deed(Action::Keys, "Change the keys", "Shows every key, to give it another one", &["Ctrl+K"]),
    deed(Action::Menu, "Menu", "Everything in its usual order", &["F1"]),
    deed(Action::Copy, "Copy the name", "Of the part or net that is chosen", &["Ctrl+C"]),
    deed(Action::About, "About boardsim", "Version, licences, and what it does not simulate", &[]),
    deed(Action::Quit, "Quit", "Switches the board off and closes the window", &["Ctrl+Q"]),
];

/// A key with what is held down meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Press {
    pub key: Key,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// Those that some keyboards only have together with shift.
const fn is_sign(key: Key) -> bool {
    matches!(key, Key::Plus | Key::Equals | Key::Minus | Key::Slash | Key::Questionmark | Key::Backtick | Key::Quote | Key::Comma)
}
const SIGNS: [(&str, Key); 7] = [
    ("+", Key::Plus),
    ("=", Key::Equals),
    ("-", Key::Minus),
    ("/", Key::Slash),
    ("`", Key::Backtick),
    ("?", Key::Questionmark),
    (",", Key::Comma),
];

impl Press {
    pub const fn new(key: Key, held: Modifiers) -> Self {
        Self { key, ctrl: held.ctrl || held.command, shift: held.shift && !is_sign(key), alt: held.alt }
    }
    /// From words like "Ctrl+Shift+P".
    pub fn read(words: &str) -> Option<Self> {
        let mut press = Self { key: Key::Space, ctrl: false, shift: false, alt: false };
        let mut rest = words.trim();
        // the last one may be a plus itself
        while let Some((held, more)) = rest.split_once('+').filter(|(held, more)| !held.is_empty() && !more.is_empty()) {
            match held.trim().to_ascii_lowercase().as_str() {
                "ctrl" => press.ctrl = true,
                "shift" => press.shift = true,
                "alt" => press.alt = true,
                _ => return None,
            }
            rest = more.trim();
        }
        let sign = SIGNS.iter().find(|(sign, _)| *sign == rest).map(|(_, key)| *key);
        press.key = sign.or_else(|| Key::from_name(rest))?;
        Some(press)
    }
    pub fn words(self) -> String {
        let name = SIGNS.iter().find(|(_, key)| *key == self.key).map_or_else(|| self.key.name(), |(sign, _)| sign);
        let held = [(self.ctrl, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+")];
        held.iter().filter(|(on, _)| *on).map(|(_, name)| *name).chain([name]).collect()
    }
    /// Means the same while a text is being typed.
    fn is_no_text(self) -> bool {
        self.ctrl || self.alt || self.key == Key::Escape || (Key::F1..=Key::F35).contains(&self.key)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Keys(BTreeMap<Action, Vec<Press>>);

impl Keys {
    /// The usual ones, changed as `own` says: `{"Run or pause": ["F5"]}`. What cannot be understood there is left out.
    pub fn new(own: &Map<String, Value>) -> Self {
        let keys = DEEDS.iter().map(|deed| {
            let given = own.get(deed.name).and_then(Value::as_array);
            let read = |list: &mut dyn Iterator<Item = &str>| list.filter_map(Press::read).collect();
            let keys = given
                .map_or_else(|| read(&mut deed.keys.iter().copied()), |list| read(&mut list.iter().filter_map(Value::as_str)));
            (deed.action, keys)
        });
        Self(keys.collect())
    }
    /// What is different from the usual ones, for the file.
    pub fn own(&self) -> Map<String, Value> {
        let usual = Self::new(&Map::new());
        let changed = DEEDS.iter().filter(|deed| self.0.get(&deed.action) != usual.0.get(&deed.action));
        let words = |action: &Action| self.0[action].iter().map(|press| Value::from(press.words())).collect::<Vec<_>>();
        changed.map(|deed| (deed.name.to_owned(), words(&deed.action).into())).collect()
    }
    /// Gives an action this key only, and takes it away from any other.
    pub fn set(&mut self, action: Action, press: Option<Press>) {
        self.0.values_mut().for_each(|keys| keys.retain(|key| Some(*key) != press));
        self.0.insert(action, press.into_iter().collect());
    }
    pub fn reset(&mut self) {
        *self = Self::new(&Map::new());
    }

    /// The first key of an action, as it is written next to its name.
    pub fn words(&self, action: Action) -> String {
        self.0.get(&action).and_then(|keys| keys.first()).map_or_else(String::new, |press| press.words())
    }
    pub fn all(&self, action: Action) -> String {
        let keys = self.0.get(&action).map_or(&[][..], Vec::as_slice);
        keys.iter().map(|press| press.words()).collect::<Vec<_>>().join(", ")
    }

    /// Takes the keys with a meaning out of the input: what has been pressed, and what has been let go.
    pub fn take(&self, ctx: &egui::Context) -> Vec<(Action, bool)> {
        let typing = ctx.egui_wants_keyboard_input();
        // space and enter are for the button that the keyboard is at
        let at_button = ctx.memory(|memory| memory.focused().is_some());
        let mut found = Vec::new();
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                let Event::Key { key, pressed, modifiers, repeat, .. } = event else { return true };
                let press = Press::new(*key, *modifiers);
                if !pressed {
                    // a key that comes up ends whatever it began, no matter what else is held by then
                    let began = self.0.iter().filter(|(_, keys)| keys.iter().any(|own| own.key == *key));
                    found.extend(began.map(|(action, _)| (*action, false)));
                    return true;
                }
                if at_button && matches!(key, Key::Space | Key::Enter) || typing && !press.is_no_text() {
                    return true;
                }
                let Some((action, _)) = self.0.iter().find(|(_, keys)| keys.contains(&press)) else { return true };
                let again = matches!(
                    action,
                    Action::GoLeft | Action::GoRight | Action::GoUp | Action::GoDown | Action::Closer | Action::Farther
                );
                if !repeat || again {
                    found.push((*action, true));
                }
                false
            });
        });
        found
    }
}

pub fn deed_of(action: Action) -> &'static Deed {
    DEEDS.iter().find(|deed| deed.action == action).unwrap_or(&DEEDS[0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_key_is_readable_and_means_one_thing() {
        let mut seen = BTreeMap::new();
        for deed in DEEDS {
            for words in deed.keys {
                let press = Press::read(words).unwrap_or_else(|| panic!("{words} of {}", deed.name));
                assert_eq!(press.words(), *words);
                assert_eq!(seen.insert(press.words(), deed.name), None, "{words}");
            }
            assert_eq!(DEEDS.iter().filter(|other| other.name == deed.name).count(), 1, "{}", deed.name);
        }
        assert_eq!(Press::read("Ctrl++").map(Press::words), Some("Ctrl++".into()));
        assert!(Press::read("Hyper+X").is_none() && Press::read("").is_none() && Press::read("Ctrl+Nothing").is_none());
    }

    #[test]
    fn own_keys_replace_the_usual_ones() {
        let own = json!({ "Run or pause": ["Space"], "No such thing": ["X"], "Step": [] });
        let mut keys = Keys::new(own.as_object().unwrap());
        assert_eq!(
            (keys.words(Action::RunPause), keys.words(Action::Step), keys.words(Action::Find)),
            ("Space".into(), String::new(), "Ctrl+P".into())
        );
        assert_eq!(Value::from(keys.own()), json!({ "Run or pause": ["Space"], "Step": [] }));
        // a key can only have one meaning
        keys.set(Action::Step, Press::read("Space"));
        assert_eq!((keys.words(Action::RunPause), keys.words(Action::Step)), (String::new(), "Space".into()));
        keys.reset();
        assert!(keys.own().is_empty());
    }
}
