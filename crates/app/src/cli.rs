//! The command line, made from the table of commands: `boardsim COMMAND ARGUMENTS`, in the order of the table or by name.
use control::commands::{all, find};
use control::{Arg, Command, Kind};
use serde_json::{Map, Value, json};

/// Options that every command takes.
#[derive(Debug, Default, PartialEq)]
pub struct Options {
    /// Print the result as JSON.
    pub json: bool,
    /// Name of the running board.
    pub on: Option<String>,
    pub help: bool,
}

/// Takes the general options out, wherever they stand before a lone `--`.
pub fn options(words: Vec<String>) -> Result<(Options, Vec<String>), String> {
    let mut options = Options::default();
    let mut rest = Vec::new();
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--json" => options.json = true,
            "--help" | "-h" => options.help = true,
            "--on" => options.on = Some(words.next().ok_or("--on needs the name of a running board")?),
            "--" => {
                rest.push(word);
                rest.extend(words.by_ref());
            }
            _ => rest.push(word),
        }
    }
    Ok((options, rest))
}

/// The command at the start of the words, which may have two of them, and what follows it.
pub fn command(words: &[String]) -> Option<(&'static Command, &[String])> {
    let two = words.get(..2).and_then(|two| find(&two.join(" ")));
    two.map(|command| (command, &words[2..])).or_else(|| Some((find(words.first()?)?, &words[1..])))
}

/// Gives each word its argument.
pub fn arguments(command: &Command, words: &[String]) -> Result<Map<String, Value>, String> {
    let mut given = Map::new();
    let mut words = words.iter().peekable();
    let mut only_values = false;
    while let Some(word) = words.next() {
        if word == "--" && !only_values {
            only_values = true;
            continue;
        }
        let option = word.strip_prefix("--").filter(|_| !only_values);
        let (arg, value) = if let Some(option) = option {
            let (name, value) = option.split_once('=').map_or((option, None), |(name, value)| (name, Some(value)));
            // `--as-new` is what fingers type, and what the README says
            let plain = name.replace('-', "_");
            let arg = command.args.iter().find(|arg| arg.name == plain).ok_or_else(|| {
                let known: Vec<String> = command.args.iter().map(|arg| format!("--{}", arg.name)).collect();
                format!("{} has no option --{name}; it has {}", command.name, known.join(", "))
            })?;
            let value = match (arg.kind, value) {
                (_, Some(value)) => value,
                // `--keep false`: no command takes these two words where a flag stands before them
                (Kind::Flag, None) => {
                    words.next_if(|next| ["true", "false"].contains(&next.as_str())).map_or("true", String::as_str)
                }
                (_, None) => words.next().ok_or_else(|| format!("--{name} needs a value: {}", arg.about))?,
            };
            (arg, value)
        } else {
            let several = |arg: &Arg| matches!(arg.kind, Kind::Texts | Kind::Files | Kind::Table);
            // flags are only given by name
            let free = |arg: &&Arg| arg.kind != Kind::Flag && (several(arg) || !given.contains_key(arg.name));
            // what stands behind "--" is a list, if the command takes one
            let list = command.args.iter().find(|arg| only_values && arg.kind == Kind::Texts && arg.needed);
            let next = list.or_else(|| command.args.iter().find(free));
            (next.ok_or_else(|| format!("{} does not know what to do with {word}", command.name))?, word.as_str())
        };
        add(&mut given, arg, value)?;
    }
    Ok(given)
}

fn add(given: &mut Map<String, Value>, arg: &Arg, word: &str) -> Result<(), String> {
    let value = match arg.kind {
        // "VBUS=J1.A4,J1.B4" is easier to type than JSON
        Kind::Table if !word.trim_start().starts_with('{') => {
            let (key, value) = word.split_once('=').ok_or_else(|| format!("{}: {word} is not NAME=VALUE", arg.name))?;
            let ends: Vec<&str> = value.split(',').collect();
            let value = if ends.len() > 1 { json!(ends) } else { Kind::Any.read(value) };
            json!({ key: value })
        }
        kind => kind.read(word),
    };
    match (given.get_mut(arg.name), value) {
        (Some(Value::Array(list)), Value::Array(more)) => list.extend(more),
        (Some(Value::Object(table)), Value::Object(more)) => table.extend(more),
        (_, value) => _ = given.insert(arg.name.into(), value),
    }
    Ok(())
}

/// How a command is called: "measure AT [AGAINST]".
pub fn usage(command: &Command) -> String {
    let word = |arg: &Arg| {
        let name = arg.name.to_uppercase();
        match (arg.kind, arg.needed) {
            (Kind::Flag, _) => format!("[--{}]", arg.name),
            (Kind::Texts | Kind::Files | Kind::Table, true) => format!("{name}..."),
            (Kind::Texts | Kind::Files | Kind::Table, false) => format!("[--{} {name}]...", arg.name),
            (_, true) => name,
            (_, false) => format!("[--{} {name}]", arg.name),
        }
    };
    std::iter::once(command.name.to_owned()).chain(command.args.iter().map(word)).collect::<Vec<_>>().join(" ")
}

pub fn help(command: &Command) -> String {
    let width = command.args.iter().map(|arg| arg.name.len()).max().unwrap_or(0);
    let line = |arg: &Arg| {
        let choices = if let Kind::One(choices) = arg.kind { format!(" ({})", choices.join(", ")) } else { String::new() };
        format!("  {:<width$}  {}{choices}\n", arg.name, arg.about)
    };
    let args = command.args.iter().map(line).collect::<Vec<_>>().concat();
    format!("{}\n\n  boardsim {}\n{}{args}", command.about, usage(command), if args.is_empty() { "" } else { "\n" })
}

pub fn overview() -> String {
    let width = all().iter().map(|command| command.name.len()).max().unwrap_or(0);
    let list: Vec<String> = all().iter().map(|command| format!("  {:<width$}  {}\n", command.name, command.about)).collect();
    let list = list.concat();
    format!(
        "Runs KiCad boards with their real programs, without the hardware.\n\n\
         \x20 boardsim open BOARD           the app with this board; without a board it offers the last ones\n\
         \x20 boardsim run BOARD            switch a board on and show its page, also for other computers\n\
         \x20 boardsim page                 the page without a board, to load one there\n\
         \x20 boardsim load BOARD           the same in the background, for the commands below\n\
         \x20 boardsim COMMAND ARGUMENTS    a command for the running board\n\
         \x20 boardsim help COMMAND         what it takes\n\
         \x20 boardsim mcp                  all of this for AI agents, over standard input and output\n\n\
         Commands\n{list}\n\
         Options: --json prints the full result as JSON, --on NAME chooses among several running boards\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A word with spaces is written with underscores.
    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(|word| word.replace('_', " ")).collect()
    }
    fn parse(line: &str) -> Result<(&'static str, Value), String> {
        let words = words(line);
        let (command, rest) = command(&words).ok_or("no command")?;
        Ok((command.name, arguments(command, rest)?.into()))
    }

    #[test]
    fn words_find_their_arguments() {
        for (line, name, given) in [
            ("measure +3V3", "measure", json!({ "at": "+3V3" })),
            ("measure +3V3 GND", "measure", json!({ "at": "+3V3", "against": "GND" })),
            ("serial read --until READY --seconds 2", "serial read", json!({ "until": "READY", "seconds": 2 })),
            ("run 0.5", "run", json!({ "seconds": 0.5 })),
            ("reset --as-new", "reset", json!({ "as_new": true })),
            ("scope /SCL --keep false --full", "scope", json!({ "nets": ["/SCL"], "keep": false, "full": true })),
            ("scope --full true /SCL", "scope", json!({ "nets": ["/SCL"], "full": true })),
            ("set U3 heading 31.5", "set", json!({ "part": "U3", "key": "heading", "value": 31.5 })),
            ("set U3 field [1,2,3]", "set", json!({ "part": "U3", "key": "field", "value": [1, 2, 3] })),
            ("program U1 a.bin 0x8000=b.bin", "program", json!({ "processor": "U1", "file": ["a.bin", "0x8000=b.bin"] })),
            ("set U3 offset -- -5", "set", json!({ "part": "U3", "key": "offset", "value": -5 })),
            (
                "capture /SCL /SDA --full --seconds=0.01",
                "capture",
                json!({ "nets": ["/SCL", "/SDA"], "full": true, "seconds": 0.01 }),
            ),
            (
                "check a.toml --faults cut_U1.1 --faults remove_R1",
                "check",
                json!({ "board": "a.toml", "faults": ["cut U1.1", "remove R1"] }),
            ),
            (
                "plug USB1 --model UsbHost --wires VBUS=J1.1,J1.2 --wires GND=J1.4 --params volts=5",
                "plug",
                json!({
                    "part": "USB1", "model": "UsbHost", "wires": { "VBUS": ["J1.1", "J1.2"], "GND": "J1.4" }, "params": { "volts": 5 },
                }),
            ),
            ("parts show bmp280", "parts show", json!({ "entry": "bmp280" })),
        ] {
            assert_eq!(parse(line), Ok((name, given)), "{line}");
        }
    }

    #[test]
    fn mistakes_are_explained() {
        for (line, hint) in [
            ("measure A B C", "does not know what to do with C"),
            ("measure --att A", "no option --att; it has --at, --against"),
            ("serial read --until", "--until needs a value"),
            ("plug USB1 --model UsbHost --wires VBUS", "VBUS is not NAME=VALUE"),
        ] {
            assert!(parse(line).unwrap_err().contains(hint), "{line}: {:?}", parse(line));
        }
    }

    #[test]
    fn general_options_stand_anywhere() {
        let (options, rest) = options(words("measure --json +3V3 --on icey")).unwrap();
        assert_eq!((options, rest), (Options { json: true, on: Some("icey".into()), help: false }, words("measure +3V3")));
    }

    /// A command that the table has is a command here, with every argument.
    #[test]
    fn the_command_line_offers_everything() {
        let text = overview();
        for command in all() {
            assert!(text.contains(&format!("  {} ", command.name)) && text.contains(command.about), "{}", command.name);
            let help = help(command);
            for arg in command.args {
                assert!(help.contains(arg.about), "{} {}", command.name, arg.name);
                let word = match arg.kind {
                    Kind::Flag => format!("--{}", arg.name),
                    Kind::Table => format!("--{}=a=1", arg.name),
                    _ => format!("--{}=1", arg.name),
                };
                assert!(arguments(command, &[word]).unwrap().contains_key(arg.name), "{} {}", command.name, arg.name);
            }
        }
    }
}
