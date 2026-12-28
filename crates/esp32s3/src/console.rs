//! What the firmware prints on UART0 and over USB, watched for the lines that say why it does not run. Owner: espsoc.
//!
//! The peripherals pass on every byte they send (`Soc::print`), whether or not anything is wired to them. The texts are
//! those of the boot ROM and of ESP-IDF (`esp_system/panic.c`, `bootloader_support`).
use crate::soc::Soc;
use board::Severity;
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

/// Part of a line, code of the finding, and what to tell in front of the line.
const SIGNS: [(&str, &str, &str); 14] = [
    ("Guru Meditation Error", "mcu-panic", "the firmware crashed"),
    ("abort() was called", "mcu-panic", "the firmware gave up"),
    ("assert failed", "mcu-panic", "the firmware found itself in an impossible state"),
    ("ESP_ERROR_CHECK failed", "mcu-panic", "a driver call of the firmware failed"),
    ("A stack overflow in task", "mcu-panic", "a task of the firmware ran out of stack"),
    ("Task watchdog got triggered", "mcu-panic", "a task of the firmware blocks the others"),
    ("Interrupt wdt timeout", "mcu-panic", "the firmware blocks its interrupts"),
    ("Brownout detector was triggered", "mcu-brownout", "the supply voltage is too low"),
    ("invalid header", "mcu-no-image", "there is no bootloader in flash at address 0"),
    ("flash read err", "mcu-no-image", "the boot ROM cannot read the flash"),
    ("No bootable app partitions", "mcu-no-image", "the partition table names no program"),
    ("partition table", "mcu-no-image", "the partition table is unusable"),
    ("PSRAM ID read error", "mcu-psram", "the firmware expects PSRAM"),
    ("PSRAM chip is not connected", "mcu-psram", "the firmware expects another kind of PSRAM, or the module has none"),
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
        let Some((_, code, what)) = SIGNS.iter().find(|(sign, ..)| line.contains(sign)) else { return };
        if line.starts_with("I (") || line.contains("\u{1b}[0;32m") {
            return;
        }
        let name = self.name.clone();
        self.console.reason = Some(line.to_owned());
        self.fabric.report(Severity::Error, *code, &[&name], || format!("{name}: {what}. It printed: {line}"));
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
        assert_eq!(findings[0].code, "mcu-panic");
        assert!(findings[0].message.contains("Core  1 panic'ed (LoadProhibited)"));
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
