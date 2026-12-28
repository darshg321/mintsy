//! Development tool: sheets of a schematic as SVG files, to be looked at or compared with a plot of `KiCad`, or all of it as JSON.
//!
//! `cargo run -p kicad --example sheet -- SCHEMATIC.kicad_sch FOLDER [dark] [spots] [frameless]` writes one file for every sheet, and `all.json`.
//! With `time` instead of a folder it says how long it takes and how large it is.
use kicad::sheets::{Ink, Paint, Role, Schematic, SheetDrawing, Text};
use std::fmt::Write;
use std::path::Path;
use std::time::{Duration, Instant};

/// Colours in the manner of `KiCad`'s own two themes: light ground, dark ground.
#[expect(clippy::match_same_arms, reason = "one line for each kind of thing")]
fn colour(role: Role) -> (&'static str, &'static str) {
    match role {
        Role::Ground => ("#ffffc2", "#2f3330"),
        Role::BoxGround => ("#ffffff", "#26292c"),
        Role::Wire | Role::Junction => ("#009600", "#5fbf6a"),
        Role::Bus => ("#000084", "#6c8ff0"),
        Role::NoConnect => ("#000084", "#7c93d8"),
        Role::Label => ("#0f0f0f", "#e4e4e4"),
        Role::GlobalLabel | Role::Body | Role::Pin => ("#840000", "#d08770"),
        Role::HierarchicalLabel => ("#725600", "#d8b45c"),
        Role::Directive => ("#484848", "#a8a8a8"),
        Role::PinName | Role::Reference | Role::Value => ("#006464", "#7cc4c4"),
        Role::PinNumber => ("#a90000", "#d57b7b"),
        Role::Field | Role::Box | Role::BoxField => ("#840084", "#c58fd0"),
        Role::BoxName | Role::BoxPin => ("#006464", "#7cc4c4"),
        Role::BoxFile => ("#725600", "#d8b45c"),
        Role::Note => ("#0000c2", "#8aa4f0"),
        Role::Area => ("#ff0000", "#d56a6a"),
        Role::Frame => ("#840000", "#8a8f98"),
        Role::NotFitted => ("#dc090d", "#e05a5a"),
    }
}

struct Svg {
    out: String,
    dark: bool,
}

impl Svg {
    fn colour(&self, role: Role, own: Option<[u8; 4]>) -> String {
        let (light, dark) = colour(role);
        own.map_or_else(
            || if self.dark { dark } else { light }.to_owned(),
            |[r, g, b, a]| format!("#{r:02x}{g:02x}{b:02x}{a:02x}"),
        )
    }

    fn paint(&mut self, paint: &Paint) {
        let colour = self.colour(paint.role, paint.colour);
        let _ = if paint.width > 0.0 {
            writeln!(self.out, r#"<path d="{}" fill="none" stroke="{colour}" stroke-width="{}"/>"#, paint.d, paint.width)
        } else {
            writeln!(self.out, r#"<path d="{}" fill="{colour}"/>"#, paint.d)
        };
    }

    fn text(&mut self, text: &Text) {
        let mut d = String::new();
        for stroke in text.strokes() {
            for (index, [x, y]) in stroke.iter().enumerate() {
                let _ = write!(d, "{}{x:.3} {y:.3}", if index == 0 { 'M' } else { 'L' });
            }
        }
        let colour = self.colour(text.role, text.colour);
        let name = text.text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let _ = writeln!(
            self.out,
            r#"<g class="stroked-text"><desc>{name}</desc><path d="{d}" fill="none" stroke="{colour}" stroke-width="{}"/></g>"#,
            text.pen
        );
    }

    fn ink(&mut self, ink: &Ink, grounds: bool) {
        ink.paints.iter().filter(|paint| paint.role.is_ground() == grounds).for_each(|paint| self.paint(paint));
        if !grounds {
            ink.texts.iter().for_each(|text| self.text(text));
        }
    }
}

fn svg(sheet: &SheetDrawing, dark: bool, with_spots: bool, with_frame: bool) -> String {
    let mut svg = Svg { out: String::new(), dark };
    let _ = writeln!(
        svg.out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{0}mm" height="{1}mm" viewBox="0 0 {0} {1}" stroke-linecap="round" stroke-linejoin="round">
<rect width="100%" height="100%" fill="{2}"/>"#,
        sheet.width,
        sheet.height,
        if dark { "#1b1d1f" } else { "#ffffff" }
    );
    for picture in &sheet.pictures {
        let (x, y) = (picture.x - picture.width / 2.0, picture.y - picture.height / 2.0);
        let kind = if picture.data.starts_with("/9j") { "jpeg" } else { "png" };
        let _ = writeln!(
            svg.out,
            r#"<image x="{x}" y="{y}" width="{}" height="{}" preserveAspectRatio="none" xlink:href="data:image/{kind};base64,{}"/>"#,
            picture.width, picture.height, picture.data
        );
    }
    for grounds in [true, false] {
        if with_frame {
            svg.ink(&sheet.frame, grounds);
        }
        svg.ink(&sheet.notes, grounds);
        for own in &sheet.boxes {
            svg.ink(&own.ink, grounds);
        }
        for symbol in &sheet.symbols {
            svg.ink(&symbol.ink, grounds);
        }
    }
    for symbol in &sheet.symbols {
        symbol.pins.iter().for_each(|pin| svg.ink(&pin.ink, false));
    }
    let labels = sheet.labels.iter().chain(sheet.boxes.iter().flat_map(|own| &own.pins));
    labels.for_each(|label| svg.ink(&label.ink, false));
    sheet.wires.iter().flat_map(|wire| &wire.paints).chain(&sheet.no_connects).for_each(|paint| svg.paint(paint));
    if with_spots {
        for spot in &sheet.spots {
            let (w, h) = if spot.upright { (spot.height, spot.width) } else { (spot.width, spot.height) };
            let _ = writeln!(
                svg.out,
                r##"<rect x="{}" y="{}" width="{w}" height="{h}" fill="#00a00030"/>"##,
                spot.x - w / 2.0,
                spot.y - h / 2.0
            );
        }
        for spot in sheet.symbols.iter().filter_map(|symbol| symbol.spot.as_ref()) {
            let (x, y) = (spot.x - spot.width / 2.0, spot.y - spot.height / 2.0);
            let _ = writeln!(
                svg.out,
                r##"<rect x="{x}" y="{y}" width="{}" height="{}" fill="#d0600040"/>"##,
                spot.width, spot.height
            );
        }
    }
    svg.out.push_str("</svg>\n");
    svg.out
}

fn sizes(schematic: &Schematic) -> String {
    let sum = |count: fn(&SheetDrawing) -> usize| schematic.sheets.iter().map(count).sum::<usize>();
    let json = serde_json::to_string(schematic).map_or(0, |json| json.len());
    format!(
        "{} sheets, {} symbols, {} pins, {} labels, {} nets, {} places for voltages, {} for currents, {} KB of JSON",
        schematic.sheets.len(),
        sum(|sheet| sheet.symbols.len()),
        sum(|sheet| sheet.symbols.iter().map(|symbol| symbol.pins.len()).sum()),
        sum(|sheet| sheet.labels.len()),
        schematic.nets.len(),
        sum(|sheet| sheet.spots.len()),
        sum(|sheet| sheet.symbols.iter().filter(|symbol| symbol.spot.is_some()).count()),
        json / 1000
    )
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [file, folder, options @ ..] = &arguments[..] else {
        return Err(
            "usage: sheet SCHEMATIC.kicad_sch FOLDER [dark] [spots] [frameless], or: sheet SCHEMATIC.kicad_sch time".into()
        );
    };
    let started = Instant::now();
    let schematic = kicad::draw_schematic(Path::new(file), None)?;
    let mut time = started.elapsed();
    for note in &schematic.notes {
        eprintln!("note: {note}");
    }
    if folder == "time" {
        for _ in 0..4 {
            let started = Instant::now();
            kicad::draw_schematic(Path::new(file), None)?;
            time = time.min(started.elapsed());
        }
        let mut nets = Duration::MAX;
        for _ in 0..4 {
            let started = Instant::now();
            kicad::Netlist::load(Path::new(file))?;
            nets = nets.min(started.elapsed());
        }
        println!("{time:.1?}, of which the nets {nets:.1?}: {}", sizes(&schematic));
        return Ok(());
    }
    let has = |word: &str| options.iter().any(|own| own == word);
    std::fs::create_dir_all(folder)?;
    std::fs::write(Path::new(folder).join("all.json"), serde_json::to_string(&schematic)?)?;
    for (index, sheet) in schematic.sheets.iter().enumerate() {
        std::fs::write(Path::new(folder).join(format!("{index}.svg")), svg(sheet, has("dark"), has("spots"), !has("frameless")))?;
    }
    println!("{time:.1?}: {}", sizes(&schematic));
    Ok(())
}
