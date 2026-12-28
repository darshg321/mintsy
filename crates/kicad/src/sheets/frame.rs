//! The paper, its border and its title block: the project's own `.kicad_wks`, or a plain one of ours with everything people look for.
use super::ink::{Letters, Painter, Shape, colour, point};
use super::looks::Kind;
use super::{Draft, Ink, MIL, Role, Text};
use crate::font;
use crate::geometry::Point;
use crate::sexpr::{self, Node};
use std::path::PathBuf;

/// Widths and heights in thousandths of an inch.
const PAPERS: [(&str, f64, f64); 15] = [
    ("A5", 8268.0, 5827.0),
    ("A4", 11693.0, 8268.0),
    ("A3", 16535.0, 11693.0),
    ("A2", 23386.0, 16535.0),
    ("A1", 33110.0, 23386.0),
    ("A0", 46811.0, 33110.0),
    ("A", 11000.0, 8500.0),
    ("B", 17000.0, 11000.0),
    ("C", 22000.0, 17000.0),
    ("D", 34000.0, 22000.0),
    ("E", 44000.0, 34000.0),
    ("GERBER", 32000.0, 32000.0),
    ("USLetter", 11000.0, 8500.0),
    ("USLegal", 14000.0, 8500.0),
    ("USLedger", 17000.0, 11000.0),
];
/// More than fit on any paper.
const MOST: usize = 200;

/// Zones of 50 mm at the border, and at the lower right what the sheet is.
const PLAIN: &str = r#"(kicad_wks
(setup (textsize 1.5 1.5) (linewidth 0.15) (textlinewidth 0.15) (left_margin 10) (right_margin 10) (top_margin 10) (bottom_margin 10))
(rect (start 0 0 ltcorner) (end 0 0) (repeat 2) (incrx 2) (incry 2))
(line (start 50 2 ltcorner) (end 50 0 ltcorner) (repeat 30) (incrx 50))
(line (start 50 2 lbcorner) (end 50 0 lbcorner) (repeat 30) (incrx 50))
(line (start 0 50 ltcorner) (end 2 50 ltcorner) (repeat 30) (incry 50))
(line (start 0 50 rtcorner) (end 2 50 rtcorner) (repeat 30) (incry 50))
(tbtext "1" (pos 25 1 ltcorner) (font (size 1.3 1.3)) (justify center) (repeat 100) (incrx 50))
(tbtext "1" (pos 25 1 lbcorner) (font (size 1.3 1.3)) (justify center) (repeat 100) (incrx 50))
(tbtext "A" (pos 1 25 ltcorner) (font (size 1.3 1.3)) (justify center) (repeat 100) (incry 50))
(tbtext "A" (pos 1 25 rtcorner) (font (size 1.3 1.3)) (justify center) (repeat 100) (incry 50))
(rect (start 110 34) (end 2 2))
(line (start 110 6) (end 2 6))
(line (start 110 11) (end 2 11))
(line (start 110 18.5) (end 2 18.5))
(line (start 30 11) (end 30 2))
(line (start 86 11) (end 86 6))
(tbtext "${TITLE}" (pos 109 14.7) (font (size 2 2) bold))
(tbtext "Date: ${ISSUE_DATE}" (pos 85 8.5))
(tbtext "Rev: ${REVISION}" (pos 29 8.5) (font bold))
(tbtext "Size: ${PAPER}" (pos 109 8.5))
(tbtext "Sheet: ${SHEETPATH}  (${FILENAME})" (pos 109 4) (maxlen 78))
(tbtext "Page: ${#}/${##}" (pos 29 4))
(tbtext "${COMPANY}" (pos 109 21) (font bold))
(tbtext "${COMMENT1}" (pos 109 24))
(tbtext "${COMMENT2}" (pos 109 26.7))
(tbtext "${COMMENT3}" (pos 109 29.4))
(tbtext "${COMMENT4}" (pos 109 32.1)))"#;

/// Width and height of the paper.
pub fn size(root: Node) -> (f64, f64) {
    let paper = root.child("paper").or_else(|| root.child("page"));
    let name = paper.and_then(|paper| paper.arg(0)).unwrap_or("A4");
    let own = paper.and_then(|paper| Some((paper.number(1)?, paper.number(2)?)));
    if let Some((width, height)) = own.filter(|(width, height)| (10.0..1e4).contains(width) && (10.0..1e4).contains(height)) {
        return (width, height);
    }
    let known = PAPERS.iter().find(|(own, ..)| *own == name).unwrap_or(&PAPERS[1]);
    let (width, height) = (known.1 * MIL, known.2 * MIL);
    if paper.is_some_and(|paper| paper.args().any(|word| word.is_keyword("portrait"))) {
        (height, width)
    } else {
        (width, height)
    }
}

/// Counts up a zone: "A" -> "C", "1" -> "3".
fn counted(text: &str, by: usize) -> String {
    if let Ok(number) = text.parse::<usize>() {
        return (number + by).to_string();
    }
    let mut letters = text.chars();
    match (letters.next().and_then(|letter| char::from_u32(letter as u32 + by as u32)), letters.next()) {
        (Some(letter), None) if letter.is_ascii_alphabetic() => letter.to_string(),
        _ => text.to_owned(),
    }
}

/// The space inside the margins.
struct Room {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Room {
    /// Places count from the corner they name, inwards. The usual one is at the lower right.
    fn place(&self, node: Node, step: (f64, f64)) -> Option<Point> {
        let (x, y) = (node.number(0)? + step.0, node.number(1)? + step.1);
        let corner = node.args().nth(2).and_then(Node::as_atom).unwrap_or("rbcorner");
        let is_left = matches!(corner, "ltcorner" | "lbcorner");
        let is_top = matches!(corner, "ltcorner" | "rtcorner");
        Some(Point::new(
            if is_left { self.left + x } else { self.right - x },
            if is_top { self.top + y } else { self.bottom - y },
        ))
    }

    fn has(&self, p: Point) -> bool {
        let slack = 0.01;
        (self.left - slack..=self.right + slack).contains(&p.x) && (self.top - slack..=self.bottom + slack).contains(&p.y)
    }
}

impl Draft<'_> {
    pub(super) fn frame(&self, width: f64, height: f64, notes: &mut Vec<String>) -> Ink {
        let own = self.own_frame().and_then(|path| match host::fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(why) => {
                let note = format!("the drawing sheet {} cannot be read ({why}); a plain one takes its place", path.display());
                if !notes.contains(&note) {
                    notes.push(note);
                }
                None
            }
        });
        let own =
            own.as_deref().and_then(|text| sexpr::parse(text).ok()).and_then(|tree| self.draw_frame(tree.root(), width, height));
        let plain = || sexpr::parse(PLAIN).ok().and_then(|tree| self.draw_frame(tree.root(), width, height));
        own.or_else(plain).unwrap_or_default()
    }

    /// The file with the frame that the project names, if it is one that could be here.
    fn own_frame(&self) -> Option<PathBuf> {
        let design = &self.connected.design;
        let name = design.project.schematic["page_layout_descr_file"].as_str().filter(|name| !name.is_empty())?;
        let folder = design.files.first()?.path.parent()?;
        let name = name.replace("${KIPRJMOD}", ".").replace('\\', "/");
        Some(folder.join(name))
    }

    fn frame_text(&self, text: &str) -> String {
        // the first files had letters for them
        const LETTERS: [(&str, &str); 15] = [
            ("%K", ""),
            ("%Z", "${PAPER}"),
            ("%Y", "${COMPANY}"),
            ("%D", "${ISSUE_DATE}"),
            ("%R", "${REVISION}"),
            ("%S", "${#}"),
            ("%N", "${##}"),
            ("%C0", "${COMMENT1}"),
            ("%C1", "${COMMENT2}"),
            ("%C2", "${COMMENT3}"),
            ("%C3", "${COMMENT4}"),
            ("%F", "${FILENAME}"),
            ("%P", "${SHEETPATH}"),
            ("%T", "${TITLE}"),
            ("%L", ""),
        ];
        let mut text = LETTERS.iter().fold(text.to_owned(), |text, (old, new)| text.replace(old, new));
        let paper = self.root.child("paper").and_then(|paper| paper.arg(0)).unwrap_or("A4");
        let design = &self.connected.design;
        let file = design.files[design.sheets[self.sheet].page].path.file_name().unwrap_or_default().to_string_lossy();
        for (name, value) in [("${PAPER}", paper), ("${FILENAME}", &*file), ("${KICAD_VERSION}", ""), ("${LAYER}", "")] {
            text = text.replace(name, value);
        }
        self.shown(&text)
    }

    fn draw_frame(&self, root: Node, width: f64, height: f64) -> Option<Ink> {
        if !matches!(root.name(), "kicad_wks" | "page_layout" | "drawing_sheet") {
            return None;
        }
        let setup = root.child("setup");
        let of_setup = |name: &str, default: f64| {
            setup
                .and_then(|setup| setup.child(name))
                .and_then(|value| value.number(0))
                .filter(|value| *value >= 0.0)
                .unwrap_or(default)
        };
        let room = Room {
            left: of_setup("left_margin", 10.0),
            top: of_setup("top_margin", 10.0),
            right: width - of_setup("right_margin", 10.0),
            bottom: height - of_setup("bottom_margin", 10.0),
        };
        let is_first = self.connected.design.sheets[self.sheet].parent.is_none();
        let mut painter = Painter::new(self.looks);
        let mut texts = Vec::new();
        for node in root.args().filter(|node| node.is_list()) {
            match node.text("option") {
                Some("page1only") if !is_first => continue,
                Some("notonpage1") if is_first => continue,
                _ => {}
            }
            let number = |name: &str| node.child(name).and_then(|value| value.number(0));
            let count = number("repeat").map_or(1, |count| (count.max(1.0) as usize).min(MOST));
            let by = (number("incrx").unwrap_or(0.0), number("incry").unwrap_or(0.0));
            let line = number("linewidth").filter(|width| *width > 0.0).unwrap_or_else(|| of_setup("linewidth", 0.15));
            for index in 0..count {
                let step = (by.0 * index as f64, by.1 * index as f64);
                let at = |name: &str| node.child(name).and_then(|place| room.place(place, step));
                match node.name() {
                    "line" | "rect" => {
                        let (Some(from), Some(to)) = (at("start"), at("end")) else { break };
                        if !room.has(from) || !room.has(to) {
                            break;
                        }
                        let shape =
                            if node.name() == "rect" { Shape::rectangle(from, to, 0.0) } else { Shape::Line(vec![from, to]) };
                        painter.stroke(Role::Frame, None, line, Kind::Solid, &shape);
                    }
                    "tbtext" => {
                        let Some(place) = at("pos").filter(|place| room.has(*place)) else { break };
                        let label = node.arg(0).unwrap_or_default();
                        let step = index * number("incrlabel").map_or(1, |by| by as usize);
                        let text = if index > 0 { counted(label, step) } else { self.frame_text(label) };
                        texts.extend(frame_text(node, text, place, of_setup("textsize", 1.5), of_setup("textlinewidth", 0.15)));
                    }
                    "polygon" => {
                        let Some(place) = at("pos") else { break };
                        for points in node.children("pts") {
                            let corners: Vec<Point> = points.children("xy").filter_map(point).map(|p| p.offset(place)).collect();
                            painter.area(Role::Frame, None, &Shape::Loop(corners));
                        }
                    }
                    _ => break,
                }
            }
        }
        Some(Ink { paints: painter.finish(), texts })
    }
}

fn frame_text(node: Node, text: String, at: Point, usual: f64, pen: f64) -> Option<Text> {
    if text.trim().is_empty() {
        return None;
    }
    let font = node.child("font");
    let size = |index| font.and_then(|font| font.child("size")).and_then(|size| size.number(index)).filter(|size| *size > 0.0);
    let is = |name: &str| font.is_some_and(|font| font.flag(name) == Some(true));
    let mut letters = Letters::of(node);
    let words: Vec<&str> = node.children("justify").flat_map(Node::args).filter_map(Node::as_atom).collect();
    let has = |word: &str| words.contains(&word);
    letters.side = [if has("right") { 1 } else { i8::from(has("center")) - 1 }, i8::from(has("bottom")) - i8::from(has("top"))];
    (letters.wide, letters.high) = (size(0).unwrap_or(usual), size(1).unwrap_or(usual));
    (letters.bold, letters.italic) = (is("bold"), is("italic"));
    letters.colour = font.and_then(|font| font.child("color")).and_then(colour);
    // narrower letters rather than a text that leaves its place
    let most = node.child("maxlen").and_then(|most| most.number(0)).filter(|most| *most > 0.0);
    let width = font::width(&text) * letters.wide;
    if let Some(most) = most.filter(|most| width > *most) {
        letters.wide *= most / width;
    }
    let upright =
        node.child("rotate").and_then(|turn| turn.number(0)).is_some_and(|turn| matches!(turn.rem_euclid(180.0) as i32, 45..135));
    let mut text = letters.text(Role::Frame, text, at, upright, pen);
    text.shorten();
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn papers_have_their_sizes() {
        let of = |text: &str| {
            let (width, height) = size(sexpr::parse(text).unwrap().root());
            (width.round(), height.round())
        };
        assert_eq!(of("(kicad_sch (paper \"A4\"))"), (297.0, 210.0));
        assert_eq!(of("(kicad_sch (paper \"A4\" portrait))"), (210.0, 297.0));
        assert_eq!(of("(kicad_sch (paper \"User\" 300 100.4))"), (300.0, 100.0));
        assert_eq!(of("(kicad_sch (paper \"User\" 0 -4))"), (297.0, 210.0), "a damaged one");
        assert_eq!(of("(kicad_sch)"), (297.0, 210.0));
    }

    #[test]
    fn zones_count() {
        assert_eq!((counted("1", 9).as_str(), counted("A", 2).as_str(), counted("Zone", 2).as_str()), ("10", "C", "Zone"));
    }
}
