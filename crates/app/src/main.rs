//! `boardsim`: runs a KiCad board's real firmware and shows what the board does.
#![cfg_attr(test, allow(clippy::unwrap_used))]
// Names in help texts are plain words, and reports for a terminal need no speed.
#![allow(clippy::doc_markdown, clippy::format_push_string)]

mod artwork;
mod capture;
mod catalog;
mod check;
mod console;
mod exec;
mod fake;
mod geometry;
mod http;
mod knobs;
mod machine;
mod motion;
mod plug;
mod record;
mod runner;
mod selftest;
mod serve;
mod server;
mod signal_path;
mod sim;
#[cfg(test)]
mod tests;
mod usb;
mod vcd;
mod video;
mod view;
mod waveform;

use console::Script;
use machine::Target;

use clap::{Args, Parser, Subcommand, ValueEnum};
use std::ffi::OsString;
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::ExitCode;

/// Runs a KiCad board's real firmware on a simulated board.
///
/// BOARD is a board.toml, its folder, or a KiCad project.
#[derive(Parser)]
#[command(version, arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Board {
    board: PathBuf,
    /// Break something first; may be repeated. Forms: "cut U2.1", "swap U2.13 U2.14", "short /SCL GND",
    /// "value R23 10k", "remove R19", "move ESC1.M1 J2.4"
    #[arg(long = "fault", value_name = "FAULT")]
    faults: Vec<String>,
}

#[derive(Args)]
struct Powered {
    #[command(flatten)]
    board: Board,
    /// Betaflight CLI commands to apply and save after the first boot, as pasted into the app's CLI tab
    #[arg(long, value_name = "FILE")]
    cli: Option<PathBuf>,
}

impl Powered {
    fn target(self) -> Result<Target, String> {
        let settings = self.cli.as_deref().map(Script::load).transpose()?;
        Ok(Target { path: self.board.board, faults: self.board.faults, settings })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Speed {
    /// As fast as the computer can
    Max,
    /// No faster than the real board
    #[value(name = "1x")]
    Real,
}

#[derive(Subcommand)]
enum Command {
    /// Look at the board without switching it on: parts simulated, copper against schematic, mistakes
    Check {
        #[command(flatten)]
        board: Board,
    },
    /// List the parts library: what can be simulated, how well tested, and from which datasheet
    Parts {
        #[command(subcommand)]
        action: Option<PartsAction>,
    },
    /// Switch the board on and show it in the browser
    Run {
        #[command(flatten)]
        board: Powered,
        /// Port of the page
        #[arg(long, default_value_t = 8420)]
        port: u16,
        /// Port that behaves like the board's USB serial port, for the Betaflight app
        #[arg(long, default_value_t = 5761)]
        usb_port: u16,
        /// Address to listen on; may be repeated [default: this computer and its Tailscale address]
        #[arg(long, value_name = "ADDRESS")]
        listen: Vec<IpAddr>,
        #[arg(long, value_enum, default_value = "1x")]
        speed: Speed,
        /// Picture the camera sees, PNG or JPEG [default: a horizon that follows the tilt]
        #[arg(long, value_name = "IMAGE")]
        camera: Option<PathBuf>,
        /// Show made-up values instead of running the firmware
        #[arg(long, hide = true)]
        fake: bool,
    },
    /// Boot the firmware and ask it what it sees; exit code 0 only without errors
    Test {
        #[command(flatten)]
        board: Powered,
        /// Simulated seconds to wait for the firmware before giving up
        #[arg(long, default_value_t = 20.0)]
        seconds: f64,
        /// Print the result as JSON
        #[arg(long)]
        json: bool,
    },
    /// Run a program on this computer with the simulated board plugged in: "boardsim exec my-board -- iceprog x.bin"
    ///
    /// The program finds the USB devices and serial ports of the board and none of the real ones. The exit code is that
    /// of the program.
    Exec {
        #[command(flatten)]
        board: Board,
        /// Simulated seconds from power-on to the start of the program
        #[arg(long, default_value_t = 1.0)]
        after: f64,
        #[arg(long, value_enum, default_value = "max")]
        speed: Speed,
        /// Leave out the programs that the board file loads over USB
        #[arg(long)]
        blank: bool,
        /// The program and its arguments [default: a shell]
        #[arg(last = true)]
        program: Vec<OsString>,
    },
    /// Run a board and plug its USB devices into this computer, for every program on it, until Ctrl-C
    Plug {
        #[command(flatten)]
        board: Board,
    },
    /// Print the commands that an administrator runs once for something that needs more rights
    Setup {
        #[command(subcommand)]
        what: SetupAction,
    },
    /// Record signals to a VCD file for PulseView or GTKWave
    Trace {
        #[command(flatten)]
        board: Powered,
        /// Simulated seconds to record
        #[arg(long)]
        seconds: f64,
        /// Simulated seconds to run before recording
        #[arg(long, default_value_t = 0.0)]
        after: f64,
        #[arg(short, long, value_name = "FILE")]
        output: PathBuf,
        /// Nets to record, separated by commas [default: every signal]
        #[arg(long, value_delimiter = ',')]
        nets: Vec<String>,
    },
    /// Save the picture that leaves the video transmitter
    Video {
        #[command(flatten)]
        board: Powered,
        #[arg(long, value_name = "FILE")]
        png: PathBuf,
        /// Simulated seconds to run first
        #[arg(long, default_value_t = 6.0)]
        seconds: f64,
        /// Picture the camera sees, PNG or JPEG
        #[arg(long, value_name = "IMAGE")]
        camera: Option<PathBuf>,
        #[arg(long, hide = true)]
        fake: bool,
    },
}

#[derive(Subcommand)]
enum SetupAction {
    /// To plug the USB devices of a board into this computer
    Usb,
}

#[derive(Subcommand)]
enum PartsAction {
    /// Show everything about a part: datasheet, rules, and what is not simulated
    Show {
        /// Name, part number or a word from the description, e.g. "bmp280"
        part: String,
    },
}

fn run(command: Command) -> Result<ExitCode, String> {
    match command {
        Command::Check { board } => check::run(&board.board, &board.faults),
        Command::Parts { action: None } => catalog::list(),
        Command::Parts { action: Some(PartsAction::Show { part }) } => catalog::show(&part),
        Command::Run { board, port, usb_port, listen, speed, camera, fake } => {
            let options = serve::Options { port, usb_port, listen, max_speed: speed == Speed::Max, camera, fake };
            serve::run(board.target()?, options)
        }
        Command::Test { board, seconds, json } => selftest::run(&board.target()?, seconds, json),
        Command::Exec { board, after, speed, blank, program } => {
            let after = (after.clamp(0.0, 1e6) * 1e9) as ::board::Ns;
            let options = ::usb::exec::Options { after, real_time: speed == Speed::Real };
            exec::run(&board.board, &board.faults, !blank, options, program)
        }
        Command::Plug { board } => plug::run(&board.board, &board.faults),
        Command::Setup { what: SetupAction::Usb } => plug::print_setup(),
        Command::Trace { board, seconds, after, output, nets } => record::trace(&board.target()?, &nets, after, seconds, &output),
        Command::Video { board, png, seconds, camera, fake } => {
            record::video(&board.target()?, seconds, camera.as_deref(), &png, fake)
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("boardsim: {error}");
            ExitCode::from(2)
        }
    }
}
