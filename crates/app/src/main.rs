//! `boardsim`: the commands of crate `control` on a command line, as tools for AI agents, and as a page.
#![cfg_attr(test, allow(clippy::unwrap_used))]
mod callers;
mod cli;
mod events;
mod files;
mod http;
mod mcp;
mod open;
mod page;
mod serial_socket;
mod shell;
#[cfg(test)]
mod tests;

use control::commands::find;
use control::{Args, Desk, Keep, text};
use serde_json::{Map, Value, json};
use std::io::{IsTerminal, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// A board in the background that nobody has used for this long is switched off.
const FORGOTTEN: Duration = Duration::from_hours(4);
const LOOK: Duration = Duration::from_millis(200);

fn main() -> ExitCode {
    if let Some(file) = control::config::usual_file() {
        control::config::use_file(file);
    }
    control::progress::listen(|text| eprintln!("{text}"));
    match run(std::env::args().skip(1).collect()) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("boardsim: {error}");
            ExitCode::from(2)
        }
    }
}

fn run(words: Vec<String>) -> Result<ExitCode, String> {
    let first = words.first().map_or("", String::as_str);
    match first {
        "" if open::is_possible() => return open::app(&[]),
        "" | "help" | "--help" | "-h" if words.len() < 2 => {
            print!("{}", cli::overview());
            return Ok(ExitCode::SUCCESS);
        }
        "open" => return open::app(&words[1..]),
        "--version" => {
            println!("boardsim {}", env!("CARGO_PKG_VERSION"));
            return Ok(ExitCode::SUCCESS);
        }
        "help" => {
            let (command, _) = cli::command(&words[1..]).ok_or_else(|| format!("no command {}", words[1..].join(" ")))?;
            print!("{}", cli::help(command));
            return Ok(ExitCode::SUCCESS);
        }
        "mcp" => {
            let desk = Desk::new(Keep::Here, Some(page::start));
            mcp::serve(&desk, std::io::stdin().lock(), std::io::stdout().lock()).map_err(|error| error.to_string())?;
            return Ok(ExitCode::SUCCESS);
        }
        // started by a session for a real serial port, which its own process must not open
        control::HOLD => {
            control::hold(&words[1..])?;
            return Ok(ExitCode::SUCCESS);
        }
        "page" => return start_page(words[1..].to_vec()),
        "completions" => {
            print!("{}", shell::completions(words.get(1).map_or("", String::as_str))?);
            return Ok(ExitCode::SUCCESS);
        }
        // asked by those: complete -- WORDS
        "complete" => {
            print!("{}", shell::complete(words.get(2..).unwrap_or_default()));
            return Ok(ExitCode::SUCCESS);
        }
        "man" => {
            print!("{}", shell::man());
            return Ok(ExitCode::SUCCESS);
        }
        // started by `load`: serve NAME ARGUMENTS
        "serve" if words.len() == 3 => {
            let given = serde_json::from_str(&words[2]).map_err(|error| error.to_string())?;
            return keep(&given, Some(words[1].clone()), Some(FORGOTTEN), |_| {});
        }
        // a number is time for a running board, anything else is a board to switch on
        "run" if words.get(1).is_some_and(|word| !word.starts_with('-') && word.parse::<f64>().is_err()) => {
            return show(words[1..].to_vec());
        }
        _ => {}
    }
    let (options, words) = cli::options(words)?;
    let Some((command, rest)) = cli::command(&words) else {
        // the desk knows what was perhaps meant
        return Desk::new(Keep::Here, None).call(&words.join(" "), Map::new()).map(|_| ExitCode::SUCCESS);
    };
    if options.help {
        print!("{}", cli::help(command));
        return Ok(ExitCode::SUCCESS);
    }
    let given = cli::arguments(command, rest)?;
    if command.name == "exec" && !given.contains_key("board") {
        return exec_here(options.on.as_deref(), options.json, given);
    }
    if command.name == "exec" && !options.json {
        let args = Args::new(command.name, command.args, given)?;
        return Ok(ExitCode::from(control::commands::exec::attended(&args)? as u8));
    }
    let program = std::env::current_exe().map_err(|error| error.to_string())?;
    let desk = Desk::new(Keep::Apart(program), None);
    if let Some(name) = &options.on {
        desk.choose(name);
    }
    let result = desk.call(command.name, given)?;
    if options.json {
        println!("{result:#}");
    } else {
        print!("{}", text::render(&result));
    }
    // `check` and `test` judge
    Ok(ExitCode::from(u8::from(result["good"] == false)))
}

/// `boardsim exec -- PROGRAM`: with the running board. The program is started by the process that has the board, but it shall find
/// everything as if it was started here.
fn exec_here(on: Option<&str>, json: bool, mut given: Map<String, Value>) -> Result<ExitCode, String> {
    let program = std::env::current_exe().map_err(|error| error.to_string())?;
    let desk = Desk::new(Keep::Apart(program.clone()), None);
    if let Some(name) = on {
        desk.choose(name);
    }
    let folder = std::env::current_dir().map_err(|error| format!("this folder: {error}"))?;
    let environment: Map<String, Value> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, json!(value.into_string().ok()?))))
        .collect();
    let mut from = json!({ "folder": folder, "environment": environment });
    let in_background = given.get("background") == Some(&Value::Bool(true));
    // without a terminal the output takes the way of the commands, because not every pipe can be opened by another process
    let has_terminal = !json && !in_background && std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let relays = !json && !in_background && !has_terminal;
    if has_terminal {
        from["terminal"] = json!(std::process::id());
    }
    if relays {
        given.insert("background".into(), json!(true));
    }
    given.insert("from".into(), from);
    let end = linux::catch_end();
    let interrupter = desk.clone();
    // Ctrl-C reaches this process and not the program, which then decides itself what to do
    std::thread::spawn(move || {
        while !end.load(Ordering::Relaxed) {
            std::thread::sleep(LOOK);
        }
        let _ = interrupter.call("exec stop", Map::new());
    });
    let mut result = desk.call("exec", given)?;
    if relays {
        relay(&desk, &mut result)?;
    }
    if json {
        println!("{result:#}");
    } else if in_background {
        print!("{}", text::render(&result));
    }
    if let Some(why) = result["ended"].as_str() {
        return Err(why.to_owned());
    }
    Ok(ExitCode::from(result["exit_code"].as_i64().unwrap_or(0) as u8))
}

/// Prints what a program in the background says, until it has ended.
fn relay(desk: &Arc<Desk>, result: &mut Value) -> Result<(), String> {
    loop {
        print!("{}", result["output"].as_str().unwrap_or_default());
        let _ = std::io::stdout().flush();
        if result["running"] == false && result["more"].is_null() {
            return Ok(());
        }
        *result = desk.call("exec read", Map::from_iter([("seconds".to_owned(), json!(0.2))]))?;
    }
}

/// `boardsim page`: the page without a board, to load one there.
fn start_page(words: Vec<String>) -> Result<ExitCode, String> {
    let (words, listen) = page::options(words)?;
    if let Some(word) = words.first() {
        return Err(format!("page takes only --port and --listen, not {word}; `boardsim run {word}` shows a board"));
    }
    page::listen(listen);
    let desk = Desk::new(Keep::Here, Some(page::start));
    let address = page::start(&desk, "").ok_or("there is no page without a free port")?;
    println!("{address}\nStop with Ctrl-C.");
    let end = linux::catch_end();
    while !end.load(Ordering::Relaxed) {
        desk.count(); // forgets boards that have ended
        std::thread::sleep(LOOK);
    }
    desk.end();
    Ok(ExitCode::SUCCESS)
}

/// `boardsim run BOARD`: in the foreground, with its page.
fn show(words: Vec<String>) -> Result<ExitCode, String> {
    let (words, listen) = page::options(words)?;
    page::listen(listen);
    let command = find("load").ok_or("no command load")?;
    let given = cli::arguments(command, &words)?;
    let board = given.get("board").and_then(Value::as_str).unwrap_or_default().to_owned();
    keep(&given, None, None, |name| files::Shelf::usual().remember(name, &board))
}

/// Runs a board until somebody stops it. `loaded` is told its name.
fn keep(
    given: &Map<String, Value>,
    name: Option<String>,
    patience: Option<Duration>,
    loaded: impl FnOnce(&str),
) -> Result<ExitCode, String> {
    let desk = Desk::new(Keep::Here, Some(page::start));
    let command = find("load").ok_or("no command load")?;
    let args = Args::new(command.name, command.args, given.clone())?;
    let own = args.text("name").map(str::to_owned);
    if patience.is_none() {
        desk.compile_models(); // somebody is watching
    }
    let name = desk.load_here(&args, name.or(own))?;
    loaded(&name);
    let sessions = desk.call("sessions", Map::new())?;
    let page = sessions["sessions"].as_array().into_iter().flatten().find(|session| session["name"] == name.as_str());
    println!("{name}  {}", page.and_then(|session| session["page"].as_str()).unwrap_or("without a page"));
    print!("{}", text::render(&desk.call("findings", Map::new())?));
    println!("Stop with Ctrl-C, or `boardsim stop` from elsewhere.");
    let end = linux::catch_end();
    while desk.count() > 0 && !end.load(Ordering::Relaxed) {
        if patience.is_some_and(|patience| is_forgotten(&desk, patience)) {
            break;
        }
        std::thread::sleep(LOOK);
    }
    desk.end();
    Ok(ExitCode::SUCCESS)
}

fn is_forgotten(desk: &Arc<Desk>, patience: Duration) -> bool {
    desk.idle().is_some_and(|idle| idle > patience) && page::idle().is_none_or(|idle| idle > patience)
}
