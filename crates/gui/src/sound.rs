//! Speakers of the board. Sound is recorded on the board for a moment and played by a program of this computer, so that the app
//! needs no sound library.
use crate::app::App;
use crate::link::Asked;
use eframe::egui::{Button, Ui};
use serde_json::json;
use std::path::PathBuf;

/// Seconds that are recorded.
const LENGTH: f64 = 2.0;

#[derive(Debug, Default)]
pub struct Sound {
    recording: Option<(Asked, PathBuf)>,
}

pub fn listen(app: &mut App, ui: &mut Ui, part: &str) {
    if let Some((asked, file)) = &app.sound.recording
        && let Some(answer) = asked.take()
    {
        let file = file.clone();
        app.sound.recording = None;
        match answer {
            Ok(_) => {
                if let Err(error) = play(&app.link, file) {
                    app.say(error);
                }
            }
            Err(error) => app.say(error),
        }
    }
    let busy = app.sound.recording.is_some();
    let button = ui.add_enabled(!busy && app.now.running, Button::new(if busy { "Listening" } else { "Listen" }));
    if button.on_hover_text(format!("Plays {LENGTH} s of what the speaker does")).clicked() {
        let file = host::temp_dir().join(format!("boardsim-{}-{part}.wav", host::process_id()));
        app.sound.recording = Some((app.link.ask("sound", json!({ "part": part, "seconds": LENGTH, "file": file })), file));
    }
}

#[cfg(target_arch = "wasm32")]
fn play(link: &crate::link::Link, file: PathBuf) -> Result<(), String> {
    link.play(&file);
    Ok(())
}
/// With the player that this computer has. It removes the file when it is done.
#[cfg(not(target_arch = "wasm32"))]
fn play(_: &crate::link::Link, file: PathBuf) -> Result<(), String> {
    let started =
        ["pw-play", "paplay", "aplay"].iter().find_map(|player| std::process::Command::new(player).arg(&file).spawn().ok());
    let Some(mut player) = started else {
        return Err(format!(
            "There is no program here to play sound with (pw-play, paplay or aplay). The recording is in {}.",
            file.display()
        ));
    };
    let wait = move || {
        let _ = player.wait();
        let _ = host::fs::remove_file(file);
    };
    std::thread::Builder::new().name("player".into()).spawn(wait).map(|_| ()).map_err(|error| error.to_string())
}
