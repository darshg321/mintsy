//! `boardsim-gui [BOARD]`: the app.
use eframe::egui;
use gui::app::{App, SIZE};
use gui::shelf::Shelf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let board = std::env::args().nth(1);
    match board.as_deref() {
        // started by a session for a real serial port, which its own process must not open
        Some(control::HOLD) => return finish(control::hold(&std::env::args().skip(2).collect::<Vec<_>>())),
        Some("--version") => {
            println!("boardsim-gui {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!("boardsim-gui [BOARD]\n\nBOARD is a KiCad project (its folder or one of its files) or a board.toml.");
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    loader::allow_building(true);
    let window = egui::ViewportBuilder::default()
        .with_app_id("boardsim")
        .with_title("boardsim")
        .with_inner_size(SIZE)
        .with_min_inner_size([560.0, 360.0])
        .with_decorations(false);
    let options = eframe::NativeOptions { viewport: window, ..eframe::NativeOptions::default() };
    let start =
        move |context: &eframe::CreationContext| -> Result<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync>> {
            let mut app = App::new(&context.egui_ctx, Shelf::usual());
            if let Some(board) = board {
                app.load(&board);
            }
            Ok(Box::new(app))
        };
    finish(eframe::run_native("boardsim", options, Box::new(start)).map_err(|error| error.to_string()))
}

fn finish(result: Result<(), String>) -> ExitCode {
    if let Err(error) = result {
        eprintln!("boardsim-gui: {error}");
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}
