//! What is written and drawn on a sheet besides the circuit: texts, boxes, tables, lines, pictures.
use super::ink::{self, Letters, Painter, Shape, Stroke, Turn};
use super::looks::Kind;
use super::{Draft, MIL, PEN, Picture, Role, SheetDrawing, Text, around, is_upright, joined};
use crate::geometry::Point;
use crate::sexpr::Node;

impl Draft<'_> {
    /// Drawings without a meaning, and the crosses of pins that are left open.
    pub(super) fn draw_notes(&self, sheet: &mut SheetDrawing, notes: &mut Vec<String>) {
        /// Half the size of a cross.
        const CROSS: f64 = 24.0 * MIL;
        let mut painter = Painter::new(self.looks);
        let mut crosses = Painter::new(self.looks);
        let design = &self.connected.design;
        // lines of notes were dashed unless somebody said otherwise
        let is_old = design.pages[design.sheets[self.sheet].page].version <= 20_211_123;
        for node in self.root.args().filter(|node| node.is_list()) {
            match node.name() {
                "polyline" | "rectangle" | "arc" | "circle" | "bezier" | "rule_area" => {
                    let Some(shape) = Shape::of(node, &Turn::PAGE, false) else { continue };
                    if node.name() == "rule_area" {
                        painter.shape(node.child("polyline").unwrap_or(node), &shape, Role::Area, Role::Ground);
                    } else {
                        painter.shape_with(node, &shape, Role::Note, Role::Ground, if is_old { Kind::Long } else { Kind::Solid });
                    }
                }
                "text" => sheet.notes.texts.extend(self.note(node)),
                "text_box" => sheet.notes.texts.extend(self.text_box(node, &mut painter)),
                "table" => self.table(node, &mut painter, &mut sheet.notes.texts),
                "image" => {
                    match Picture::of(node, self.connected.design.pages[self.connected.design.sheets[self.sheet].page].version) {
                        Ok(picture) => sheet.pictures.push(picture),
                        Err(why) => notes.push(format!("sheet {}: a picture is left out: {why:#}", sheet.path)),
                    }
                }
                "no_connect" => {
                    let Some(at) = node.child("at").and_then(ink::point) else { continue };
                    for way in [1.0, -1.0] {
                        let ends = [-CROSS, CROSS].map(|x| at.offset(Point::new(x, x * way)));
                        crosses.line(Role::NoConnect, None, PEN, &ends);
                    }
                }
                _ => {}
            }
        }
        sheet.notes.paints = painter.finish();
        sheet.no_connects = crosses.finish();
    }

    fn note(&self, node: Node) -> Option<Text> {
        let letters = Letters::of(node);
        let mut text = self.shown(node.arg(0)?);
        if text.ends_with('\n') {
            text.pop(); // no line begins there
        }
        let at = node.child("at").and_then(ink::point)?;
        let upright = is_upright(node);
        // texts stand a little higher than their place, as they always have
        let mut text = letters.text(Role::Note, text, at.offset(Point::new(0.0, -0.25)), upright, PEN);
        text.shorten();
        (!letters.hidden && !text.text.is_empty()).then_some(text)
    }

    /// A text with a frame, or a cell of a table.
    fn text_box(&self, node: Node, painter: &mut Painter) -> Option<Text> {
        let (at, size) = (node.child("at").and_then(ink::point)?, node.child("size").and_then(ink::point)?);
        let shape = Shape::rectangle(at, at.offset(size), 0.0);
        if node.name() == "table_cell" {
            match ink::Fill::of(node) {
                ink::Fill::Own(colour) => painter.area(Role::Ground, Some(colour), &shape),
                ink::Fill::Ground => painter.area(Role::Ground, None, &shape),
                _ => {}
            }
        } else {
            painter.shape(node, &shape, Role::Note, Role::Ground);
        }
        let letters = Letters::of(node);
        let shown = self.shown(node.arg(0)?);
        self.text_in(node, Role::Note, &shown, (at, at.offset(size)), letters, is_upright(node))
    }

    /// A text in a box, with lines as long as fit.
    pub(super) fn text_in(
        &self,
        node: Node,
        role: Role,
        shown: &str,
        (from, to): (Point, Point),
        letters: Letters,
        upright: bool,
    ) -> Option<Text> {
        let whole = around([from, to])?;
        let stroke = Stroke::of(node).width.unwrap_or(self.looks.line).max(0.0);
        let margins = node.child("margins");
        let margin = |index| margins.and_then(|margins| margins.number(index)).unwrap_or(stroke / 2.0 + letters.high * 0.75);
        let inner = [whole[0] + margin(0), whole[1] + margin(1), whole[2] - margin(2), whole[3] - margin(3)];
        let room = if upright { inner[3] - inner[1] } else { inner[2] - inner[0] };
        let text = ink::wrapped(shown, room, |line| letters.width(line));
        // in the middle the margins do not count
        let place = |side: i8, axis: usize| match side {
            ..0 => inner[axis],
            0 => f64::midpoint(whole[axis], whole[axis + 2]),
            1.. => inner[axis + 2],
        };
        let at = if upright {
            Point::new(place(letters.side[1], 0), place(-letters.side[0], 1))
        } else {
            Point::new(place(letters.side[0], 0), place(letters.side[1], 1))
        };
        let mut text = letters.text(role, text, at, upright, PEN);
        text.shorten();
        (!text.text.is_empty()).then_some(text)
    }

    fn table(&self, node: Node, painter: &mut Painter, texts: &mut Vec<Text>) {
        let cells: Vec<Node> = node.children("cells").flat_map(|cells| cells.children("table_cell")).collect();
        let columns = node.child("column_count").and_then(|count| count.number(0)).map_or(1, |count| (count as usize).max(1));
        let rows = cells.len().div_ceil(columns);
        let flag = |group: &str, name: &str| node.child(group).and_then(|group| group.flag(name)) == Some(true);
        let stroke = |group: &str| node.child(group).map_or_default(Stroke::of);
        let (border, inner) = (stroke("border"), stroke("separators"));
        let mut line = |stroke: Stroke, from: Point, to: Point| {
            let width = stroke.width.unwrap_or(self.looks.line);
            painter.stroke(Role::Note, stroke.colour, width, stroke.dash.unwrap_or_default(), &Shape::Line(vec![from, to]));
        };
        let mut whole: Option<[f64; 4]> = None;
        for (index, cell) in cells.iter().enumerate() {
            let (row, column) = (index / columns, index % columns);
            let (Some(at), Some(size)) = (cell.child("at").and_then(ink::point), cell.child("size").and_then(ink::point)) else {
                continue;
            };
            let span = |index| cell.child("span").and_then(|span| span.number(index)).map_or(1, |span| span as usize);
            if span(0) == 0 || span(1) == 0 {
                continue; // under a larger one
            }
            let [left, top, right, bottom] = [at.x, at.y, at.x + size.x, at.y + size.y];
            whole = Some(whole.map_or([left, top, right, bottom], |whole| joined(whole, [left, top, right, bottom])));
            let is_header = row == 0 && flag("border", "header");
            if column + span(0) < columns && (is_header || flag("separators", "cols")) {
                line(if is_header { border } else { inner }, Point::new(right, top), Point::new(right, bottom));
            }
            if row + span(1) < rows && (is_header || flag("separators", "rows")) {
                line(if is_header { border } else { inner }, Point::new(left, bottom), Point::new(right, bottom));
            }
        }
        if let Some([left, top, right, bottom]) = whole.filter(|_| flag("border", "external")) {
            let corners =
                [(left, top), (right, top), (right, bottom), (left, bottom), (left, top)].map(|(x, y)| Point::new(x, y));
            for side in corners.windows(2) {
                line(border, side[0], side[1]);
            }
        }
        for cell in cells {
            texts.extend(self.text_box(cell, painter));
        }
    }
}
