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

#[derive(Debug, Default)]
pub(crate) struct Console {
    /// The line being printed, one per outlet.
    open: [Vec<u8>; 2],
    lines: VecDeque<String>,
    /// Everything on UART0, if somebody wants it.
    record: Option<Vec<u8>>,
    /// The last line that explains a crash.
    pub reason: Option<String>,
}

impl Console {
    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().map(String::as_str)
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
        self.print_line(String::from_utf8_lossy(&bytes).trim_end());
    }

    fn print_line(&mut self, line: &str) {
        if line.is_empty() || self.console.lines.back().is_some_and(|last| last == line) {
            return; // often printed on both outlets
        }
        if self.console.lines.len() == LINES {
            self.console.lines.pop_front();
        }
        self.console.lines.push_back(line.to_owned());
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
}
