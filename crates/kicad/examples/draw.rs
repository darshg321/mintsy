//! Development tool: one side of a board as an SVG file, to be looked at or compared with a plot of `KiCad`.
//!
//! `cargo run -p kicad --example draw -- BOARD.kicad_pcb front|back [copper|silk|holes] > board.svg`
use std::path::Path;
use std::time::Instant;

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [file, side, only @ ..] = &arguments[..] else {
        eprintln!("usage: draw BOARD.kicad_pcb front|back [copper|silk|holes]");
        std::process::exit(2);
    };
    let started = Instant::now();
    let board = match kicad::draw(Path::new(file)) {
        Ok(board) => board,
        Err(why) => {
            eprintln!("{why:#}");
            std::process::exit(1);
        }
    };
    let time = started.elapsed();
    let size = serde_json::to_string(&board).map_or(0, |json| json.len());
    eprintln!("{} parts, {} KB of JSON, read and drawn in {time:.1?}", board.parts.len(), size / 1000);
    let is_front = side == "front";
    let own = if is_front { &board.front } else { &board.back };
    let is_shown = |what: &str| only.is_empty() || only[0] == what;
    println!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {} {}" fill="black" stroke-linecap="round" stroke-linejoin="round">"#,
        board.width, board.height
    );
    println!(r#"<rect width="100%" height="100%" fill="white"/>"#);
    let fill = |d: &str| println!(r#"<path d="{d}"/>"#);
    let lines = |lines: &[(f64, String)]| {
        for (width, d) in lines {
            println!(r#"<path d="{d}" fill="none" stroke="black" stroke-width="{width}"/>"#);
        }
    };
    if is_shown("copper") {
        for net in &own.copper {
            fill(&net.zones);
            lines(&net.tracks);
        }
        let pads = board.parts.iter().flat_map(|part| &part.pads);
        pads.filter(|pad| if is_front { pad.front } else { pad.back }).for_each(|pad| fill(&pad.d));
        println!(r#"<path d="{}" fill="white"/>"#, board.holes);
    }
    if is_shown("silk") {
        fill(&own.silk_areas);
        lines(&own.silk);
    }
    if !only.is_empty() && is_shown("holes") {
        fill(&board.holes);
    }
    println!("</svg>");
}
