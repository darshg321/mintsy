//! The installed program's side of the comparison with a browser: `trial MS BOARD [FILE FOR THE RESULT]`.
fn main() -> Result<(), String> {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let [ms, board, rest @ ..] = &words[..] else { return Err("trial MS BOARD [FILE]".into()) };
    online::library::unpack();
    let trial = online::trial::run(board, ms.parse().map_err(|error| format!("{ms}: {error}"))?)?;
    println!("{:016x} ready {:.3} s, ran {:.3} s", trial.sum, trial.ready, trial.took);
    match rest {
        [file, ..] => std::fs::write(file, trial.text).map_err(|error| format!("{file}: {error}")),
        [] => Ok(()),
    }
}
