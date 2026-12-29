//! The table of all commands. A new feature is one more line here.
// Commands have one signature, whether they can fail or not.
#![allow(clippy::unnecessary_wraps)]
mod act;
mod change;
mod connect;
mod copper;
mod entry;
#[cfg(target_os = "linux")]
pub mod exec;
#[cfg(not(target_os = "linux"))]
#[path = "../browser/exec.rs"]
pub mod exec;
mod hands;
mod library;
mod look;
mod meter;
mod params;
mod parts;
mod project;
mod record;
mod review;
mod serial;
mod sheets;
mod time;

pub use look::{is_good, listed, over, plan};
pub(crate) use parts::compile;
pub use record::png;

use crate::World;
use crate::args::{Arg, Args, Kind, may, need, on};
use board::Ns;
use serde_json::{Map, Value, json};

pub struct Command {
    /// One or two words: "measure", "serial read".
    pub name: &'static str,
    /// One line for people and for agents that choose from a list.
    pub about: &'static str,
    pub args: &'static [Arg],
    pub does: Does,
}

#[derive(Clone, Copy)]
pub enum Does {
    /// Needs no running board.
    Alone(fn(&Args) -> Result<Value, String>),
    /// Works on the running board.
    Board(fn(&mut World, &Args) -> Result<Answer, String>),
    /// Works on a board of its own if one is given, else on the running one.
    Either(fn(&Args) -> Result<Value, String>, fn(&mut World, &Args) -> Result<Answer, String>),
    /// Starts, finds or ends a running board: `Desk` does it.
    Desk,
}

pub enum Answer {
    Now(Value),
    /// Simulated time has to pass first.
    Later(Wait),
    /// Work that needs the board no longer: it is done beside it, and the board goes on or stays paused meanwhile.
    Aside(Work),
}

type Work = Box<dyn FnOnce() -> Result<Value, String> + Send>;

type Early = Box<dyn FnMut(&mut World) -> bool>;
type Then = Box<dyn FnOnce(&mut World) -> Result<Answer, String>>;

pub struct Wait {
    pub until: Ns,
    /// Ends the wait before that.
    pub early: Option<Early>,
    pub then: Then,
}

impl Wait {
    fn until(until: Ns, then: impl FnOnce(&mut World) -> Result<Value, String> + 'static) -> Answer {
        Answer::Later(Self { until, early: None, then: Box::new(|world| then(world).map(Answer::Now)) })
    }
}

impl Command {
    /// As one word, for clients that allow no spaces: "`serial_read`".
    pub fn word(&self) -> String {
        self.name.replace(' ', "_")
    }
    /// It needs nothing more, changes nothing and lets no time pass, so a form can ask it at once. Everything else waits for a click.
    pub fn is_question(&self) -> bool {
        // with the space: "Listen to a speaker" makes a recording
        let asks = ["What ", "List ", "How ", "Everything ", "Serial ports ", "USB devices "];
        let waits = |arg: &Arg| arg.needed || matches!(arg.name, "seconds" | "ms");
        !self.args.iter().any(waits) && asks.iter().any(|start| self.about.starts_with(start))
    }
    /// JSON Schema of the arguments as one object.
    pub fn schema(&self) -> Value {
        let property = |arg: &Arg| {
            let mut schema = arg.kind.schema();
            schema["description"] = arg.about.into();
            (arg.name.to_owned(), schema)
        };
        let properties: Map<String, Value> = self.args.iter().map(property).collect();
        let needed: Vec<&str> = self.args.iter().filter(|arg| arg.needed).map(|arg| arg.name).collect();
        json!({ "type": "object", "properties": properties, "required": needed, "additionalProperties": false })
    }
}

const fn command(name: &'static str, about: &'static str, args: &'static [Arg], does: Does) -> Command {
    Command { name, about, args, does }
}

const FULL: Arg = may("full", Kind::Flag, "everything there is, instead of the short form");
const BOARD: Arg = need(
    "board",
    Kind::Text,
    "a KiCad project: its folder, .kicad_pro, .kicad_sch, .kicad_pcb or exported .net; or a board.toml",
);
const PHYSICS: Arg = may(
    "physics",
    Kind::One(&["real", "ideal"]),
    "\"ideal\" leaves the copper of the layout out this time: working it out takes some seconds when a board is new",
);
const FAULTS: Arg = may(
    "faults",
    Kind::Texts,
    "break something first: \"cut U2.1\", \"swap U2.13 U2.14\", \"short /SCL GND\", \"value R23 10k\", \"remove R19\", \"move ESC1.M1 J2.4\"",
);
const PROJECT: Arg = need("name", Kind::Text, "which project; `projects` lists them");
const CHOSEN: Arg = need(
    "folder",
    Kind::File,
    "the folder that the user chose. Empty or new, it becomes the project; otherwise a new one is made in it",
);
const CALLED: Arg = may("name", Kind::Text, "what a new folder is called; after the board otherwise");
const NEW_PLACE: Arg = need("folder", Kind::File, "where to: a new folder, or one that it goes into");
const OF: Arg = may("board", Kind::Text, "a project by its name; the running board otherwise");
const KEEP: Arg = on("keep", "with false it is not kept in the project");
const INTO: Arg = may("into", Kind::File, "the library folder that is meant; ~/.config/boardsim/library otherwise");
const PART: Arg = need("part", Kind::Text, "reference of a part or plug, like U1");
const REACT: Arg =
    may("react", Kind::Number, "milliseconds the board gets to react before the answer, 200 otherwise; with 0 no time passes");
const LEAST: Arg = may(
    "least",
    Kind::Number,
    "milliseconds since the button was moved last, if fewer have passed: for a hand that is quicker than the board; 0 otherwise",
);
const PORT: Arg = may("port", Kind::Text, "which serial port: its number, or a part of its name; needed if several are open");

const fn library_examples() -> &'static [&'static str] {
    ::library::Example::NAMES
}

pub fn all() -> &'static [Command] {
    COMMANDS
}

/// By name, with spaces or as one word.
pub fn find(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|command| command.name == name || command.word() == name)
}

#[rustfmt::skip] // one block per command
static COMMANDS: &[Command] = &[
    // ---- running boards
    command("load", "Switch a board on, with its project; says what is simulated, what the library lacks and what is wrong", &[
        need("board", Kind::Text, "a known project by its name, a project's folder, or a KiCad project: its folder, .kicad_pro, .kicad_sch or .kicad_pcb; or a board.toml"),
        may("project", Kind::File, "the folder that keeps everything about this board, for its first time. The user has to choose it: ask, do not make one up. A new folder is made there if it has other things in it"),
        may("temporary", Kind::Flag, "without a project: nothing is kept"),
        FAULTS,
        PHYSICS,
        may("blank", Kind::Flag, "leave the processors without their programs"),
        may("name", Kind::Text, "what to call it; the project's name otherwise"),
        may("paused", Kind::Flag, "let no time pass until `run`"),
        may("no_usb", Kind::Flag, "keep its USB devices out of this computer, for the commands here only"),
    ], Does::Desk),
    command("sessions", "List the boards that are running on this computer", &[], Does::Desk),
    command("use", "Choose the running board that the next commands are for", &[need("name", Kind::Text, "name from `sessions`")], Does::Desk),
    command("stop", "Switch a running board off for good", &[may("name", Kind::Text, "which one; the current one otherwise")], Does::Desk),
    // ---- projects
    command("projects", "List the known projects: the folders that keep all about a board, with when and how they ran last", &[], Does::Alone(project::list)),
    command("project plan", "Say which folder would become the project of a board, without making anything", &[BOARD, CHOSEN, CALLED], Does::Alone(project::plan)),
    command("project new", "Make the project of a board without switching it on; the KiCad files are only read", &[BOARD, CHOSEN, CALLED], Does::Alone(project::new)),
    command("project rename", "Give a project and its folder another name", &[PROJECT, need("to", Kind::Text, "the new name")], Does::Alone(project::rename)),
    command("project move", "Move a project, also to another disk", &[PROJECT, NEW_PLACE], Does::Alone(project::move_to)),
    command("project copy", "Copy a project with all that is in it", &[PROJECT, NEW_PLACE], Does::Alone(project::copy)),
    command("project delete", "Put a project into the trash", &[PROJECT], Does::Alone(project::delete)),
    command("project forget", "Take a project off the list; its folder stays as it is", &[PROJECT], Does::Alone(project::forget)),
    command("project view", "What the app remembers about how the running board was looked at", &[
        may("set", Kind::Table, "remember this instead"),
    ], Does::Board(project::view)),
    command("runs", "When a board was on, for how long, and what was wrong then; newest first", &[OF], Does::Either(project::runs, project::runs_here)),
    command("recordings", "What was recorded: logic, voltages, screens, sound, serial ports; newest first, with their files", &[OF], Does::Either(project::recordings, project::recordings_here)),
    command("recording", "One earlier recording of levels or voltages, in full", &[
        need("name", Kind::Text, "its name from `recordings`"), OF,
    ], Does::Either(project::recording, project::recording_here)),
    // ---- without a running board
    command("check", "Look a board over without its programs: parts missing in the library, supplies, wiring, copper against schematic", &[
        BOARD, FAULTS, FULL,
    ], Does::Alone(look::check)),
    command("test", "Run a board with its programs for a while and judge it: supplies, processors, what they print, findings", &[
        BOARD, FAULTS, PHYSICS,
        may("seconds", Kind::Number, "simulated time, 5 otherwise"),
    ], Does::Alone(look::test)),
    command("review", "Judge the layout: can a maker make it and at what extra cost, what matters on this board and what of the usual advice does not, each with the number that decides", &[
        may("board", Kind::Text, "a KiCad project or its .kicad_pcb; otherwise the running board"),
        may("maker", Kind::NameOrFile, "a name from `makers`, `all` to compare them, or a .toml file in the same form; the one of the project or jlcpcb otherwise"),
        FAULTS,
        may("area", Kind::Texts, "only these: supplies, heat, signals, radiation, radio, crystals, analog, protection, voltage, mechanics, test, assembly, making"),
        may("amps", Kind::Texts, "what a part takes or a net carries where nobody knows it: \"U2=4\", \"U2:/5V=300mA\" at one of its supplies, \"/5V=2\"; \"U2=\" forgets it. The project of a running board keeps it"),
        may("report", Kind::File, "write the whole review as one page here: a .html or .md file"), FULL,
    ], Does::Either(review::alone, review::on_board)),
    command("makers", "Makers of boards whose limits are known", &[], Does::Alone(review::makers)),
    command("exec", "Run a program on this computer, like a flasher or a script, with a board plugged in: the running one, or one of its own; it finds no real devices", &[
        may("board", Kind::Text, "a KiCad project or board.toml, switched on just for this program; otherwise the running board"),
        need("program", Kind::Texts, "the program and its arguments; on a command line after --"),
        may("background", Kind::Flag, "answer when it has started; `exec read` has its output, and the board can be used meanwhile. Not with a board of its own"),
        may("after", Kind::Number, "simulated seconds until the program starts; otherwise 1 with a board of its own, or when the running one has its devices"),
        may("blank", Kind::Flag, "with a board of its own: do not load the programs that the board file loads over USB"),
        may("real_time", Kind::Flag, "with a board of its own: never faster than the real one"), FAULTS, PHYSICS,
        may("from", Kind::Table, "where it is started: `folder`, `environment`, `terminal`; a command line gives its own"),
    ], Does::Either(exec::run, exec::on_board)),
    command("exec read", "What the program that `exec` started has printed since the last read, and how it ended", &[
        may("seconds", Kind::Number, "wait at most this long, in simulated time, for its end"),
        may("until", Kind::Text, "wait until it has printed this"),
    ], Does::Board(exec::read)),
    command("exec stop", "End that program, as Ctrl-C does", &[], Does::Board(exec::stop)),
    // ---- what it is
    command("board", "What is on the board: parts, plugs, programs, supplies, ports, screens, and what the library lacks", &[FULL], Does::Board(look::board)),
    command("state", "How it is doing now: time, processors, supplies, LEDs, serial ports, findings", &[FULL], Does::Board(look::state)),
    command("findings", "What is wrong, worst first", &[
        may("all", Kind::Flag, "small notes too"),
        may("about", Kind::Text, "only those that name this part or net"),
    ], Does::Board(look::findings)),
    command("part", "Everything about one part: state, settings, pins with nets and voltages, library entry", &[PART], Does::Board(look::part)),
    command("nets", "List nets with their voltages", &[may("like", Kind::Text, "only those whose name contains this")], Does::Board(look::nets)),
    command("net", "One net: voltage and every pin on it", &[need("net", Kind::Text, "a net, or a pin like U1.5")], Does::Board(look::net)),
    command("measure", "Multimeter: voltage at a net, with the current at a pin, or everything about a part with its power and temperature", &[
        need("at", Kind::Text, "a net, a pin like U1.5, or a part like U1"),
        may("against", Kind::Text, "the other probe, a net or pin; ground otherwise"),
    ], Does::Board(meter::measure)),
    command("consumption", "Where the power goes: what supplies deliver, which parts take most and get warm, how long a battery lasts", &[
        may("seconds", Kind::Number, "average over this simulated time, 0.1 otherwise; with 0 no time passes"), FULL,
    ], Does::Board(meter::consumption)),
    // ---- time
    command("run", "Let time pass: for some seconds, or on and on", &[
        may("seconds", Kind::Number, "simulated time to run now; the answer comes afterwards"),
    ], Does::Board(time::run)),
    command("pause", "Stop time", &[], Does::Board(time::own)),
    command("step", "Let a short time pass while paused", &[may("seconds", Kind::Number, "0.001 otherwise")], Does::Board(time::step)),
    command("speed", "How fast time passes while running", &[need("to", Kind::Any, "\"max\", or simulated seconds per second: 1 is real time")], Does::Board(time::own)),
    command("reset", "Switch the board on again from the start; memories keep what they hold", &[
        may("as_new", Kind::Flag, "as from the factory: memories as first loaded, nothing set, plugged or broken by you"),
    ], Does::Board(time::reset)),
    command("power", "Take all supplies away, give them back, or both one after the other; memories keep their contents", &[
        need("to", Kind::One(&["on", "off", "cycle"]), "what to do"),
    ], Does::Board(time::power)),
    // ---- hands on the board
    command("settings", "What can be changed about parts: buttons, supplies, what sensors feel, plugs", &[may("part", Kind::Text, "only this part")], Does::Board(act::settings)),
    command("set", "Change a setting of a part", &[
        PART, need("key", Kind::Text, "name from `settings`"), need("value", Kind::Any, "new value: a number, true, a text, [x, y, z]"),
    ], Does::Board(act::set)),
    command("controls", "What a hand can do on the board: buttons, switches, knobs and plugs, with their state", &[], Does::Board(hands::controls)),
    command("press", "Press a push button and let it go; says what changed meanwhile and afterwards", &[
        PART, may("ms", Kind::Number, "how long, in milliseconds; 100 otherwise"), REACT,
    ], Does::Board(hands::press)),
    command("hold", "Press a push button and keep it down until `release`, for example to press another one meanwhile", &[PART, REACT, LEAST], Does::Board(hands::hold)),
    command("release", "Let a held button go", &[PART, REACT, LEAST], Does::Board(hands::release)),
    command("switch", "Move a switch, jumper or knob, which stays there", &[
        PART, may("position", Kind::Any, "on or off, a number from `controls`, 0 to 1 for a knob, or clicks for a dial; the other position or one click more otherwise"), REACT,
    ], Does::Board(hands::switch)),
    command("plug", "Put a cable, supply, battery, card or module into its connector while the board runs; with `model`, something new", &[
        need("part", Kind::Text, "the connector or the plug, from `controls`; for something new a name of its own, like CARD1"),
        may("model", Kind::Text, "something new: what it is; `plugs` lists the models. The board starts again with it"),
        may("at", Kind::Text, "something new: the connector it goes into. Contacts that are called alike meet, `wires` says the others"),
        may("wires", Kind::Table, "its contacts and where they go: {\"VBUS\": \"J1.A4\", \"GND\": [\"J1.A1\", \"J1.A12\"]}"),
        may("params", Kind::Table, "its figures, like {\"volts\": 5}"), may("called", Kind::Text, "something new: what it is called, like Bench supply"), REACT,
    ], Does::Board(hands::plug)),
    command("unplug", "Pull a cable, battery, card or module out of its connector while the board runs", &[
        need("part", Kind::Text, "the connector or the plug, from `controls`"),
        may("remove", Kind::Flag, "for good: something that was put on with `plug` and `model` is taken off the board, which starts again without it"), REACT,
    ], Does::Board(hands::unplug)),
    command("plugs", "What is plugged in or fits, and what else there is to plug in", &[
        may("at", Kind::Text, "a connector: its pins, and what could go in there"), may("model", Kind::Text, "with `at`: which of its contacts would meet which pin"),
        may("full", Kind::Flag, "with `at`: every sensor of the library too, also where its contacts are not on this connector"),
    ], Does::Board(hands::plugs)),
    command("fault", "Break something, and switch the board on again with it", &[need("fault", Kind::Text, "like \"cut U2.1\" or \"short /SCL GND\"")], Does::Board(act::fault)),
    command("faults", "What has been broken", &[], Does::Board(act::faults)),
    command("repair", "Undo a fault and switch the board on again", &[may("fault", Kind::Text, "which one; all otherwise")], Does::Board(act::repair)),
    command("value", "Say what a part is where the drawing does not, like the frequency of a crystal, and switch the board on again; the KiCad files stay as they are", &[
        PART, may("value", Kind::Any, "as it would be written on the schematic: 12MHz, 4k7, 100n. Without anything: what is known now"),
        may("figures", Kind::Table, "figures that no value says, by the names in the answer: {\"volts_max\": 16}"),
        may("fitted", Kind::Flag, "whether it is on the board at all, whatever the drawing says"),
        may("as_drawn", Kind::Flag, "forget what was said here"),
    ], Does::Board(act::value)),
    command("physics", "Whether the copper of the layout takes part: edges that take time, ring and couple, supplies that sag", &[
        may("level", Kind::One(&["real", "ideal"]), "change it, and switch the board on again"),
    ], Does::Board(copper::physics)),
    command("spectrum", "What the board radiates while it runs, wire by wire, against the limits for homes at 3 m", &[
        may("ms", Kind::Number, "how long to count edges, 200 otherwise"), may("all", Kind::Flag, "all wires and the whole spectrum"),
    ], Does::Board(copper::spectrum)),
    command("strike", "A discharge of static electricity into a wire that leads to a contact, and where it gets to", &[
        need("net", Kind::Text, "a net like /USB_DP, or a pin like J1.A6"), may("kv", Kind::Number, "kilovolts, 4 otherwise; may be negative"),
    ], Does::Board(copper::strike)),
    command("field", "Puts the board into the field of a transmitter, like a phone beside it, and shows what its wires pick up", &[
        may("volts_per_metre", Kind::Number, "3 is what homes have to stand, 0 takes the field away; without it the present one is shown"),
        may("mhz", Kind::Number, "its frequency, 900 otherwise"),
    ], Does::Board(copper::field)),
    command("compare", "Runs the board afresh with ideal wires and with the copper of its layout, and shows what only one of them finds", &[
        may("ms", Kind::Number, "how long in board time; otherwise until the problems of this board have come again, 15 minutes at most"),
        may("do", Kind::One(&["start", "progress", "stop"]), "\"progress\" says how far it is, \"stop\" ends it with what is known by then"),
    ], Does::Board(copper::compare)),
    command("edge", "How an edge on a net arrives at each pin and at the wires beside it", &[
        need("net", Kind::Text, "a net like /SCK, or a pin like U2.6"),
        may("way", Kind::One(&["up", "down"]), "which edge, up otherwise"),
        may("volts", Kind::Flag, "with the voltage over time"),
    ], Does::Board(copper::edge)),
    command("program", "Give a processor another program and switch the board on again", &[
        need("processor", Kind::Text, "its reference"), need("file", Kind::Files, "firmware or bitstream. Several that belong together become one image: each finds its address in a list beside it (flasher_args.json, manifest.json), in its name or by what it holds, or gets it here, 0x8000=FILE. A build folder will do as well"),
        may("into", Kind::Text, "put it into this memory chip before power-on; as before if nothing is said here or at `over`, \"\" for none"),
        may("offset", Kind::Whole, "bytes from the start of that chip"),
        may("over", Kind::Text, "load it through this USB chip after power-on"),
        may("pins", Kind::Table, "what the programming tool drives there: {\"cs\": \"ADBUS3\"}"),
        may("plan", Kind::Flag, "only say which file would go where"),
    ], Does::Board(act::program)),
    command("memory", "Read a memory chip or card, or save it to a file", &[
        PART, may("offset", Kind::Whole, "first byte"), may("length", Kind::Whole, "bytes to show, 256 otherwise"),
        may("file", Kind::File, "write all of it here"),
    ], Does::Board(act::memory)),
    // ---- serial ports and USB
    command("usb", "USB devices of the board that a computer sees, with their serial ports", &[], Does::Board(serial::usb)),
    command("usb connect", "Plug all USB devices of the board into this computer, also keyboards, mice, disks and network adapters, which do not come by themselves like the others", &[], Does::Board(serial::connect)),
    command("usb disconnect", "Take them out again, for as long as this board runs; the serial ports are then for the commands here", &[], Does::Board(serial::disconnect)),
    command("setup usb", "What an administrator has to allow once for `usb connect`, as commands to run; nothing is run", &[], Does::Alone(serial::setup)),
    command("serial list", "Serial ports of the board", &[], Does::Board(serial::list)),
    command("serial read", "What a serial port received since the last read", &[
        PORT, may("seconds", Kind::Number, "wait at most this long, in simulated time"),
        may("until", Kind::Text, "wait until this text has come"),
    ], Does::Board(serial::read)),
    command("serial write", "Send a line to the board", &[
        need("text", Kind::Text, "a line end is added"), PORT, may("raw", Kind::Flag, "add no line end"),
        may("end", Kind::One(&["lf", "cr", "crlf"]), "what ends the line, lf otherwise; the prompt of MicroPython and most command lines want cr"),
    ], Does::Board(serial::write)),
    command("serial open", "Open a serial port, which can reset some boards, or change its speed", &[
        PORT, may("baud", Kind::Whole, "115200 otherwise"),
    ], Does::Board(serial::open)),
    command("serial close", "Close a serial port", &[PORT], Does::Board(serial::close)),
    // ---- instruments
    command("capture", "Logic analyser: edges, frequencies and decoded bytes of nets", &[
        need("nets", Kind::Texts, "nets or pins"), may("seconds", Kind::Number, "0.005 otherwise"),
        may("file", Kind::File, "write a VCD file for PulseView or GTKWave here; into the project otherwise"), KEEP, FULL,
    ], Does::Board(record::capture)),
    command("scope", "Oscilloscope: voltages of nets over time", &[
        need("nets", Kind::Texts, "nets or pins"), may("seconds", Kind::Number, "0.01 otherwise"),
        may("samples", Kind::Whole, "200 otherwise"), KEEP, FULL,
    ], Does::Board(record::scope)),
    command("screen", "Picture on a display or monitor", &[
        may("part", Kind::Text, "which one, if there are several"), may("file", Kind::File, "write a PNG file here; into the project otherwise"), KEEP,
        may("data", Kind::Flag, "give the picture itself, as a PNG file in base64"),
    ], Does::Board(record::screen)),
    command("sound", "Listen to a speaker", &[
        may("part", Kind::Text, "which one, if there are several"), may("seconds", Kind::Number, "1 otherwise"),
        may("file", Kind::File, "write a WAV file here; into the project otherwise"), KEEP,
        may("data", Kind::Flag, "give the recording itself, as a WAV file in base64"),
    ], Does::Board(record::sound)),
    // ---- the program itself
    command("config", "What is set in this program: everything, or one setting; with a value, sets it", &[
        may("key", Kind::Text, "which one, like appearance.theme; all otherwise"), may("value", Kind::Any, "its new value"),
        may("reset", Kind::Flag, "make it as usual again"),
    ], Does::Alone(crate::config::command)),
    // ---- parts library
    command("parts list", "Everything in the parts library", &[may("category", Kind::Text, "only this one, like sensors")], Does::Alone(library::list)),
    command("parts search", "Find library entries by name, part number or description", &[need("text", Kind::Text, "what to look for")], Does::Alone(library::search)),
    command("parts show", "One library entry: datasheet, figures, what is not simulated", &[need("entry", Kind::Text, "its name from `parts search`")], Does::Alone(library::show)),
    command("parts new", "Add a part: an entry made from its symbol on a board, and with a new name at `model` a crate that simulates it, with a working example", &[
        may("part", Kind::Text, "reference of the part, like U3, or its symbol, like Sensor:TMP117"),
        may("board", Kind::Text, "the board that it is on, as for `load`"),
        may("model", Kind::Text, "what simulates it: one from `parts models`, or a new name"),
        may("example", Kind::One(library_examples()), "for a new name: registers of one byte or 16-bit words on I2C, or any other part; by its pins otherwise"),
        INTO,
    ], Does::Alone(entry::new)),
    command("parts check", "Say what is wrong and what is missing in entries; compiles their models, runs their tests, and tries each part on a bench", &[
        may("what", Kind::Texts, "names of entries; all of your own otherwise"), INTO,
    ], Does::Alone(entry::check)),
    command("parts edit", "The text of an entry, with what is wrong and what is missing in it; with `text`, writes it first", &[
        need("entry", Kind::Text, "its name from `parts search`; one that belongs to the program gets one of your own in its place"),
        may("text", Kind::Text, "all of part.toml as it is to be; `parts guide entry` explains it"), INTO,
    ], Does::Alone(entry::edit)),
    command("parts models", "What can simulate a part, with pins and the figures an entry has to give", &[
        may("like", Kind::Text, "only those with this in their name; the others are shown by name only"),
        may("part", Kind::Text, "for this part of `board`: those first that know its pins"), may("board", Kind::Text, "the board that the part is on, as for `load`"),
    ], Does::Alone(entry::list_models)),
    command("parts guide", "Short reference for whoever writes an entry, a model or its test: every key, what a chip can hear and do, the test bench", &[
        need("about", Kind::One(&["entry", "model", "test"]), "which of them"),
    ], Does::Alone(entry::guide)),
    command("parts fetch", "Get datasheets from their links; one that is not the document an entry was written from is refused", &[
        may("what", Kind::Texts, "names of entries; the whole library otherwise"),
        may("file", Kind::File, "take this PDF, saved by hand, instead of the link; for one entry"), INTO,
    ], Does::Alone(sheets::fetch)),
    command("parts verify", "Compare entries with their datasheets: document, page, quote and value; says what somebody has to check by eye", &[
        may("what", Kind::Texts, "names of entries; the whole library otherwise"), FULL, INTO,
    ], Does::Alone(sheets::verify)),
    command("parts build", "Compile the models of parts that have code of their own; a program that came ready built has them", &[
        may("what", Kind::Texts, "only these: a model, or a library entry that uses it"),
    ], Does::Alone(parts::build)),
    command("parts missing", "Parts of a board that the library does not have, or only roughly", &[BOARD], Does::Alone(library::missing)),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn only_questions_are_asked_without_a_click() {
        let asks = |name: &str| find(name).unwrap().is_question();
        assert!(["board", "findings", "sessions", "usb", "parts list", "serial list", "nets", "projects"].into_iter().all(asks));
        // what one program reads from a serial port no other one gets
        let does = ["sound", "reset", "stop", "usb connect", "repair", "net", "pause", "physics", "compare", "serial read"];
        assert!(!does.into_iter().any(asks));
    }

    #[test]
    fn the_table_is_fit_for_every_client() {
        let words: BTreeSet<String> = COMMANDS.iter().map(Command::word).collect();
        assert_eq!(words.len(), COMMANDS.len(), "names are unique");
        for command in COMMANDS {
            // names of MCP tools: letters, digits, underscore and dash, at most 64
            assert!(
                command.word().bytes().all(|b| b.is_ascii_lowercase() || b == b'_') && command.word().len() <= 64,
                "{}",
                command.name
            );
            assert!(command.about.len() > 8 && command.about.len() < 170 && !command.about.ends_with('.'), "{}", command.name);
            let names: BTreeSet<&str> = command.args.iter().map(|arg| arg.name).collect();
            assert_eq!(names.len(), command.args.len(), "{}", command.name);
            let first_optional = command.args.iter().position(|arg| !arg.needed).unwrap_or(command.args.len());
            // a list has its place behind "--"
            assert!(
                command.args[first_optional..].iter().all(|arg| !arg.needed || arg.kind == Kind::Texts),
                "{}: needed arguments come first",
                command.name
            );
            assert_eq!(command.schema()["type"], "object");
            assert!(std::ptr::eq(find(command.name).unwrap(), find(&command.word()).unwrap()));
        }
    }
}
