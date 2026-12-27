//! Reaches the firmware through its USB port from inside the simulation: waits for it to start, and types
//! settings into its command line.
use crate::sim::Sim;
use board::Ns;
use msp::messages::ApiVersion;
use msp::{Client, Error, Link};
use std::path::Path;

pub const MILLISECOND: Ns = 1_000_000;
/// The USB port opens long before the firmware answers: without a gyro, Betaflight first blinks its LEDs for six
/// seconds (`indicateFailure` in fc/init.c).
const FIRST_ANSWER_MS: u32 = 15_000;
const POLL_MS: u32 = 100;
/// A firmware that starts takes well under a second to open its port.
const BOOT_LIMIT: Ns = 20_000 * MILLISECOND;

/// The board's USB port. Waiting for an answer is what makes simulated time pass.
pub struct Wire<'a>(pub &'a mut dyn Sim);

impl Link for Wire<'_> {
    fn send(&mut self, data: &[u8]) -> Result<(), String> {
        self.0.usb_send(data);
        Ok(())
    }
    fn receive(&mut self, ms: u32) -> Result<Vec<u8>, String> {
        self.0.run_for(Ns::from(ms) * MILLISECOND)?;
        Ok(self.0.usb_take())
    }
}

/// Runs until the computer sees the USB port. Returns the time it opened.
pub fn wait_for_port(sim: &mut dyn Sim, limit: Ns) -> Result<Ns, String> {
    let end = sim.now() + limit;
    while sim.now() < end {
        sim.run_for(20 * MILLISECOND)?;
        if sim.usb_ready() {
            return Ok(sim.now());
        }
    }
    let status = sim.status();
    let states =
        status.as_object().into_iter().flatten().map(|(name, s)| format!("{name}: {}", s["state"].as_str().unwrap_or("?")));
    Err(format!("no USB port after {:.0} s; {}", limit as f64 / 1e9, states.collect::<Vec<_>>().join(", ")))
}

/// Asks until the firmware answers for the first time.
pub fn wait_for_answer<L: Link>(client: &mut Client<L>) -> Result<(), Error> {
    client.set_timeout_ms(POLL_MS);
    let mut result = Err(Error::Timeout);
    for _ in 0..FIRST_ANSWER_MS / POLL_MS {
        result = client.get::<ApiVersion>().map(drop);
        if result != Err(Error::Timeout) {
            break;
        }
    }
    client.set_timeout_ms(1000);
    result
}

/// Betaflight CLI commands from a file, as pasted into the app's CLI tab.
#[derive(Debug, Clone)]
pub struct Script {
    pub name: String,
    pub lines: Vec<String>,
}

impl Script {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        Ok(Self { name, lines: commands(&text) })
    }

    /// Boots the firmware, runs the commands, saves, and waits for the restart. Returns what the firmware
    /// complained about; `Err` when it could not be reached at all.
    pub fn apply(&self, sim: &mut dyn Sim) -> Result<Vec<String>, String> {
        let failed = |e: Error| format!("{}: {e}", self.name);
        wait_for_port(sim, BOOT_LIMIT)?;
        let mut client = Client::new(Wire(sim));
        wait_for_answer(&mut client).map_err(failed)?;
        let mut complaints = Vec::new();
        let mut cli = client.cli().map_err(failed)?;
        for line in &self.lines {
            let answer = cli.run(line).map_err(failed)?;
            if answer.contains("###ERROR") {
                complaints.push(format!("{line}: {}", answer.trim().trim_matches('#')));
            }
        }
        cli.save().map_err(failed)?;
        // The port closes for the restart. Give the old session time to end, or its last moments look ready.
        sim.run_for(100 * MILLISECOND)?;
        wait_for_port(sim, BOOT_LIMIT)?;
        wait_for_answer(&mut Client::new(Wire(sim))).map_err(failed)?;
        Ok(complaints)
    }
}

/// Lines to type: without comments, and without the final `save`, which `apply` does itself.
fn commands(text: &str) -> Vec<String> {
    let lines = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#'));
    lines.take_while(|l| !matches!(*l, "save" | "exit")).map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_lose_comments_and_the_final_save() {
        let text = "# Mini-Air\r\n\r\nset a = 1\r\n  beacon RX_LOST\n# set b = 2\nsave\nset c = 3\n";
        assert_eq!(commands(text), ["set a = 1", "beacon RX_LOST"]);
    }
}
