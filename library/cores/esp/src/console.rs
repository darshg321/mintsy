//! What the firmware prints on UART0 and over USB, watched for the lines that say why it does not run.
//!
//! The peripherals pass on every byte they send (`Soc::print`), whether or not anything is wired to them. The texts are
//! those of the boot ROM and of ESP-IDF (`esp_system/panic.c`, `bootloader_support`).
use crate::soc::Soc;
use board::{Kind, Severity};
use std::collections::VecDeque;

/// Where a byte was printed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outlet {
    Uart0,
    Usb,
}

/// Lines kept for people who look at the state of the chip.
const LINES: usize = 40;
const LINE_MAX: usize = 400;

/// Part of a line, kind of the finding, what it is about (a crash prints several of these lines), and what to tell in front of the line.
const SIGNS: [(&str, Kind, &str, &str); 14] = [
    ("Guru Meditation Error", Kind::Program, "crash", "the firmware crashed"),
    ("abort() was called", Kind::Program, "crash", "the firmware gave up"),
    ("assert failed", Kind::Program, "crash", "the firmware found itself in an impossible state"),
    ("ESP_ERROR_CHECK failed", Kind::Program, "crash", "a driver call of the firmware failed"),
    ("A stack overflow in task", Kind::Program, "crash", "a task of the firmware ran out of stack"),
    ("Task watchdog got triggered", Kind::Program, "watchdog", "a task of the firmware blocks the others"),
    ("Interrupt wdt timeout", Kind::Program, "crash", "the firmware blocks its interrupts"),
    ("Brownout detector was triggered", Kind::Power, "VDD", "the supply voltage is too low"),
    ("invalid header", Kind::Program, "flash", "there is no bootloader in flash at address 0"),
    ("flash read err", Kind::Program, "flash", "the boot ROM cannot read the flash"),
    ("No bootable app partitions", Kind::Program, "flash", "the partition table names no program"),
    ("partition table", Kind::Program, "flash", "the partition table is unusable"),
    ("PSRAM ID read error", Kind::Program, "PSRAM", "the firmware expects PSRAM"),
    ("PSRAM chip is not connected", Kind::Program, "PSRAM", "the firmware expects another kind of PSRAM, or the module has none"),
];

#[derive(Debug)]
struct Line {
    text: String,
    outlet: Outlet,
    times: u32,
    /// How many of them have come from the other outlet too.
    twice: u32,
}

#[derive(Debug, Default)]
pub(crate) struct Console {
    /// The line being printed, one per outlet.
    open: [Vec<u8>; 2],
    lines: VecDeque<Line>,
    /// Everything on UART0, if somebody wants it.
    record: Option<Vec<u8>>,
    /// The last line that explains a crash.
    pub reason: Option<String>,
}

impl Console {
    /// A line that came several times in a row has its count behind it.
    pub fn lines(&self) -> impl Iterator<Item = String> {
        self.lines
            .iter()
            .map(|Line { text, times, .. }| if *times > 1 { format!("{text} ({times} times)") } else { text.clone() })
    }
    /// Another program starts, or the same one from the beginning: a line that was not finished never will be.
    pub fn forget(&mut self) {
        self.open = [Vec::new(), Vec::new()];
        self.reason = None;
    }
    pub fn keep_all(&mut self) {
        self.record.get_or_insert_default();
    }
    pub fn take(&mut self) -> Vec<u8> {
        self.record.as_mut().map_or_default(std::mem::take)
    }
}

impl Soc {
    /// The firmware prints a byte.
    pub(crate) fn print(&mut self, outlet: Outlet, byte: u8) {
        if outlet == Outlet::Uart0
            && let Some(record) = &mut self.console.record
        {
            record.push(byte);
        }
        let line = &mut self.console.open[outlet as usize];
        if byte != b'\n' && line.len() < LINE_MAX {
            line.push(byte);
            return;
        }
        let bytes = std::mem::take(line);
        self.print_line(outlet, String::from_utf8_lossy(&bytes).trim_end());
    }

    fn print_line(&mut self, outlet: Outlet, line: &str) {
        if line.is_empty() {
            return;
        }
        // the ROM and the bootloader print on both outlets, one faster than the other
        let same = |l: &&mut Line| l.outlet != outlet && l.twice < l.times && l.text == line;
        if let Some(before) = self.console.lines.iter_mut().find(same) {
            before.twice += 1;
            return;
        }
        if let Some(last) = self.console.lines.back_mut().filter(|last| last.outlet == outlet && last.text == line) {
            last.times += 1;
            return;
        }
        if self.console.lines.len() == LINES {
            self.console.lines.pop_front();
        }
        self.console.lines.push_back(Line { text: line.to_owned(), outlet, times: 1, twice: 0 });
        // "E (123) boot: No bootable app ..." names an error; an information about the partition table does not
        let Some((_, kind, about, what)) = SIGNS.iter().find(|(sign, ..)| line.contains(sign)) else { return };
        if line.starts_with("I (") || line.contains("\u{1b}[0;32m") {
            return;
        }
        let name = self.name.clone();
        self.console.reason = Some(line.to_owned());
        self.fabric.report(Severity::Error, *kind, &[&name, about], || format!("{name}: {what}. It printed: {line}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench;

    #[test]
    fn a_crash_is_reported_with_its_own_words() {
        let (mut soc, _) = bench::bare();
        let text = "I (24) boot: ## Label Usage\r\nI (30) partition table ok\r\n\
                    Guru Meditation Error: Core  1 panic'ed (LoadProhibited). Exception was unhandled.\r\n";
        for outlet in [Outlet::Uart0, Outlet::Usb] {
            for byte in text.bytes() {
                soc.print(outlet, byte);
            }
        }
        let findings = soc.fabric.findings();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].kind, Kind::Program);
        assert!(findings[0].message.contains("Core  1 panic'ed (LoadProhibited)"));
    }

    /// A crash prints several of these lines and is one trouble; that the module has no PSRAM is another.
    #[test]
    fn a_crash_does_not_hide_what_else_goes_wrong() {
        let (mut soc, _) = bench::bare();
        let lines = [
            "E (9) quad_psram: PSRAM ID read error: 0x00ffffff",
            "ESP_ERROR_CHECK failed: esp_err_t 0x105",
            "abort() was called",
        ];
        for line in lines {
            soc.print_line(Outlet::Uart0, line);
        }
        let told: Vec<_> = soc.fabric.findings().iter().map(|finding| (finding.about.as_deref(), finding.count)).collect();
        assert_eq!(told, [(Some("PSRAM"), 1), (Some("crash"), 2)]);
    }

    /// USB is ahead of UART0 by some lines, and a program may print the same line again.
    #[test]
    fn lines_on_both_outlets_are_shown_once() {
        let (mut soc, _) = bench::bare();
        let both = [(Outlet::Usb, "a\nb\nc\n"), (Outlet::Uart0, "a\nb\n"), (Outlet::Usb, "c\n"), (Outlet::Uart0, "c\nc\n")];
        for (outlet, text) in both {
            text.bytes().for_each(|byte| soc.print(outlet, byte));
        }
        assert_eq!(soc.console.lines().collect::<Vec<_>>(), ["a", "b", "c (2 times)"]);
    }
}
