//! A real program on this computer that has the board of a session plugged in, while the page, agents and hands go on using it.
use crate::world::World;
use board::Ns;
use serde_json::{Map, Value, json};
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, ExitStatus, Stdio};
use usb::exec::Guest;
use usb::{Board, Computer};

/// Bytes of its output that come back at most, the last ones.
pub const OUTPUT: u64 = 32 * 1024;

/// The last program that was started, also after its end.
pub struct Program {
    pub name: String,
    guest: Option<Guest>,
    /// What it prints, unless it has a terminal of its own.
    output: Option<File>,
    /// How much of that somebody has read.
    read: u64,
    /// Its exit code, or why it was ended.
    end: Option<Result<i32, String>>,
}

impl Program {
    /// `words` are the program and its arguments. `from` is where it is started: `folder`, `environment` and `terminal`, a process
    /// whose input and output it shares.
    fn start(words: &[String], from: Option<&Map<String, Value>>, computer: Computer, now: Ns) -> Result<Self, String> {
        let (name, arguments) = words.split_first().ok_or("which program?")?;
        let mut command = Command::new(name);
        command.args(arguments);
        let from = |key: &str| from.and_then(|from| from.get(key));
        if let Some(folder) = from("folder").and_then(Value::as_str) {
            command.current_dir(folder);
        }
        if let Some(environment) = from("environment").and_then(Value::as_object) {
            command.env_clear().envs(environment.iter().filter_map(|(name, value)| Some((name, value.as_str()?))));
        }
        let mut output = None;
        if let Some(process) = from("terminal").and_then(Value::as_u64) {
            let stream = |number: u8| {
                let path = format!("/proc/{process}/fd/{number}");
                let file = File::options().read(number == 0).write(number > 0).open(&path);
                file.map_err(|error| format!("cannot use the terminal of process {process}: {error}"))
            };
            command.stdin(stream(0)?).stdout(stream(1)?).stderr(stream(2)?);
        } else {
            let file = catch(&mut command)?;
            // Python would keep its words to itself until it ends
            command.env("PYTHONUNBUFFERED", "1");
            output = Some(file);
        }
        let guest = Guest::start(computer, command, now)?;
        Ok(Self { name: name.clone(), guest: Some(guest), output, read: 0, end: None })
    }
    pub fn is_running(&self) -> bool {
        self.guest.is_some()
    }
    pub fn computer(&self) -> Option<&Computer> {
        self.guest.as_ref().map(Guest::computer)
    }
    pub fn process(&self) -> Option<u32> {
        self.guest.as_ref().map(Guest::process)
    }

    /// Lets the program and the board go on for a moment. Gives the devices back when the program has ended.
    pub fn step(&mut self, board: &mut dyn Board, most: Ns, real_time: bool) -> Option<Computer> {
        let end = match self.guest.as_mut()?.step(board, most, real_time) {
            Ok(None) => return None,
            Ok(Some(status)) => Ok(code(status)),
            Err(error) => Err(error),
        };
        self.end = Some(end);
        self.guest.take().map(Guest::leave)
    }
    /// Ends it at once.
    pub fn kill(&mut self, why: &str) -> Option<Computer> {
        self.end.get_or_insert_with(|| Err(why.to_owned()));
        self.guest.take().map(Guest::leave)
    }

    fn printed(&self) -> u64 {
        self.output.as_ref().and_then(|file| file.metadata().ok()).map_or(0, |data| data.len())
    }
    /// What it has printed and nobody has read, or the start of it when that is much.
    pub fn unread(&self) -> Vec<u8> {
        let Some(file) = &self.output else { return Vec::new() };
        let mut text = vec![0; (self.printed() - self.read).min(OUTPUT) as usize];
        let read = file.read_at(&mut text, self.read).unwrap_or(0);
        text.truncate(read);
        text
    }
    /// Only the last words count.
    pub fn skip(&mut self) {
        self.read = self.read.max(self.printed().saturating_sub(OUTPUT));
    }
    /// How it is doing, with what is unread.
    pub fn tell(&mut self) -> Value {
        let text = self.unread();
        self.read += text.len() as u64;
        let mut told = json!({ "program": self.name, "running": self.is_running() });
        if self.output.is_some() {
            told["output"] = json!(String::from_utf8_lossy(&text));
        }
        if self.read < self.printed() {
            told["more"] = json!(true);
        }
        match &self.end {
            Some(Ok(code)) => told["exit_code"] = json!(code),
            Some(Err(why)) => told["ended"] = json!(why),
            None => {}
        }
        told
    }
}

/// The output of a program that nobody watches goes into a file without a name.
pub fn catch(command: &mut Command) -> Result<File, String> {
    let failed = |error: std::io::Error| format!("cannot keep the output of the program: {error}");
    let path = std::env::temp_dir().join(format!("boardsim-exec-{}-{:?}.txt", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_file(&path);
    // `append`, because the program and what it starts share the file
    let file = File::options().create_new(true).append(true).read(true).open(&path).map_err(failed)?;
    let _ = std::fs::remove_file(&path); // it lives on until it is closed
    command.stdin(Stdio::null()).stdout(file.try_clone().map_err(failed)?).stderr(file.try_clone().map_err(failed)?);
    Ok(file)
}

/// As a shell reports it, also for a program that a signal ended.
pub fn code(status: ExitStatus) -> i32 {
    status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

impl World {
    pub fn has_program(&self) -> bool {
        self.program.as_ref().is_some_and(Program::is_running)
    }
    pub fn program_name(&self) -> &str {
        self.program.as_ref().map_or("no program", |program| program.name.as_str())
    }
    /// The computer that the devices of the board are plugged into: the program may have it for itself.
    pub fn computer_now(&self) -> &Computer {
        self.program.as_ref().and_then(Program::computer).unwrap_or(&self.computer)
    }
    /// Starts a program that has the USB devices and serial ports of the board for itself.
    pub fn start_program(&mut self, words: &[String], from: Option<&Map<String, Value>>) -> Result<(), String> {
        let nothing = Computer::new(&mut self.machine, []);
        let computer = std::mem::replace(&mut self.computer, nothing);
        let now = self.now();
        match Program::start(words, from, computer, now) {
            Ok(program) => {
                self.program = Some(program);
                Ok(())
            }
            Err(error) => {
                self.take_computer(None);
                Err(error)
            }
        }
    }
    /// The devices come back to the commands of this session. Without a computer they are plugged into a new one.
    pub fn take_computer(&mut self, computer: Option<Computer>) {
        let parts = self.loaded.spec.parts.iter().map(|part| part.reference.as_str());
        self.computer = computer.unwrap_or_else(|| Computer::new(&mut self.machine, parts));
    }
    /// Ends a program that still runs.
    pub fn end_program(&mut self, why: &str) {
        if let Some(computer) = self.program.as_mut().and_then(|program| program.kill(why)) {
            self.computer = computer;
        }
    }
}
