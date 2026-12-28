//! The installed program's side of the comparison with a browser: `trial MS BOARD [FILE FOR THE RESULT]`.
/// Seconds that this thread has worked: other programs disturb that less than time on the wall.
fn worked() -> f64 {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap_or_default();
    text.split(' ').next().and_then(|ns| ns.parse::<f64>().ok()).unwrap_or_default() / 1e9
}

fn main() -> Result<(), String> {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let [ms, board, rest @ ..] = &words[..] else { return Err("trial MS BOARD [FILE]".into()) };
    online::library::unpack();
    let ms = ms.parse().map_err(|error| format!("{ms}: {error}"))?;
    // a run of this length: what came out, and the work for it with that for getting ready
    let cost = |ms| {
        let before = worked();
        online::trial::run(board, ms).map(|trial| (worked() - before, trial))
    };
    let ((ready, _), (all, trial)) = (cost(0)?, cost(ms)?);
    println!("{:016x} ready {ready:.3} s, ran {:.3} s", trial.sum, all - ready);
    match rest {
        [file, ..] => std::fs::write(file, trial.text).map_err(|error| format!("{file}: {error}")),
        [] => Ok(()),
    }
}
