//! `boardsim check`: what can be said about a board without switching it on.
use crate::machine;
use board::{Finding, Severity};
use kicad::{Coverage, Loaded, Status};
use std::path::Path;
use std::process::ExitCode;

pub fn run(path: &Path, faults: &[String]) -> Result<ExitCode, String> {
    let loaded = machine::load(path, faults)?;
    print!("{}", report(&loaded));
    let findings = loaded.checks.iter().chain(&loaded.copper.findings);
    let failed = findings.into_iter().any(|f| f.severity == Severity::Error);
    Ok(ExitCode::from(u8::from(failed)))
}

fn report(loaded: &Loaded) -> String {
    let sum = loaded.summary();
    let programs: Vec<String> = loaded.programs.iter().map(|p| format!("{} on {}", p.file.display(), p.processor)).collect();
    let mut out = format!(
        "{}\n  schematic  {}\n  board      {}\n  firmware   {}\n\n",
        loaded.spec.name,
        loaded.schematic.display(),
        loaded.pcb.display(),
        if programs.is_empty() { "none".to_owned() } else { programs.join(", ") },
    );
    out += &format!("Simulated: {} of {} chips, {} of {} parts\n", sum.chips_modelled, sum.chips, sum.parts_modelled, sum.parts);
    let with = |status: Status| loaded.coverage.iter().filter(move |c| c.status == status);
    out += &chips(loaded);
    for (title, status) in
        [("Simulated with a guess", Status::Assumed), ("Not simulated", Status::Unmodelled), ("Not fitted", Status::NotFitted)]
    {
        let parts: Vec<&Coverage> = with(status).collect();
        if !parts.is_empty() {
            out += &format!("\n{title}\n");
            for part in parts {
                out += &format!("  {}: {}\n", named(part), part.why);
            }
        }
    }
    let copper = &loaded.copper;
    out += "\nCopper against schematic\n";
    out += &if copper.compared {
        format!(
            "  {} pads, {} tracks, {} vias, {} zones: {} open, {} shorted\n",
            copper.pads, copper.tracks, copper.vias, copper.zones, copper.opens, copper.shorts
        )
    } else {
        "  no board file, not compared\n".to_owned()
    };
    for note in &copper.notes {
        out += &format!("  {note}\n");
    }
    let findings: Vec<&Finding> = loaded.checks.iter().chain(&copper.findings).collect();
    out += &format!("\n{}", list(&findings));
    out
}

/// Every chip with what its simulation rests on. A chip caught by a catch-all entry, or by none, must not look
/// like one that was written from its datasheet.
fn chips(loaded: &Loaded) -> String {
    let fitted = |c: &&Coverage| c.kind == kicad::Kind::Chip && !matches!(c.status, Status::Mechanical | Status::NotFitted);
    let chips: Vec<_> = loaded.coverage.iter().filter(fitted).map(|c| (named(c), loaded.library.entry(&c.entry))).collect();
    let width = chips.iter().map(|(name, _)| name.chars().count()).max().unwrap_or(0);
    let mut out = String::new();
    for (name, entry) in &chips {
        if let Some(entry) = entry.filter(|e| !e.generic) {
            let sheet = entry.datasheet.first().map_or("no datasheet", |d| d.url.as_str());
            out += &format!("  {name:<width$}  {:<8}  {sheet}\n", entry.status.to_string());
        }
    }
    let generic: Vec<_> = chips.iter().filter_map(|(name, entry)| Some((name, entry.filter(|e| e.generic)?))).collect();
    if !generic.is_empty() {
        out += "\nChips without an entry of their own in the parts library\n";
        generic.iter().for_each(|(name, entry)| out += &format!("  {name:<width$}  falls under \"{}\"\n", entry.name));
    }
    let unknown: Vec<&str> = chips.iter().filter(|(_, entry)| entry.is_none()).map(|(name, _)| name.as_str()).collect();
    if !unknown.is_empty() {
        out += &format!("\nChips the parts library does not know\n  {}\n", unknown.join("\n  "));
    }
    out
}

fn named(part: &Coverage) -> String {
    if part.value.is_empty() { part.reference.clone() } else { format!("{} {}", part.reference, part.value) }
}

/// Findings for a terminal, worst first.
pub fn list(findings: &[&Finding]) -> String {
    let mut sorted = findings.to_vec();
    sorted.sort_by_key(|f| std::cmp::Reverse(f.severity));
    if sorted.is_empty() {
        return "Nothing found\n".to_owned();
    }
    let mut out = "Findings\n".to_owned();
    for finding in sorted {
        let severity = match finding.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "note",
        };
        let times = if finding.count > 1 { format!(" ({} times)", finding.count) } else { String::new() };
        out += &format!("  {severity:<8} {}{times}\n", finding.message);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worst_findings_come_first() {
        let finding = |severity, message: &str, count| Finding {
            severity,
            code: "x",
            message: message.into(),
            refs: vec![],
            first_ns: 0,
            count,
        };
        let (a, b) = (finding(Severity::Info, "small", 1), finding(Severity::Error, "big", 3));
        assert_eq!(list(&[&a, &b]), "Findings\n  error    big (3 times)\n  note     small\n");
        assert_eq!(list(&[]), "Nothing found\n");
    }
}
