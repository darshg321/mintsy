//! Starting the app, which is a program of its own.
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn has_display() -> bool {
    ["WAYLAND_DISPLAY", "DISPLAY"].iter().any(|name| std::env::var_os(name).is_some_and(|display| !display.is_empty()))
}
/// The app is a program of its own, so that this one stays small: beside it, or wherever programs are.
fn program() -> Option<PathBuf> {
    let beside = std::env::current_exe().ok().and_then(|own| own.parent().map(Path::to_path_buf));
    let path = std::env::var_os("PATH").unwrap_or_default();
    beside.into_iter().chain(std::env::split_paths(&path)).map(|folder| folder.join("boardsim-gui")).find(|app| app.is_file())
}
/// Whether `boardsim` alone opens the app.
pub fn is_possible() -> bool {
    has_display() && program().is_some()
}
/// `boardsim open BOARD`: the app takes the place of this program.
pub fn app(words: &[String]) -> Result<ExitCode, String> {
    if words.len() > 1 || words.first().is_some_and(|word| word.starts_with('-')) {
        return Err("open takes one board: a folder, a file of a KiCad project or a board.toml".into());
    }
    if !has_display() {
        return Err("there is no display here; `boardsim run BOARD` runs the board without a window".into());
    }
    let app = program().ok_or("the app boardsim-gui is not beside this program; build it with `cargo build --release -p gui`")?;
    let error = std::os::unix::process::CommandExt::exec(std::process::Command::new(&app).args(words));
    Err(format!("{} does not start: {error}", app.display()))
}
