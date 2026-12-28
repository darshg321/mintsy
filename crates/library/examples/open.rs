//! How long it takes to open the library, with its index and without.
use library::{Library, PART};
use std::time::Instant;

fn best(times: usize, what: &str, run: impl Fn() -> usize) {
    let time = |_| {
        let start = Instant::now();
        (run(), start.elapsed())
    };
    let (count, time) = (0..times).map(time).min_by_key(|(_, time)| *time).unwrap_or_default();
    println!("{what}: {count} entries in {time:?}, best of {times}");
}

fn main() -> Result<(), String> {
    let folder = loader::library_folder().ok_or("no library")?;
    let open = || Library::open(&[]).map_or(0, |library| library.heads().count());
    open();
    best(50, "with the index", open);
    best(20, "without it", || {
        let _ = std::fs::remove_file(folder.join(".index.json"));
        open()
    });
    best(20, "every entry in full", || Library::open(&[]).map_or(0, |library| library.entries().count()));
    println!("an entry is a folder with a {PART} in {}", folder.display());
    Ok(())
}
