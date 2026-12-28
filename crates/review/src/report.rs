//! A review in words: short for a terminal, whole as Markdown or as one page of HTML.
use crate::{Number, Remark, Review, Sure, Verdict};
use std::fmt::Write;

/// Three digits are more than a board can tell.
fn number(value: f64) -> String {
    let digits = match value.abs() {
        size if size >= 100.0 => 0,
        size if size >= 10.0 => 1,
        size if size >= 1.0 || size == 0.0 => 2,
        _ => 3,
    };
    let text = format!("{value:.digits$}");
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text }
}

fn with_unit(own: &Number) -> String {
    if own.unit.is_empty() { number(own.value) } else { format!("{} {}", number(own.value), own.unit) }
}

fn facts(review: &Review) -> String {
    let facts = &review.facts;
    format!(
        "{} by {} mm, {} layers, {} mm thick, {} parts, {} nets, {} vias",
        number(facts.width_mm),
        number(facts.height_mm),
        facts.layers,
        number(facts.thickness_mm),
        facts.parts,
        facts.nets,
        facts.vias
    )
}

fn tally(review: &Review) -> String {
    let counts = Verdict::ALL.map(|verdict| (verdict, review.remarks.iter().filter(|remark| remark.verdict == verdict).count()));
    let words = counts.iter().filter(|(_, count)| *count > 0).map(|(verdict, count)| {
        let word = match verdict {
            Verdict::Serious => "serious",
            Verdict::Worth => "worth changing",
            Verdict::Minor => "minor",
            Verdict::NotHere => "often advised but not needed here",
            Verdict::Fine => "fine",
        };
        format!("{count} {word}")
    });
    words.collect::<Vec<_>>().join(", ")
}

/// Rows of the table of currents that nobody knows: part, supply, what its copper carries.
fn open(review: &Review) -> Vec<[String; 3]> {
    /// Beyond these it is a list of all plugs.
    const MOST: usize = 16;
    let row = |own: &crate::Open| {
        let name = if own.value.is_empty() || own.is_plug { own.part.clone() } else { format!("{} ({})", own.part, own.value) };
        let carries = own.carries.map(|amps| format!("{} until {}", physics::readable(amps, physics::Unit::Ampere), own.until));
        [name, own.net.clone(), carries.unwrap_or_else(|| "no way found to it".into())]
    };
    review.open.iter().take(MOST).map(row).collect()
}

/// Rows of the table of currents that were counted: supply, amperes, who takes the most.
fn counted(review: &Review) -> Vec<[String; 3]> {
    const NAMED: usize = 4;
    let amps = |amps: f64| physics::readable(amps, physics::Unit::Ampere);
    let row = |own: &crate::Counted| {
        let named = own.parts.iter().take(NAMED).map(|(part, own)| format!("{part} {}", amps(*own)));
        let mut parts: Vec<String> = named.collect();
        if own.parts.len() > NAMED {
            parts.push(format!("{} more", own.parts.len() - NAMED));
        }
        if !own.is_complete {
            parts.push("others not known".into());
        }
        [own.net.clone(), amps(own.amps), parts.join(", ")]
    };
    review.counted.iter().map(row).collect()
}

/// What was measured against what counts, in one line; empty without numbers.
fn numbers(remark: &Remark) -> String {
    let found = remark.found.as_ref().map(|own| format!("{}: {}", own.what, with_unit(own)));
    let counts = remark.counts.as_ref().map(|own| format!("{}: {}", own.what, with_unit(own)));
    [found, counts].into_iter().flatten().collect::<Vec<_>>().join("; ")
}

fn sure(remark: &Remark) -> &'static str {
    match remark.sure {
        Sure::Certain => "certain",
        Sure::Likely => "likely",
        Sure::Rough => "a rough estimate",
    }
}

/// For a terminal. What is fine is only counted, unless `all` is asked for.
pub fn text(review: &Review, all: bool) -> String {
    let mut out = format!("{} for {}\n{}\n{}\n{}\n", review.board, review.maker, review.headline, facts(review), tally(review));
    for verdict in Verdict::ALL {
        let remarks: Vec<&Remark> = review.remarks.iter().filter(|remark| remark.verdict == verdict).collect();
        if remarks.is_empty() {
            continue;
        }
        if verdict == Verdict::Fine && !all {
            let titles: Vec<&str> = remarks.iter().map(|remark| remark.title.as_str()).collect();
            let _ = writeln!(out, "\n{}\n  {}", verdict.title(), titles.join("; "));
            continue;
        }
        let _ = writeln!(out, "\n{}", verdict.title());
        for remark in remarks {
            let _ = writeln!(out, "  [{}] {}\n      {}", remark.area.word(), remark.title, remark.reason);
            if let Some(improve) = &remark.improve {
                let _ = writeln!(out, "      {improve}");
            }
            let shown =
                remark.places.iter().take(3).map(ToString::to_string).filter(|place| !place.is_empty()).collect::<Vec<_>>();
            if !shown.is_empty() && verdict != Verdict::Fine {
                let more = remark.count.saturating_sub(shown.len());
                let more = if more > 0 { format!("; {more} more") } else { String::new() };
                let _ = writeln!(out, "      {}{more}", shown.join("; "));
            }
        }
    }
    for (title, lines) in [("Assumed", &review.assumed), ("Not judged", &review.not_judged)] {
        if !lines.is_empty() {
            let _ = writeln!(out, "\n{title}\n  {}", lines.join("\n  "));
        }
    }
    out
}

pub fn markdown(review: &Review) -> String {
    let mut out = format!(
        "# {}\n\n**{}** ({})\n\n{}. {}.\n",
        review.board,
        review.headline,
        review.maker,
        facts(review),
        capital(&tally(review))
    );
    for verdict in Verdict::ALL {
        let remarks: Vec<&Remark> = review.remarks.iter().filter(|remark| remark.verdict == verdict).collect();
        if remarks.is_empty() {
            continue;
        }
        let _ = writeln!(out, "\n## {}\n", verdict.title());
        for remark in remarks {
            let _ = writeln!(out, "- **{}** ({}). {}", remark.title, remark.area.title(), remark.reason);
            for line in details(remark) {
                let _ = writeln!(out, "  - {line}");
            }
        }
    }
    for (title, lines) in [("Assumed", &review.assumed), ("Not judged", &review.not_judged)] {
        if !lines.is_empty() {
            let _ = writeln!(out, "\n## {title}\n");
            for line in lines {
                let _ = writeln!(out, "- {line}");
            }
        }
    }
    let rows = open(review);
    if !rows.is_empty() {
        let _ = writeln!(out, "\n## Currents that nobody knows\n\n| Part | Supply | Its copper carries |\n|---|---|---|");
        for row in rows {
            let _ = writeln!(out, "| {} |", row.join(" | "));
        }
    }
    let rows = counted(review);
    if !rows.is_empty() {
        let _ = writeln!(out, "\n## Currents that were counted\n\n| Supply | Current | Who takes it |\n|---|---|---|");
        for row in rows {
            let _ = writeln!(out, "| {} |", row.join(" | "));
        }
    }
    out
}

fn details(remark: &Remark) -> Vec<String> {
    let mut lines = Vec::new();
    lines.extend(remark.improve.clone());
    let numbers = numbers(remark);
    if !numbers.is_empty() {
        lines.push(format!("{} ({})", capital(&numbers), sure(remark)));
    }
    let places: Vec<String> = remark.places.iter().map(ToString::to_string).filter(|place| !place.is_empty()).collect();
    if !places.is_empty() && remark.verdict != Verdict::Fine {
        let more = remark.count.saturating_sub(places.len());
        let more = if more > 0 { format!("; {more} more") } else { String::new() };
        lines.push(format!("Where: {}{more}", places.join("; ")));
    }
    if !remark.source.is_empty() {
        lines.push(format!("Source: {}", remark.source));
    }
    lines
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

const STYLE: &str = "
:root{color-scheme:light dark;--ink:#1c1f23;--dim:#626a73;--line:#d9dde2;--ground:#fff;--serious:#b3261e;--worth:#9a5b00;--minor:#4d5661;--fine:#1f7a3d;--not:#3d5a9b}
@media(prefers-color-scheme:dark){:root{--ink:#e4e7eb;--dim:#98a1ab;--line:#343a41;--ground:#16181b;--serious:#ff8a80;--worth:#f0b35a;--minor:#aab3bd;--fine:#6fcf8b;--not:#9db7f5}}
body{margin:0 auto;max-width:52rem;padding:2rem 1.25rem 4rem;font:16px/1.5 system-ui,sans-serif;color:var(--ink);background:var(--ground)}
h1{font-size:1.6rem;margin:0}h2{font-size:1.05rem;margin:2.2rem 0 .3rem}.lead{font-size:1.15rem;margin:.2rem 0}.dim,small{color:var(--dim)}
details{border-top:1px solid var(--line);padding:.55rem 0}summary{cursor:pointer;list-style:none;display:flex;gap:.7rem;justify-content:space-between}
summary::-webkit-details-marker{display:none}summary b{font-weight:600}.area{color:var(--dim);white-space:nowrap;font-size:.85rem}p{margin:.35rem 0}
dl{display:grid;grid-template-columns:max-content 1fr;gap:.15rem .9rem;margin:.4rem 0;font-size:.9rem}dt{color:var(--dim)}dd{margin:0;overflow-wrap:anywhere}
.serious h2{color:var(--serious)}.worth h2{color:var(--worth)}.minor h2{color:var(--minor)}.fine h2{color:var(--fine)}.not h2{color:var(--not)}
table{border-collapse:collapse;font-size:.9rem}td,th{text-align:left;font-weight:400;padding:.2rem 1rem .2rem 0;border-top:1px solid var(--line)}th{color:var(--dim);border:0}
@media print{details{break-inside:avoid}}";

/// One page that needs nothing else.
pub fn html(review: &Review) -> String {
    let title = escaped(&review.board);
    let mut out = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\
         <title>Review of {title}</title><style>{STYLE}</style></head><body><h1>{title}</h1><p class=\"lead\">{}</p><p>{}</p>\
         <p class=\"dim\">{}.<br>{}.</p>",
        escaped(&review.headline),
        escaped(&review.maker),
        escaped(&facts(review)),
        capital(&tally(review))
    );
    for verdict in Verdict::ALL {
        let remarks: Vec<&Remark> = review.remarks.iter().filter(|remark| remark.verdict == verdict).collect();
        if remarks.is_empty() {
            continue;
        }
        let class = match verdict {
            Verdict::Serious => "serious",
            Verdict::Worth => "worth",
            Verdict::Minor => "minor",
            Verdict::NotHere => "not",
            Verdict::Fine => "fine",
        };
        let _ = write!(out, "<section class=\"{class}\"><h2>{}</h2>", verdict.title());
        for remark in remarks {
            let open = if verdict <= Verdict::Worth { " open" } else { "" };
            let _ = write!(
                out,
                "<details{open}><summary><b>{}</b><span class=\"area\">{}</span></summary><p>{}</p>",
                escaped(&remark.title),
                remark.area.title(),
                escaped(&remark.reason)
            );
            if let Some(improve) = &remark.improve {
                let _ = write!(out, "<p>{}</p>", escaped(improve));
            }
            out += &table(remark);
            out += "</details>";
        }
        out += "</section>";
    }
    for (title, lines) in [("Assumed", &review.assumed), ("Not judged", &review.not_judged)] {
        if !lines.is_empty() {
            let items = lines.iter().map(|line| escaped(line)).collect::<Vec<_>>().join("</li><li>");
            let _ = write!(out, "<section><h2>{title}</h2><ul><li>{items}</li></ul></section>");
        }
    }
    let rows = open(review);
    if !rows.is_empty() {
        out +=
            "<section><h2>Currents that nobody knows</h2><table><tr><th>Part</th><th>Supply</th><th>Its copper carries</th></tr>";
        for row in rows {
            let _ = write!(out, "<tr><td>{}</td></tr>", row.map(|cell| escaped(&cell)).join("</td><td>"));
        }
        out += "</table></section>";
    }
    let rows = counted(review);
    if !rows.is_empty() {
        out += "<section><h2>Currents that were counted</h2><table><tr><th>Supply</th><th>Current</th><th>Who takes it</th></tr>";
        for row in rows {
            let _ = write!(out, "<tr><td>{}</td></tr>", row.map(|cell| escaped(&cell)).join("</td><td>"));
        }
        out += "</table></section>";
    }
    out + "</body></html>\n"
}

fn table(remark: &Remark) -> String {
    let mut rows: Vec<(String, String)> = Vec::new();
    for own in [&remark.found, &remark.counts].into_iter().flatten() {
        rows.push((capital(&own.what), with_unit(own)));
    }
    if remark.found.is_some() {
        rows.push(("How sure".into(), sure(remark).into()));
    }
    let places: Vec<String> = remark.places.iter().map(ToString::to_string).filter(|place| !place.is_empty()).collect();
    if !places.is_empty() && remark.verdict != Verdict::Fine {
        let more = remark.count.saturating_sub(places.len());
        let more = if more > 0 { format!("; {more} more") } else { String::new() };
        rows.push(("Where".into(), places.join("; ") + &more));
    }
    if !remark.source.is_empty() {
        rows.push(("Source".into(), remark.source.clone()));
    }
    if rows.is_empty() {
        return String::new();
    }
    let mut out = String::from("<dl>");
    for (name, value) in rows {
        let _ = write!(out, "<dt>{}</dt><dd>{}</dd>", escaped(&name), escaped(&value));
    }
    out + "</dl>"
}
