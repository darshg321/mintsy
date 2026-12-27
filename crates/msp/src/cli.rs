//! Betaflight's command line (`src/main/cli/cli.c`): it echoes what is typed and ends every answer with a prompt.
use crate::{Error, Link};

const PROMPT: &str = "\r\n# ";
const POLL_MS: u32 = 5;
/// A dump has comment lines that start like the prompt, and the firmware may take 16 ms to send the next piece. Only a
/// prompt followed by silence is one.
const SILENCE_MS: u32 = 50;
/// Longest silence in the middle of an answer. Saving erases flash, which can stall the firmware for two seconds.
const PATIENCE_MS: u32 = 5000;
/// What the firmware prints last when a session ends.
const GOODBYES: [&str; 2] = ["Rebooting", "leaving CLI mode, no reboot"];

/// The CLI of a flight controller. Dropping it leaves the CLI open; use `exit`, `leave` or `save`.
pub struct Cli<'a, L> {
    link: &'a mut L,
}

impl<'a, L: Link> Cli<'a, L> {
    /// `#` opens the CLI after 100 ms without further input. In a CLI that is already open, the line is a comment.
    pub(crate) fn enter(link: &'a mut L) -> Result<Self, Error> {
        link.send(b"#\n").map_err(Error::Link)?;
        let mut cli = Self { link };
        cli.answer()?;
        Ok(cli)
    }

    /// Runs one command line and returns what it printed, with `\n` line ends.
    ///
    /// Commands that restart the firmware never return to the prompt: use `save` and `exit` for those.
    pub fn run(&mut self, command: &str) -> Result<String, Error> {
        let command = command.trim();
        self.type_line(command)?;
        let answer = self.answer()?;
        Ok(tidy(&answer, command))
    }

    /// Leaves the CLI without saving. The firmware restarts, and the port with it.
    pub fn exit(self) -> Result<String, Error> {
        self.last_words("exit")
    }

    /// Leaves the CLI without a restart. Arming stays blocked until the next one.
    pub fn leave(self) -> Result<String, Error> {
        self.last_words("exit noreboot")
    }

    /// Saves the settings. The firmware restarts, and the port with it. If it refuses, the CLI stays open.
    pub fn save(self) -> Result<String, Error> {
        self.last_words("save")
    }

    fn type_line(&mut self, line: &str) -> Result<(), Error> {
        self.link.send(format!("{line}\n").as_bytes()).map_err(Error::Link)
    }

    /// Everything up to and including the next prompt.
    fn answer(&mut self) -> Result<String, Error> {
        let (text, found) = self.listen(|text| text.ends_with(PROMPT))?;
        if found { Ok(text) } else { Err(Error::Timeout) }
    }

    fn last_words(mut self, command: &str) -> Result<String, Error> {
        self.type_line(command)?;
        let ended = |text: &str| GOODBYES.iter().any(|goodbye| text.trim_end().ends_with(goodbye));
        let (text, found) = self.listen(|text| ended(text) || text.ends_with(PROMPT))?;
        match (found, ended(&text)) {
            (false, _) => Err(Error::Timeout),
            (true, false) => Err(Error::Cli(tidy(&text, command))),
            (true, true) => Ok(tidy(&text, command)),
        }
    }

    /// Collects text until `complete` holds and silence follows. The flag is false if patience ran out first.
    fn listen(&mut self, complete: impl Fn(&str) -> bool) -> Result<(String, bool), Error> {
        let mut text = Vec::new();
        let mut silence = 0;
        loop {
            let data = self.link.receive(POLL_MS).map_err(Error::Link)?;
            silence = if data.is_empty() { silence + POLL_MS } else { 0 };
            text.extend(data);
            // look once per silence, not at every poll of a long one
            if silence == SILENCE_MS || silence >= PATIENCE_MS {
                let so_far = String::from_utf8_lossy(&text);
                let done = complete(&so_far);
                if done || silence >= PATIENCE_MS {
                    return Ok((so_far.into_owned(), done));
                }
            }
        }
    }
}

/// Removes the echo of the command and the prompt after its output.
fn tidy(answer: &str, command: &str) -> String {
    let output = answer.strip_prefix(command).unwrap_or(answer);
    let output = output.strip_suffix(PROMPT).unwrap_or(output);
    output.replace("\r\n", "\n").trim_matches('\n').to_string()
}
