//! What a shell and `man` want to know about this program: `boardsim completions bash`, and `boardsim man`. Both are made from the
//! table of commands, so that they cannot be out of date.
use crate::cli;
use control::commands::all;
use control::{Arg, Kind};
use std::fmt::Write;

/// What this program does itself, beside the commands.
const OWN: [(&str, &str); 6] = [
    ("open", "The app with a board, or with the last ones"),
    ("page", "The page without a board, to load one there"),
    ("help", "What a command takes"),
    ("mcp", "All commands for AI agents, over standard input and output"),
    ("completions", "The completions for a shell, to be put where it looks for them"),
    ("man", "The page of this program for man"),
];
const OPTIONS: [(&str, &str); 3] = [
    ("--json", "Print the full result as JSON"),
    ("--on", "Name of the running board, if there are several"),
    ("--help", "What the command takes"),
];
/// The shell asks this program for every word: the script never has to change.
const SHELLS: [(&str, &str); 3] = [
    (
        "bash",
        "_boardsim() {\n    \
             local IFS=$'\\n'\n    \
             COMPREPLY=($(\"${COMP_WORDS[0]}\" complete -- \"${COMP_WORDS[@]:1:COMP_CWORD}\" 2> /dev/null | cut -f 1))\n\
         }\n\
         # files, where the program has nothing to say\n\
         complete -o default -F _boardsim boardsim\n",
    ),
    (
        "zsh",
        "#compdef boardsim\n\
         local -a found\n\
         found=(${(f)\"$(${words[1]} complete -- \"${(@)words[2,CURRENT]}\" 2> /dev/null | sed 's/:/\\\\:/g; s/\\t/:/')\"})\n\
         if (( $#found )); then _describe boardsim found; else _files; fi\n",
    ),
    (
        "fish",
        "function __boardsim_complete\n    \
             set -l words (commandline -opc) (commandline -ct)\n    \
             $words[1] complete -- $words[2..] 2> /dev/null\n\
         end\n\
         complete -c boardsim -k -a '(__boardsim_complete)'\n",
    ),
];

pub fn completions(shell: &str) -> Result<&'static str, String> {
    let found = SHELLS.iter().find(|(name, _)| *name == shell).map(|(_, script)| *script);
    found.ok_or_else(|| format!("completions are there for {}", SHELLS.map(|(name, _)| name).join(", ")))
}

type Offer = (&'static str, &'static str);

/// What the last of these words could become, one per line with an explanation behind a tab. Nothing: a file, or anything else.
pub fn complete(words: &[String]) -> String {
    let Some((typed, before)) = words.split_last() else { return String::new() };
    let offers = offers(typed, before);
    let fitting = offers.iter().filter(|(word, _)| word.starts_with(typed.as_str()));
    fitting.fold(String::new(), |list, (word, about)| list + word + "\t" + about + "\n")
}

fn offers(typed: &str, before: &[String]) -> Vec<Offer> {
    let value_of_general = before.last().is_some_and(|word| word == "--on");
    let Ok((_, before)) = cli::options(before.to_vec()) else { return Vec::new() };
    if value_of_general {
        return Vec::new();
    }
    let before = before.strip_prefix(&["help".to_owned()]).unwrap_or(&before);
    // names of commands, up to two words
    let mut found: Vec<Offer> = Vec::new();
    for command in all() {
        let (first, second) = command.name.split_once(' ').unwrap_or((command.name, ""));
        match before {
            // "serial" stands for several
            [] if found.iter().all(|(word, _)| *word != first) => {
                let is_alone = second.is_empty() || all().iter().filter(|c| c.name.starts_with(first)).count() == 1;
                found.push((first, if is_alone { command.about } else { "" }));
            }
            [word] if word == first && !second.is_empty() => found.push((second, command.about)),
            _ => {}
        }
    }
    let Some((command, given)) = cli::command(before) else {
        found.extend(OWN.iter().filter(|_| before.is_empty()));
        if before == ["completions"] {
            found = SHELLS.map(|(name, _)| (name, "")).to_vec();
        }
        return found;
    };
    let choices = |arg: &Arg| {
        if let Kind::One(choices) = arg.kind { choices.iter().map(|choice| (*choice, "")).collect() } else { Vec::new() }
    };
    let named = |word: &String| command.args.iter().find(|arg| word.strip_prefix("--") == Some(arg.name));
    // its value comes next
    if let Some(arg) = given.last().and_then(named).filter(|arg| arg.kind != Kind::Flag) {
        return choices(arg);
    }
    let parsed = cli::arguments(command, given).unwrap_or_default();
    let is_free = |arg: &&Arg| matches!(arg.kind, Kind::Texts | Kind::Table) || !parsed.contains_key(arg.name);
    if typed.starts_with('-') {
        let own = command.args.iter().filter(is_free).filter_map(|arg| Some((option(arg.name)?, arg.about)));
        return own.chain(OPTIONS).collect();
    }
    let next = command.args.iter().filter(|arg| arg.kind != Kind::Flag).find(is_free);
    found.extend(next.map(choices).unwrap_or_default());
    found
}

/// "--seconds" for "seconds", for as long as the program runs: there are few, and it ends at once.
fn option(name: &str) -> Option<&'static str> {
    Some(Box::leak(format!("--{name}").into_boxed_str()))
}

/// The page for `man`.
pub fn man() -> String {
    let mut page = format!(
        ".TH BOARDSIM 1 \"\" \"boardsim {}\" \"User Commands\"\n\
         .SH NAME\nboardsim, boardsim\\-gui \\- runs KiCad boards with their real programs, without the hardware\n\
         .SH SYNOPSIS\n.B boardsim open\n.RI [ BOARD ]\n.br\n.B boardsim\n.I COMMAND\n.RI [ ARGUMENTS ]\n.br\n.B boardsim help\n.RI [ COMMAND ]\n\
         .SH DESCRIPTION\n{}\n.SH PROGRAM\n",
        env!("CARGO_PKG_VERSION"),
        text(
            "Runs a KiCad board with its real, unmodified firmware and shows whether something is wrong with it. BOARD is the folder of a \
             KiCad project, one of its files, or a board.toml. The app shows the board and lets you press, plug and measure; the commands \
             do the same from a shell or a script. Commands that need a running board use the one that load, run or the app has started. \
             Arguments are given in the order shown, or by name, as in --seconds 2. Times are simulated."
        ),
    );
    for (name, about) in OWN {
        let _ = writeln!(page, ".TP\n.B {}\n{}", text(name), text(about));
    }
    page += ".SH COMMANDS\n";
    for command in all() {
        let _ = writeln!(page, ".TP\n.B {}\n{}.", text(&cli::usage(command)), text(command.about));
        for arg in command.args {
            let choices = if let Kind::One(choices) = arg.kind { format!(" ({})", choices.join(", ")) } else { String::new() };
            let _ = writeln!(page, ".br\n.IR {} : \n{}", text(arg.name), text(&format!("{}{choices}", arg.about)));
        }
    }
    page += ".SH OPTIONS\nThey stand anywhere.\n";
    for (name, about) in OPTIONS {
        let _ = writeln!(page, ".TP\n.B {}\n{}", text(name), text(about));
    }
    page += ".SH EXIT STATUS\n0, or 1 if \n.BR check \" or \" test\nfound something wrong, or 2 if the command could not be carried out.\n.SH FILES\n";
    for (file, about) in [
        ("~/.config/boardsim/settings.toml", "Settings of the app and of the commands."),
        ("~/.config/boardsim/library", "Parts of your own, for all boards."),
        ("~/.config/boardsim/themes", "Themes of your own."),
        ("~/.local/state/boardsim", "The last boards and the places of the windows."),
        ("~/.cache/boardsim", "Can be deleted at any time."),
    ] {
        let _ = writeln!(page, ".TP\n.I {}\n{}", text(file), text(about));
    }
    page += ".SH ENVIRONMENT\n";
    for (name, about) in [
        ("BOARDSIM_LIBRARY", "More folders with parts, separated by colons."),
        ("BOARDSIM_HOME", "The folder of the program's own library, if it is not beside the program."),
    ] {
        let _ = writeln!(page, ".TP\n.B {}\n{}", text(name), text(about));
    }
    page
}

/// A backslash, a dash and a dot at the start of a line mean something to `man`.
fn text(text: &str) -> String {
    let text = text.replace('\\', "\\e").replace('-', "\\-");
    if text.starts_with(['.', '\'']) { format!("\\&{text}") } else { text }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(line: &str) -> Vec<String> {
        let words: Vec<String> = line.split(' ').map(str::to_owned).collect();
        complete(&words).lines().map(|line| line.split('\t').next().unwrap().to_owned()).collect()
    }

    #[test]
    fn every_command_is_offered_word_by_word() {
        for command in all() {
            let mut typed = String::new();
            for word in command.name.split(' ') {
                assert!(offered(&format!("{typed}{}", &word[..1])).contains(&word.to_owned()), "{}", command.name);
                typed += word;
                typed.push(' ');
            }
            let options = offered(&format!("{typed}--"));
            for arg in command.args {
                assert!(options.contains(&format!("--{}", arg.name)), "{} {}", command.name, arg.name);
            }
        }
    }

    #[test]
    fn what_fits_the_place_is_offered() {
        assert_eq!(offered("po"), ["power"]);
        assert_eq!(offered("--json --on icey power "), ["on", "off", "cycle"]);
        assert_eq!(offered("power --to o"), ["on", "off"]);
        // a number, a file: nothing that this program knows
        assert_eq!(offered("run --seconds "), [""; 0]);
        assert_eq!(offered("--on "), [""; 0]);
        // what has been said is not offered again
        assert!(!offered("run --seconds 1 --").contains(&"--seconds".to_owned()));
        assert_eq!(offered("help serial r"), ["read"]);
        assert_eq!(offered("completions "), ["bash", "zsh", "fish"]);
        // a word before that nobody knows is no reason to fail
        assert_eq!(offered("nonsense "), [""; 0]);
        assert_eq!(complete(&[]), "");
    }

    #[test]
    fn the_page_has_every_command() {
        let page = man();
        for command in all() {
            assert!(page.contains(&format!(".B {}", text(command.name))), "{}", command.name);
        }
        assert_eq!(text(".a\\b-c"), "\\&.a\\eb\\-c");
        assert!(page.lines().all(|line| !line.is_empty()), "an empty line is a mistake in such a page");
    }
}
