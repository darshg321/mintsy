//! `boardsim-gui [BOARD]`: the app.
use eframe::egui;
use gui::app::{App, SIZE};
use gui::link::Link;
use gui::report::{Report, TRY, listen};
use gui::shelf::Shelf;
use std::process::ExitCode;
use std::time::Instant;

fn main() -> ExitCode {
    let start = Instant::now();
    let mut words: Vec<String> = std::env::args().skip(1).collect();
    let wants_report = words.first().is_some_and(|word| word == "--report");
    if wants_report {
        words.remove(0);
        listen();
        println!("Please try these, each for a few seconds. What is measured is printed when you close the window.\n");
        TRY.iter().enumerate().for_each(|(index, what)| println!("{}. {what}", index + 1));
    }
    let board = words.into_iter().next();
    match board.as_deref() {
        // started by a session for a real serial port, which its own process must not open
        Some(control::HOLD) => return finish(control::hold(&std::env::args().skip(2).collect::<Vec<_>>())),
        Some("--version") => {
            println!("boardsim-gui {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("--desktop") => {
            print!("{}", desktop_entry());
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!(
                "boardsim-gui [--report] [BOARD]\n\nBOARD is a KiCad project (its folder or one of its files) or a board.toml.\n--report    says when it is closed how fast it was in a real window\n--desktop   prints an entry for the menu of the desktop"
            );
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let window = egui::ViewportBuilder::default()
        .with_app_id("boardsim")
        .with_title("boardsim")
        .with_inner_size(SIZE)
        .with_min_inner_size([560.0, 360.0])
        .with_decorations(false);
    let options = eframe::NativeOptions { viewport: window, ..eframe::NativeOptions::default() };
    let start =
        move |context: &eframe::CreationContext| -> Result<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync>> {
            if let Some(file) = control::config::usual_file() {
                control::config::use_file(file); // what is set there counts for the boards as well
            }
            let mut app = App::new(&context.egui_ctx, Shelf::usual());
            // Ctrl-C closes the window like its own button, so that the board's USB devices leave the computer
            let window = context.egui_ctx.clone();
            Link::watch(linux::catch_end(), move || window.send_viewport_cmd(egui::ViewportCommand::Close));
            app.report = wants_report.then(|| Report::new(start));
            if let Some(board) = board {
                app.load(&board);
            }
            Ok(Box::new(app))
        };
    finish(eframe::run_native("boardsim", options, Box::new(start)).map_err(|error| error.to_string()))
}

/// For the menu of the desktop. It is only printed: where it goes is up to whoever wants it.
fn desktop_entry() -> String {
    let program = std::env::current_exe().map_or_else(|_| "boardsim-gui".into(), |path| path.display().to_string());
    format!(
        "[Desktop Entry]\nType=Application\nName=boardsim\nComment=Runs KiCad boards with their real programs\nExec=\"{program}\" %f\n\
         Icon=applications-electronics\nCategories=Development;Electronics;\nStartupWMClass=boardsim\nTerminal=false\n"
    )
}

fn finish(result: Result<(), String>) -> ExitCode {
    if let Err(error) = result {
        eprintln!("boardsim-gui: {error}");
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}
