//! A board that answers commands, with all models linked in, so that nothing of the library has to be compiled for it:
//! `cargo run -p e2e --example ask -- boards/icey [FAULT]...` and then lines like `run seconds=2` or `serial_read port=0`. It never
//! touches the USB of this computer.
use e2e::Session;
use serde_json::{Map, Value};
use std::io::BufRead;
use std::path::Path;

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let Some((board, faults)) = arguments.split_first() else {
        eprintln!("which board?");
        return;
    };
    let faults: Vec<&str> = faults.iter().map(String::as_str).collect();
    let session = Session::load(Path::new(board), &faults);
    println!("ready");
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let mut words = line.split_whitespace();
        let Some(command) = words.next() else { continue };
        let value = |text: &str| serde_json::from_str(text).unwrap_or_else(|_| Value::from(text));
        // a value may have blanks: whatever has no name belongs to the one before
        let mut given = Map::new();
        let mut last: Option<(String, String)> = None;
        for word in words {
            match (word.split_once('='), &mut last) {
                (Some((name, text)), _) => {
                    last.take().map(|(name, text)| given.insert(name, value(&text)));
                    last = Some((name.into(), text.into()));
                }
                (None, Some((_, text))) => *text = format!("{text} {word}"),
                (None, None) => {}
            }
        }
        last.map(|(name, text)| given.insert(name, value(&text)));
        match session.attempt(command, &given.into()) {
            Ok(answer) => println!("{answer:#}"),
            Err(why) => println!("{command}: {why}"),
        }
        println!("---");
    }
}
