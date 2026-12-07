//! Boards: a canvas of notes beside the scripts — frames, shapes, brush
//! strokes and text; tables sketched as entities with their fields;
//! notebooks from the tabs and the databases' tables, views and routines
//! put on it to write notes by; arrows linking them (a field to a field).
//! Each board is a JSON file of its own in the data folder.

use std::collections::HashMap;
use std::path::PathBuf;

use egui::{Pos2, Rect, Vec2};
use serde::{Deserialize, Serialize};

use crate::config::Rgb;
use crate::db::{Constraint, ObjKind, Relation};
use crate::sql::Dialect;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Board {
    pub id: String,
    pub name: String,
    pub items: Vec<Item>,
    pub links: Vec<Link>,
    /// The world point at the canvas' top-left corner, and the zoom.
    pub pan: [f32; 2],
    pub zoom: f32,
    /// The next item's or link's id.
    pub next: u64,
    pub backdrop: Backdrop,
    /// Items stand on an invisible grid (`GRID` apart), their sizes its
    /// multiples.
    pub snap: bool,
    /// Links drawn by themselves between tables: their foreign keys; by
    /// their fields' names (a key `subs_id`, a field `main_subs_id`).
    pub fk_links: bool,
    pub name_links: bool,
    /// Those of them hidden one by one (`AutoLink::key`).
    pub hidden_auto: Vec<String>,
    /// Colours chosen for keys' links (by `AutoLink::key_name`); the rest
    /// get one by their name.
    pub key_colors: std::collections::BTreeMap<String, Rgb>,
    /// Where each item is in `items` (by id): a board of thousands looks
    /// them up many times a frame.
    #[serde(skip)]
    index: Index,
}

/// Items' places by id, made again whenever found wrong (they moved in
/// the list, came or went). Not part of what a board is: equal always,
/// not copied.
#[derive(Default, Debug)]
struct Index(std::sync::Mutex<HashMap<u64, usize>>);

impl Clone for Index {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for Index {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Default for Board {
    fn default() -> Self {
        Self { id: crate::db::new_id(), name: String::new(), items: Vec::new(), links: Vec::new(), pan: [0.0, 0.0], zoom: 1.0, next: 1, backdrop: Backdrop::Dots, snap: false, fk_links: true, name_links: true, hidden_auto: Vec::new(), key_colors: Default::default(), index: Index::default() }
    }
}

/// The grid's step (as the board's dots).
pub const GRID: f32 = 24.0;

/// To the nearest grid line.
pub fn snap(v: f32) -> f32 {
    (v / GRID).round() * GRID
}

/// Up to a whole number of grid steps (one at least).
pub fn snap_up(v: f32) -> f32 {
    ((v - 0.01) / GRID).ceil().max(1.0) * GRID
}

/// A table's fields as shown: some hidden under its tail.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fold {
    /// Fields not shown on the card (by name): under its tail.
    pub hidden: Vec<String>,
    /// The tail open: those shown too, dimmed.
    pub open: bool,
    /// No links by fields' names to or from it.
    pub no_auto: bool,
    /// Fields whose links aren't drawn (turned off by their key's dot).
    pub no_links: Vec<String>,
}

impl Fold {
    pub fn is_plain(&self) -> bool {
        *self == Fold::default()
    }
}

/// A row of a table's card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Field(usize),
    /// "N more fields": the hidden ones' row (how many).
    Tail(usize),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: u64,
    /// x, y, w, h in the board's units.
    pub rect: [f32; 4],
    pub color: Rgb,
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Fold::is_plain")]
    pub fold: Fold,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shape {
    #[default]
    Rect,
    Ellipse,
    Diamond,
    /// A flowchart's start or end.
    Pill,
    /// A flowchart's input or output.
    Parallelogram,
    /// A database.
    Cylinder,
    /// A preparation step.
    Hexagon,
    /// A sticky note.
    Note,
}

impl Shape {
    pub const ALL: [Shape; 8] = [Shape::Rect, Shape::Ellipse, Shape::Diamond, Shape::Pill, Shape::Parallelogram, Shape::Cylinder, Shape::Hexagon, Shape::Note];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dash {
    #[default]
    Solid,
    Dashed,
    Dotted,
}

/// How a link or a line is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LineStyle {
    pub dash: Dash,
    /// Arrowheads at its start, at its end.
    pub start: bool,
    pub end: bool,
    pub width: f32,
}

impl Default for LineStyle {
    fn default() -> Self {
        Self { dash: Dash::Solid, start: false, end: true, width: 1.6 }
    }
}

/// A zone's (a background's) look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pattern {
    #[default]
    Plain,
    Dots,
    Grid,
    Stripes,
}

/// The board's own background.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Backdrop {
    #[default]
    Dots,
    Grid,
    Lines,
    Plain,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    /// A frame (a rectangle, an ellipse, a diamond…) with text inside.
    Frame { shape: Shape, text: String, fill: bool },
    Text { text: String, size: f32 },
    /// A brush stroke: points in the board's units.
    Stroke { points: Vec<[f32; 2]>, width: f32 },
    /// A line on its own (not between items): its two ends.
    Line { a: [f32; 2], b: [f32; 2], style: LineStyle, label: String },
    /// A background zone with a title, under the rest.
    Zone { title: String, pattern: Pattern },
    /// A table sketched by hand: its name, fields, a note.
    Entity { name: String, fields: Vec<Field>, note: String },
    /// A tab's script or notebook (or one cell of it) as it was when put
    /// here (or last refreshed): its statements drawn as tables and
    /// schemes.
    Notebook { snap: Snap, note: String },
    /// A workspace: a frame round its tabs' frames.
    Workspace { ws: String, name: String, tabs: Vec<Snap>, note: String },
    /// A database's table, view, function, procedure…: its columns (or
    /// parameters) as last seen, and a note.
    Object {
        conn: String,
        path: Vec<String>,
        obj: ObjKind,
        name: String,
        cols: Vec<(String, String)>,
        note: String,
        /// Its primary key and foreign keys, as the database says.
        #[serde(default)]
        keys: Vec<Constraint>,
        /// Those were looked for (none found: it has none).
        #[serde(default)]
        keys_seen: bool,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Field {
    pub name: String,
    pub ty: String,
    pub key: bool,
    pub note: String,
}

/// A tab's statements as last taken.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Snap {
    pub tab: String,
    pub title: String,
    /// Just one cell of a notebook: its number.
    pub cell: Option<usize>,
    pub parts: Vec<Part>,
}

/// A statement (or a markdown cell) and how it's drawn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    /// The notebook's cell it's in.
    pub cell: usize,
    pub sql: String,
    pub what: What,
    /// A block of code shown by its first line only.
    #[serde(default)]
    pub compact: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum What {
    /// A query: a table of the columns it gives.
    Query { title: String, cols: Vec<(String, String)> },
    /// Rows put into a table (INSERT, CREATE TABLE … AS): where from (a
    /// query's columns, or VALUES' rows), into which, its columns.
    Insert { verb: String, target: String, cols: Vec<(String, String)>, source: Option<(String, Vec<(String, String)>)>, values: usize },
    /// A table changed (UPDATE, DELETE, MERGE, CREATE TABLE, DROP…).
    Change { verb: String, target: String, cols: Vec<(String, String)> },
    /// A block (DECLARE / BEGIN, a function's or procedure's code): all of it.
    Code { title: String },
    /// A markdown cell.
    Note,
    Other { title: String },
}

/// An arrow from one item to another (from a field's row to a field's
/// row, for entities and tables).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub id: u64,
    pub from: u64,
    pub to: u64,
    #[serde(default)]
    pub from_field: Option<usize>,
    #[serde(default)]
    pub to_field: Option<usize>,
    #[serde(default)]
    pub label: String,
    pub color: Rgb,
    #[serde(default)]
    pub style: LineStyle,
    /// Where in the items its ends are (a workspace's tab, a statement, a
    /// table in a statement's scheme); the fields are that place's rows.
    #[serde(default)]
    pub from_at: At,
    #[serde(default)]
    pub to_at: At,
}

/// A place inside an item: a workspace's tab (its frame), a statement in
/// it (or in a notebook), one of the tables of a statement's scheme
/// (0: where from, 1: into which). All none: the item itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct At {
    pub tab: Option<usize>,
    pub part: Option<usize>,
    pub table: Option<u8>,
}

/// A place a link can end at: where it is, its rows' middles (board units).
#[derive(Clone, Debug)]
pub struct Anchor {
    pub at: At,
    pub rect: Rect,
    pub rows: Vec<f32>,
}

/// Rows' middles of a table drawn in `r` with `n` rows.
fn rows_in(r: Rect, n: usize) -> Vec<f32> {
    (0..n.min(MAX_ROWS)).map(|i| r.top() + HEAD_H + ROW_H * (i as f32 + 0.5)).collect()
}

/// The tables of a statement's scheme drawn in `r` (board units): which
/// (0: where from, 1: into which), where, how many rows.
pub fn part_tables(part: &Part, r: Rect) -> Vec<(u8, Rect, usize)> {
    let top = r.top() + SUB_HEAD + PAD;
    match &part.what {
        What::Insert { cols, source, .. } => {
            let (from_h, from_n) = source.as_ref().map_or((HEAD_H + ROW_H + 6.0, 1), |(_, c)| (table_h(c.len()), c.len()));
            let from = Rect::from_min_size(Pos2::new(r.left() + PAD, top), Vec2::new(PART_W, from_h));
            let into = Rect::from_min_size(Pos2::new(from.right() + ARROW_W, top), Vec2::new(PART_W, table_h(cols.len())));
            vec![(0, from, from_n), (1, into, cols.len())]
        }
        What::Change { cols, .. } => {
            let bx = Rect::from_min_size(Pos2::new(r.left() + PAD, top), Vec2::new(PART_W * 0.6, 56.0));
            let into = Rect::from_min_size(Pos2::new(bx.right() + ARROW_W, top), Vec2::new(PART_W, table_h(cols.len())));
            vec![(0, bx, 0), (1, into, cols.len())]
        }
        _ => Vec::new(),
    }
}

/// Heights of an item's parts (board units).
pub const HEAD_H: f32 = 28.0;
pub const ROW_H: f32 = 20.0;
pub const NOTE_LINE_H: f32 = 17.0;
/// A statement's table; the room round and between what a frame holds.
pub const PART_W: f32 = 210.0;
pub const PAD: f32 = 12.0;
pub const GAP: f32 = 18.0;
/// A line of code; a character's width (at 11 units).
pub const CODE_LINE_H: f32 = 15.0;
pub const CODE_CHAR_W: f32 = 6.7;
/// A scheme's arrow (INSERT, UPDATE…) between its boxes.
pub const ARROW_W: f32 = 84.0;
/// A tab's frame in a workspace: its title's strip.
pub const SUB_HEAD: f32 = 24.0;
/// Most rows a statement's table shows (the rest: "… N more").
pub const MAX_ROWS: usize = 24;

/// A table's height for `n` rows (one at least).
pub fn table_h(n: usize) -> f32 {
    HEAD_H + ROW_H * n.clamp(1, MAX_ROWS + 1) as f32 + 6.0
}

impl Part {
    /// Its size on the board.
    pub fn size(&self) -> Vec2 {
        let lines = self.sql.lines().count().max(1);
        match &self.what {
            What::Query { cols, .. } => Vec2::new(PART_W, table_h(cols.len())),
            What::Insert { cols, source, .. } => {
                let from = source.as_ref().map_or(HEAD_H + ROW_H + 6.0, |(_, c)| table_h(c.len()));
                Vec2::new(PAD * 2.0 + PART_W * 2.0 + ARROW_W, SUB_HEAD + PAD + from.max(table_h(cols.len())) + PAD)
            }
            What::Change { cols, .. } => Vec2::new(PAD * 2.0 + PART_W * 0.6 + ARROW_W + PART_W, SUB_HEAD + PAD + table_h(cols.len()).max(56.0) + PAD),
            What::Code { .. } => {
                let widest = self.sql.lines().map(|l| l.chars().count()).max().unwrap_or(10) as f32;
                let w = (widest * CODE_CHAR_W + 24.0).clamp(260.0, 680.0);
                let n = if self.compact { 2 } else { lines };
                Vec2::new(w, HEAD_H + 10.0 + CODE_LINE_H * n as f32)
            }
            What::Note => {
                let n: usize = self.sql.lines().map(|l| 1 + l.chars().count() / 40).sum::<usize>().max(1);
                Vec2::new(280.0, 12.0 + NOTE_LINE_H * n as f32)
            }
            What::Other { .. } => Vec2::new(280.0, HEAD_H + 10.0 + CODE_LINE_H * lines.min(4) as f32),
        }
    }
}

/// Boxes of these sizes laid left to right, a new row when `width` is
/// filled: their places (from 0, 0) and the height they take.
pub fn flow(sizes: &[Vec2], width: f32) -> (Vec<Pos2>, f32) {
    let mut out = Vec::with_capacity(sizes.len());
    let (mut x, mut y, mut row_h) = (0.0f32, 0.0f32, 0.0f32);
    for s in sizes {
        if x > 0.0 && x + s.x > width {
            x = 0.0;
            y += row_h + GAP;
            row_h = 0.0;
        }
        out.push(Pos2::new(x, y));
        x += s.x + GAP;
        row_h = row_h.max(s.y);
    }
    (out, y + row_h)
}

/// The width to lay boxes of these sizes in so that they come out about
/// square (a bit wider than tall), not a long ribbon nor a tall column.
pub fn squarish(sizes: &[Vec2]) -> f32 {
    let widest = sizes.iter().map(|s| s.x).fold(PART_W, f32::max);
    // Each count of boxes in the first row gives a width to try.
    let mut tries = vec![widest];
    let mut x = 0.0;
    for s in sizes {
        x += s.x;
        tries.push(x.max(widest));
        x += GAP;
    }
    let mut best = (f32::INFINITY, widest);
    for w in tries {
        let (pos, h) = flow(sizes, w);
        let used = pos.iter().zip(sizes).map(|(p, s)| p.x + s.x).fold(0.0, f32::max).max(1.0);
        let score = ((used / h.max(1.0)) / 1.4).ln().abs();
        if score < best.0 - 1e-3 {
            best = (score, used);
        }
    }
    best.1
}

/// A markdown note's height when `w` wide.
pub fn note_h(text: &str, w: f32) -> f32 {
    let per_line = ((w - 16.0) / 6.6).max(8.0) as usize;
    let n: usize = text.lines().map(|l| 1 + l.chars().count().saturating_sub(1) / per_line).sum::<usize>().max(1);
    10.0 + NOTE_LINE_H * n as f32
}

/// Parts laid in `width`: a markdown note across the top of what follows
/// it (a header with its description), the statements under it side by
/// side; a section each, one under another. Their rects (from 0, 0) and
/// the height they take.
pub fn lay_parts(parts: &[Part], width: f32) -> (Vec<Rect>, f32) {
    let mut out = vec![Rect::NOTHING; parts.len()];
    let mut y = 0.0;
    let mut k = 0;
    while k < parts.len() {
        if y > 0.0 {
            y += GAP;
        }
        if matches!(parts[k].what, What::Note) {
            let h = note_h(&parts[k].sql, width);
            out[k] = Rect::from_min_size(Pos2::new(0.0, y), Vec2::new(width, h));
            y += h;
            k += 1;
        }
        let from = k;
        while k < parts.len() && !matches!(parts[k].what, What::Note) {
            k += 1;
        }
        if k > from {
            if from > 0 && matches!(parts[from - 1].what, What::Note) {
                y += GAP / 2.0;
            }
            let sizes: Vec<Vec2> = parts[from..k].iter().map(Part::size).collect();
            let (pos, h) = flow(&sizes, width);
            for (j, (p, s)) in pos.iter().zip(&sizes).enumerate() {
                out[from + j] = Rect::from_min_size(Pos2::new(p.x, y + p.y), *s);
            }
            y += h;
        }
    }
    (out, y)
}

/// How wide a frame round these parts likes to be (inside): about square
/// as laid out (notes on top of their sections).
pub fn parts_width(parts: &[Part]) -> f32 {
    let code: Vec<&Part> = parts.iter().filter(|p| !matches!(p.what, What::Note)).collect();
    let widest = code.iter().map(|p| p.size().x).fold(if code.len() < parts.len() { 320.0 } else { PART_W }, f32::max);
    // Widths to try: each section's first row holding 1, 2, … statements.
    let mut tries = vec![widest];
    let mut x = 0.0;
    for p in parts {
        if matches!(p.what, What::Note) {
            x = 0.0;
            continue;
        }
        x += p.size().x;
        tries.push(x.max(widest));
        x += GAP;
    }
    let mut best = (f32::INFINITY, widest);
    for w in tries {
        let (rects, h) = lay_parts(parts, w);
        let used = rects.iter().map(|r| r.right()).fold(widest, f32::max).min(w);
        let score = ((used / h.max(1.0)) / 1.4).ln().abs();
        if score < best.0 - 1e-3 {
            best = (score, w);
        }
    }
    best.1
}

impl Snap {
    /// Drawn as its one part, no frame round it (a query, a block).
    pub fn alone(&self) -> bool {
        self.parts.len() == 1 && matches!(self.parts[0].what, What::Query { .. } | What::Code { .. })
    }

    /// Its frame's size in a workspace (its title strip and all).
    pub fn sub_size(&self) -> Vec2 {
        let w = parts_width(&self.parts);
        let (_, h) = lay_parts(&self.parts, w);
        Vec2::new(w + PAD * 2.0, SUB_HEAD + PAD + h.max(ROW_H) + PAD)
    }
}

/// Where an item's insides go (board units): the frames of a workspace's
/// tabs (tab index, rect) and every part (tab index, part index, rect).
#[derive(Default)]
pub struct Inside {
    pub subs: Vec<(usize, Rect)>,
    pub parts: Vec<(usize, usize, Rect)>,
}

impl Item {
    pub fn rect(&self) -> Rect {
        Rect::from_min_size(Pos2::new(self.rect[0], self.rect[1]), Vec2::new(self.rect[2], self.rect[3]))
    }

    pub fn set_rect(&mut self, r: Rect) {
        self.rect = [r.min.x, r.min.y, r.width(), r.height()];
    }

    /// A table's fields' names (an entity's, a database table's).
    pub fn field_names(&self) -> Option<Vec<&str>> {
        match &self.kind {
            Kind::Entity { fields, .. } => Some(fields.iter().map(|f| f.name.as_str()).collect()),
            Kind::Object { cols, .. } => Some(cols.iter().map(|c| c.0.as_str()).collect()),
            _ => None,
        }
    }

    /// A table's rows in order: the fields shown, the tail of the hidden
    /// ones, those too when it's open.
    pub fn rows(&self) -> Vec<Row> {
        let Some(names) = self.field_names() else { return (0..self.row_count()).map(Row::Field).collect() };
        let hidden = |n: &str| self.fold.hidden.iter().any(|h| h == n);
        let mut out: Vec<Row> = (0..names.len()).filter(|&k| !hidden(names[k])).map(Row::Field).collect();
        let rest: Vec<usize> = (0..names.len()).filter(|&k| hidden(names[k])).collect();
        if !rest.is_empty() {
            out.push(Row::Tail(rest.len()));
            if self.fold.open {
                out.extend(rest.into_iter().map(Row::Field));
            }
        }
        out
    }

    /// Where a field's row is (its middle; a hidden one: the tail's).
    pub fn field_y(&self, f: usize) -> f32 {
        let Some(names) = self.field_names() else { return self.row_y(f) };
        if f >= names.len() {
            return self.row_y(f);
        }
        // (As `rows` has them: the fields shown, the tail, the hidden ones
        // when it's open.)
        let hidden = |n: &str| self.fold.hidden.iter().any(|h| h == n);
        let shown_before = names[..f].iter().filter(|n| !hidden(n)).count();
        if !hidden(names[f]) {
            return self.row_y(shown_before);
        }
        let shown = shown_before + names[f..].iter().filter(|n| !hidden(n)).count();
        if self.fold.open { self.row_y(shown + 1 + (f - shown_before)) } else { self.row_y(shown) }
    }

    /// Every field's row middle (as `field_y`), at once.
    fn fields_y(&self) -> Vec<f32> {
        let Some(names) = self.field_names() else { return Vec::new() };
        let rows = self.rows();
        let tail = rows.iter().position(|r| matches!(r, Row::Tail(_))).map(|k| self.row_y(k));
        let mut ys = vec![f32::NAN; names.len()];
        for (k, r) in rows.iter().enumerate() {
            if let Row::Field(f) = r {
                ys[*f] = self.row_y(k);
            }
        }
        for (f, y) in ys.iter_mut().enumerate() {
            if y.is_nan() {
                *y = tail.unwrap_or(self.row_y(f));
            }
        }
        ys
    }

    /// The tail's row (board units), if there is one.
    pub fn tail_rect(&self) -> Option<Rect> {
        let k = self.rows().iter().position(|r| matches!(r, Row::Tail(_)))?;
        Some(Rect::from_center_size(Pos2::new(self.rect().center().x, self.row_y(k)), Vec2::new(self.rect[2], ROW_H)))
    }

    /// A field's key dot under a point (its row's left end).
    pub fn dot_at(&self, p: Pos2) -> Option<usize> {
        self.field_names()?;
        if (p.x - (self.rect[0] + 10.0)).abs() > 8.0 {
            return None;
        }
        self.field_at(p.y)
    }

    /// The field at a height (None: the head, the tail, the note).
    pub fn field_at(&self, y: f32) -> Option<usize> {
        let k = ((y - self.rect[1] - HEAD_H) / ROW_H).floor();
        if k < 0.0 {
            return None;
        }
        match self.rows().get(k as usize) {
            Some(Row::Field(f)) => Some(*f),
            _ => None,
        }
    }

    pub fn row_count(&self) -> usize {
        match &self.kind {
            Kind::Entity { .. } | Kind::Object { .. } => self.rows().len(),
            Kind::Notebook { snap, .. } if snap.alone() => match &snap.parts[0].what {
                What::Query { cols, .. } => cols.len().min(MAX_ROWS),
                _ => 0,
            },
            _ => 0,
        }
    }

    /// The text a note line count is taken from.
    pub fn note(&self) -> &str {
        match &self.kind {
            Kind::Entity { note, .. } | Kind::Notebook { note, .. } | Kind::Object { note, .. } | Kind::Workspace { note, .. } => note,
            _ => "",
        }
    }

    /// How tall it must be to show all it holds (None: as the user made it).
    pub fn natural_h(&self) -> Option<f32> {
        let notes = |n: &str| if n.trim().is_empty() { 0.0 } else { 8.0 + NOTE_LINE_H * n.lines().count().max(1) as f32 };
        match &self.kind {
            Kind::Entity { .. } | Kind::Object { .. } => Some(HEAD_H + ROW_H * self.row_count().max(1) as f32 + 6.0 + notes(self.note())),
            Kind::Notebook { snap, .. } if snap.alone() => Some(snap.parts[0].size().y + notes(self.note())),
            Kind::Notebook { .. } | Kind::Workspace { .. } => {
                let inside = self.inside();
                let bottom = inside.subs.iter().map(|s| s.1.bottom()).chain(inside.parts.iter().map(|p| p.2.bottom())).fold(self.rect[1] + HEAD_H + PAD + ROW_H, f32::max);
                Some(bottom - self.rect[1] + PAD + notes(self.note()))
            }
            _ => None,
        }
    }

    /// The width it's put on with.
    pub fn natural_w(&self) -> f32 {
        match &self.kind {
            Kind::Notebook { snap, .. } if snap.alone() => snap.parts[0].size().x,
            Kind::Notebook { snap, .. } => parts_width(&snap.parts) + PAD * 2.0,
            Kind::Workspace { tabs, .. } => {
                let sizes: Vec<Vec2> = tabs.iter().map(Snap::sub_size).collect();
                squarish(&sizes) + PAD * 2.0
            }
            _ => self.rect[2],
        }
    }

    /// Where its insides go (a notebook's parts, a workspace's tabs).
    pub fn inside(&self) -> Inside {
        let r = self.rect();
        let mut out = Inside::default();
        let top = Pos2::new(r.left() + PAD, r.top() + HEAD_H + PAD);
        let width = (r.width() - PAD * 2.0).max(PART_W);
        let place = |snap: &Snap, k: usize, at: Pos2, width: f32, out: &mut Inside| {
            let (rects, _) = lay_parts(&snap.parts, width);
            for (j, r) in rects.into_iter().enumerate() {
                out.parts.push((k, j, r.translate(at.to_vec2())));
            }
        };
        match &self.kind {
            Kind::Notebook { snap, .. } if snap.alone() => out.parts.push((0, 0, Rect::from_min_size(r.min, snap.parts[0].size()))),
            Kind::Notebook { snap, .. } => place(snap, 0, top, width, &mut out),
            Kind::Workspace { tabs, .. } => {
                let sizes: Vec<Vec2> = tabs.iter().map(|t| {
                    let s = t.sub_size();
                    Vec2::new(s.x.min(width), s.y)
                }).collect();
                let (pos, _) = flow(&sizes, width);
                for (k, (p, s)) in pos.iter().zip(&sizes).enumerate() {
                    let sub = Rect::from_min_size(top + p.to_vec2(), *s);
                    // (Narrowed to the workspace: its parts laid anew.)
                    let at = sub.min + Vec2::new(PAD, SUB_HEAD + PAD);
                    let (rects, h) = lay_parts(&tabs[k].parts, sub.width() - PAD * 2.0);
                    let sub = Rect::from_min_size(sub.min, Vec2::new(sub.width(), SUB_HEAD + PAD + h.max(ROW_H) + PAD));
                    out.subs.push((k, sub));
                    for (j, r) in rects.into_iter().enumerate() {
                        out.parts.push((k, j, r.translate(at.to_vec2())));
                    }
                }
                // (Rows of tab frames grown as their parts were laid: the
                // ones below moved down to clear them.)
                let mut fixed: Vec<(usize, Rect)> = Vec::new();
                for (k, sub) in out.subs.iter().copied() {
                    let mut dy: f32 = 0.0;
                    for (_, f) in &fixed {
                        if f.x_range().intersects(sub.x_range()) && f.top() < sub.top() && f.bottom() + GAP > sub.top() + dy {
                            dy = dy.max(f.bottom() + GAP - sub.top());
                        }
                    }
                    let moved = sub.translate(Vec2::new(0.0, dy));
                    fixed.push((k, moved));
                    for p in out.parts.iter_mut().filter(|p| p.0 == k) {
                        p.2 = p.2.translate(Vec2::new(0.0, dy));
                    }
                }
                out.subs = fixed;
            }
            _ => {}
        }
        out
    }

    /// Every place a link can end at, the item itself first, the deeper
    /// ones after the ones round them.
    pub fn anchors(&self) -> Vec<Anchor> {
        let rows = match self.field_names() {
            Some(_) => self.fields_y(),
            None => (0..self.row_count()).map(|i| self.row_y(i)).collect(),
        };
        let mut out = vec![Anchor { at: At::default(), rect: self.rect(), rows }];
        let parts: Option<Vec<&Part>> = match &self.kind {
            Kind::Notebook { snap, .. } if !snap.alone() => Some(snap.parts.iter().collect()),
            Kind::Workspace { .. } => Some(Vec::new()),
            _ => None,
        };
        if parts.is_none() {
            return out;
        }
        let ws = matches!(self.kind, Kind::Workspace { .. });
        let inside = self.inside();
        for (k, r) in &inside.subs {
            out.push(Anchor { at: At { tab: Some(*k), ..Default::default() }, rect: *r, rows: Vec::new() });
        }
        for (k, j, r) in &inside.parts {
            let part = match &self.kind {
                Kind::Notebook { snap, .. } => &snap.parts[*j],
                Kind::Workspace { tabs, .. } => &tabs[*k].parts[*j],
                _ => continue,
            };
            let tab = ws.then_some(*k);
            let rows = match &part.what {
                What::Query { cols, .. } => rows_in(*r, cols.len()),
                _ => Vec::new(),
            };
            out.push(Anchor { at: At { tab, part: Some(*j), table: None }, rect: *r, rows });
            for (t, tr, n) in part_tables(part, *r) {
                out.push(Anchor { at: At { tab, part: Some(*j), table: Some(t) }, rect: tr, rows: rows_in(tr, n) });
            }
        }
        out
    }

    /// The deepest place at `p` (and the row there, if on one).
    pub fn anchor_at(&self, p: Pos2) -> (At, Option<usize>) {
        let all = self.anchors();
        let a = all.iter().rev().find(|a| a.rect.contains(p)).unwrap_or(&all[0]);
        if a.at == At::default() && self.field_names().is_some() {
            return (a.at, self.field_at(p.y));
        }
        let row = a.rows.iter().position(|y| (p.y - y).abs() <= ROW_H / 2.0);
        (a.at, row)
    }

    /// A place's rect and its row's middle (None: no such place now).
    pub fn anchor(&self, at: At, row: Option<usize>) -> Option<(Rect, Option<f32>)> {
        // (The item itself: no need to find every place in it.)
        if at == At::default() {
            let n = match self.field_names() {
                Some(names) => names.len(),
                None => self.row_count(),
            };
            let y = row.filter(|r| *r < n).map(|r| self.field_y(r));
            return Some((self.rect(), y));
        }
        let a = self.anchors().into_iter().find(|a| a.at == at)?;
        let y = row.and_then(|r| a.rows.get(r).copied());
        Some((a.rect, y))
    }

    /// A field row's centre height (board units), for links.
    pub fn row_y(&self, i: usize) -> f32 {
        self.rect[1] + HEAD_H + ROW_H * (i as f32 + 0.5)
    }

    /// Hit by a point (strokes: near their line).
    pub fn hit(&self, p: Pos2, slack: f32) -> bool {
        match &self.kind {
            Kind::Line { a, b, style, .. } => dist_to_segment(p, Pos2::new(a[0], a[1]), Pos2::new(b[0], b[1])) <= style.width / 2.0 + slack + 3.0,
            // A zone: by its title's strip or its edge (inside, the board's
            // as usual: panned, picked by a box).
            Kind::Zone { .. } => {
                let r = self.rect();
                r.expand(slack).contains(p) && (p.y <= r.top() + HEAD_H || !r.shrink(8.0 + slack).contains(p))
            }
            Kind::Stroke { points, width } => {
                let near = width / 2.0 + slack;
                points.windows(2).any(|w| dist_to_segment(p, Pos2::new(w[0][0], w[0][1]), Pos2::new(w[1][0], w[1][1])) <= near) || (points.len() == 1 && Pos2::new(points[0][0], points[0][1]).distance(p) <= near)
            }
            Kind::Frame { shape: Shape::Ellipse, fill: false, .. } | Kind::Frame { shape: Shape::Ellipse, fill: true, .. } => {
                let r = self.rect().expand(slack);
                let c = r.center();
                let (a, b) = (r.width() / 2.0, r.height() / 2.0);
                a > 0.0 && b > 0.0 && ((p.x - c.x) / a).powi(2) + ((p.y - c.y) / b).powi(2) <= 1.0
            }
            _ => self.rect().expand(slack).contains(p),
        }
    }

    /// Moved by `d`.
    pub fn shift(&mut self, d: Vec2) {
        self.rect[0] += d.x;
        self.rect[1] += d.y;
        match &mut self.kind {
            Kind::Stroke { points, .. } => {
                for p in points {
                    p[0] += d.x;
                    p[1] += d.y;
                }
            }
            Kind::Line { a, b, .. } => {
                for p in [a, b] {
                    p[0] += d.x;
                    p[1] += d.y;
                }
            }
            _ => {}
        }
    }

    /// A line's end moved to `to` (its rect follows).
    pub fn set_end(&mut self, end_b: bool, to: Pos2) {
        if let Kind::Line { a, b, .. } = &mut self.kind {
            if end_b {
                *b = [to.x, to.y];
            } else {
                *a = [to.x, to.y];
            }
            let r = Rect::from_two_pos(Pos2::new(a[0], a[1]), Pos2::new(b[0], b[1]));
            self.set_rect(r);
        }
    }

    /// Resized to `to` (a stroke's points scaled along).
    pub fn resize(&mut self, to: Rect) {
        let from = self.rect();
        let sx = if from.width() > 0.0 { to.width() / from.width() } else { 1.0 };
        let sy = if from.height() > 0.0 { to.height() / from.height() } else { 1.0 };
        let scale = |p: &mut [f32; 2]| {
            p[0] = to.min.x + (p[0] - from.min.x) * sx;
            p[1] = to.min.y + (p[1] - from.min.y) * sy;
        };
        match &mut self.kind {
            Kind::Stroke { points, .. } => points.iter_mut().for_each(scale),
            Kind::Line { a, b, .. } => {
                scale(a);
                scale(b);
            }
            _ => {}
        }
        self.set_rect(to);
    }

    /// Put on the grid: its corner on a grid point, its size a whole
    /// number of steps (a text's, a line's: just where it is).
    pub fn snap_to_grid(&mut self) {
        match &mut self.kind {
            Kind::Line { a, b, .. } => {
                for p in [a, b] {
                    *p = [snap(p[0]), snap(p[1])];
                }
                let (a, b) = match &self.kind {
                    Kind::Line { a, b, .. } => (*a, *b),
                    _ => unreachable!(),
                };
                self.set_rect(Rect::from_two_pos(Pos2::new(a[0], a[1]), Pos2::new(b[0], b[1])));
            }
            Kind::Text { .. } | Kind::Stroke { .. } => {
                let d = Vec2::new(snap(self.rect[0]) - self.rect[0], snap(self.rect[1]) - self.rect[1]);
                self.shift(d);
            }
            _ => {
                let r = self.rect();
                let min = Pos2::new(snap(r.min.x), snap(r.min.y));
                self.resize(Rect::from_min_size(min, Vec2::new(snap_up(r.width()), snap_up(r.height()))));
            }
        }
    }

    /// Its schema and name (a table's: bare, as the database names it).
    pub fn table_name(&self) -> Option<(String, String)> {
        match &self.kind {
            Kind::Object { path, name, .. } => Some((if path.len() > 2 { path[0].clone() } else { String::new() }, name.split('(').next().unwrap_or(name).to_string())),
            Kind::Entity { name, .. } => {
                let (s, n) = name.rsplit_once('.').unwrap_or(("", name));
                Some((s.trim().to_string(), n.trim().to_string()))
            }
            _ => None,
        }
    }

    /// A table's primary key's fields (an entity's: those marked keys).
    pub fn pk_fields(&self) -> Vec<usize> {
        match &self.kind {
            Kind::Entity { fields, .. } => (0..fields.len()).filter(|&k| fields[k].key).collect(),
            Kind::Object { keys, cols, .. } => keys
                .iter()
                .find(|c| !c.is_fk())
                .map(|c| c.cols.iter().filter_map(|n| cols.iter().position(|x| x.0.eq_ignore_ascii_case(n))).collect())
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// Fields that are a foreign key's.
    pub fn fk_fields(&self) -> Vec<usize> {
        match &self.kind {
            Kind::Object { keys, cols, .. } => keys.iter().filter(|c| c.is_fk()).flat_map(|c| c.cols.iter()).filter_map(|n| cols.iter().position(|x| x.0.eq_ignore_ascii_case(n))).collect(),
            _ => Vec::new(),
        }
    }
}

/// A link drawn by itself between two tables: from a foreign key, or by
/// the fields' names.
#[derive(Clone, Debug, PartialEq)]
pub struct AutoLink {
    /// What it's hidden by: `fk:…` or `name:…`.
    pub key: String,
    pub from: u64,
    pub from_field: Option<usize>,
    pub to: u64,
    pub to_field: Option<usize>,
    pub fk: bool,
    /// The foreign key's name.
    pub name: String,
    /// The key it goes by (its colour's name): the field it points to
    /// (`subs_id`); a key named just `id`, with its table (`customers.id`).
    pub key_name: String,
    /// Turned off at one of its fields (still known: its dots show it).
    pub off: bool,
}

impl AutoLink {
    /// As a link (to route and draw it).
    pub fn link(&self, color: Rgb) -> Link {
        let style = LineStyle { dash: if self.fk { Dash::Solid } else { Dash::Dashed }, start: false, end: true, width: 1.4 };
        Link { id: 0, from: self.from, to: self.to, from_field: self.from_field, to_field: self.to_field, label: String::new(), color, style, from_at: At::default(), to_at: At::default() }
    }
}

/// Words for "the same table": names equal, schemas too when both said.
fn same_table(a: &(String, String), b: &(String, String)) -> bool {
    a.1.eq_ignore_ascii_case(&b.1) && (a.0.is_empty() || b.0.is_empty() || a.0.eq_ignore_ascii_case(&b.0))
}

/// A key's name for its colour: the field; one named just `id`, with
/// its table (else every such key would share one).
fn key_name(table: &str, field: &str) -> String {
    let f = field.to_lowercase();
    if f == "id" || f.is_empty() { format!("{}.{f}", table.to_lowercase()) } else { f }
}

/// Colours keys get by themselves: apart from each other, seen on dark
/// and light boards.
pub const KEY_COLORS: &[Rgb] = &[[92, 140, 230], [76, 175, 80], [239, 108, 0], [229, 57, 53], [171, 71, 188], [0, 172, 193], [214, 180, 30], [141, 110, 99], [236, 64, 122], [124, 179, 66], [255, 138, 101], [63, 81, 181], [0, 150, 136], [186, 104, 200]];

/// A key's own colour, by its name (the same name: the same colour).
pub fn key_color_of(name: &str) -> Rgb {
    // (FNV-1a: steady across runs, unlike the std hasher.)
    let h = name.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    KEY_COLORS[(h % KEY_COLORS.len() as u64) as usize]
}

/// Most items a link's way goes round; past that, straight across.
pub const ROUTE_WALLS: usize = 120;

/// Order for tables laid out together: each group of linked ones
/// together (the biggest first), from its most linked table outwards;
/// the lone ones after, as they came.
pub fn order_by_links(n: usize, edges: &[(usize, usize)]) -> Vec<usize> {
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &(a, b) in edges {
        if a != b && a < n && b < n {
            adj[a].push(b);
            adj[b].push(a);
        }
    }
    let mut seen = vec![false; n];
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut by_degree: Vec<usize> = (0..n).collect();
    by_degree.sort_by_key(|&k| std::cmp::Reverse(adj[k].len()));
    for &s in &by_degree {
        if seen[s] || adj[s].is_empty() {
            continue;
        }
        let mut g = vec![s];
        seen[s] = true;
        let mut i = 0;
        while i < g.len() {
            let mut next: Vec<usize> = adj[g[i]].iter().copied().filter(|&x| !seen[x]).collect();
            next.sort_by_key(|&k| std::cmp::Reverse(adj[k].len()));
            next.dedup();
            for x in next {
                if !seen[x] {
                    seen[x] = true;
                    g.push(x);
                }
            }
            i += 1;
        }
        groups.push(g);
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.len()));
    let mut out: Vec<usize> = groups.concat();
    out.extend((0..n).filter(|&k| !seen[k]));
    out
}

pub fn dist_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= f32::EPSILON {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// Where a line from a rect's centre towards `to` leaves the rect.
pub fn edge_point(r: Rect, to: Pos2) -> Pos2 {
    let c = r.center();
    let d = to - c;
    if d.length_sq() < 1e-6 {
        return c;
    }
    let sx = if d.x.abs() > 1e-6 { (r.width() / 2.0) / d.x.abs() } else { f32::INFINITY };
    let sy = if d.y.abs() > 1e-6 { (r.height() / 2.0) / d.y.abs() } else { f32::INFINITY };
    c + d * sx.min(sy).min(1.0)
}

impl Board {
    pub fn new(name: &str) -> Self {
        Self { name: name.to_string(), ..Default::default() }
    }

    pub fn take_id(&mut self) -> u64 {
        let id = self.next;
        self.next += 1;
        id
    }

    pub fn item(&self, id: u64) -> Option<&Item> {
        self.place(id).map(|k| &self.items[k])
    }

    pub fn item_mut(&mut self, id: u64) -> Option<&mut Item> {
        self.place(id).map(|k| &mut self.items[k])
    }

    /// The item's place in `items`.
    fn place(&self, id: u64) -> Option<usize> {
        let mut ix = self.index.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&k) = ix.get(&id) {
            if self.items.get(k).is_some_and(|i| i.id == id) {
                return Some(k);
            }
        }
        // (Just added: the last one.)
        let last = self.items.len().checked_sub(1)?;
        if self.items[last].id == id {
            ix.insert(id, last);
            return Some(last);
        }
        // (Not there, or moved: made again.)
        ix.clear();
        ix.extend(self.items.iter().enumerate().map(|(k, i)| (i.id, k)));
        ix.get(&id).copied()
    }

    /// Adds an item (its height as it needs), on top; its id.
    pub fn add(&mut self, rect: Rect, color: Rgb, kind: Kind) -> u64 {
        let id = self.take_id();
        let mut it = Item { id, rect: [rect.min.x, rect.min.y, rect.width(), rect.height()], color, kind, fold: Fold::default() };
        if let Some(h) = it.natural_h() {
            it.rect[3] = h;
        }
        // (Zones go under everything.)
        if matches!(it.kind, Kind::Zone { .. }) {
            let k = self.items.iter().take_while(|i| matches!(i.kind, Kind::Zone { .. })).count();
            self.items.insert(k, it);
        } else {
            self.items.push(it);
        }
        id
    }

    /// The items hit by a point, topmost first.
    pub fn hit(&self, p: Pos2, slack: f32) -> Option<u64> {
        self.items.iter().rev().find(|i| i.hit(p, slack)).map(|i| i.id)
    }

    /// Takes out items, and the links to or from them.
    pub fn remove(&mut self, ids: &[u64]) {
        let ids: std::collections::HashSet<u64> = ids.iter().copied().collect();
        self.items.retain(|i| !ids.contains(&i.id));
        self.links.retain(|l| !ids.contains(&l.from) && !ids.contains(&l.to) && !ids.contains(&l.id));
    }

    /// Items fit to their contents' height.
    pub fn fit_heights(&mut self) {
        let snap = self.snap;
        for it in &mut self.items {
            if let Some(h) = it.natural_h() {
                it.rect[3] = if snap { snap_up(h) } else { h };
            }
        }
    }

    /// Everything put on the grid: places, and sizes as its multiples.
    pub fn snap_all(&mut self) {
        for it in &mut self.items {
            it.snap_to_grid();
        }
        self.fit_heights();
    }

    /// The link's way (board units), first point to last: a field's end
    /// leaves its row sideways (a short stub out, at the side facing the
    /// other item, or both at the right when they stand one under the
    /// other); else straight from where the line between the centres
    /// leaves each.
    pub fn link_path(&self, l: &Link) -> Option<Vec<Pos2>> {
        let a = self.item(l.from)?;
        let b = self.item(l.to)?;
        let ((ra, ya), (rb, yb)) = self.link_ends(l)?;
        // In the way: everything but backgrounds, drawn lines and what
        // holds an end (a frame round it); inside the ends' own items, the
        // other tables and tabs.
        let holds = |r: Rect, x: Rect| r.expand(0.5).contains_rect(x);
        let mut walls = vec![ra, rb];
        // (Only what's near the way counts: a big schema's far tables
        // would only make the search slow.)
        let near = ra.union(rb).expand(360.0);
        for it in &self.items {
            if matches!(it.kind, Kind::Zone { .. } | Kind::Line { .. } | Kind::Stroke { .. }) || !it.rect().intersects(near) {
                continue;
            }
            if it.id == a.id || it.id == b.id {
                walls.extend(it.anchors().into_iter().skip(1).map(|x| x.rect).filter(|r| !holds(*r, ra) && !holds(*r, rb)));
                continue;
            }
            let r = it.rect();
            if !holds(r, ra) && !holds(r, rb) {
                walls.push(r);
            }
        }
        // (Far apart across a crowd — a big schema's — going round each
        // would take long and wind past hundreds: straight across.)
        if walls.len() > ROUTE_WALLS {
            walls.truncate(2);
        }
        Some(crate::route::route(&crate::route::ports(ra, ya), &crate::route::ports(rb, yb), &walls))
    }

    /// Where a link's ends hold: the places (a field's row's height) in
    /// the two items. (A place gone — a statement no longer there: the
    /// item itself.)
    pub fn link_ends(&self, l: &Link) -> Option<((Rect, Option<f32>), (Rect, Option<f32>))> {
        let a = self.item(l.from)?;
        let b = self.item(l.to)?;
        let ea = a.anchor(l.from_at, l.from_field).or_else(|| a.anchor(At::default(), None))?;
        let eb = b.anchor(l.to_at, l.to_field).or_else(|| b.anchor(At::default(), None))?;
        Some((ea, eb))
    }

    /// A link's way going round nothing but its own ends: quick, for
    /// while the true one is still being found.
    pub fn link_path_quick(&self, l: &Link) -> Option<Vec<Pos2>> {
        let ((ra, ya), (rb, yb)) = self.link_ends(l)?;
        Some(crate::route::route(&crate::route::ports(ra, ya), &crate::route::ports(rb, yb), &[ra, rb]))
    }

    /// Where everything stands, hashed: links' ways change only with it.
    pub fn geo_sig(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for it in &self.items {
            it.id.hash(&mut h);
            for v in it.rect {
                v.to_bits().hash(&mut h);
            }
            std::mem::discriminant(&it.kind).hash(&mut h);
            // (Fields folded or not: their rows move; places inside
            // notebooks and workspaces, with their statements.)
            (&it.fold.hidden, it.fold.open, it.field_names().map(|f| f.len())).hash(&mut h);
            if matches!(it.kind, Kind::Notebook { .. } | Kind::Workspace { .. }) {
                for a in it.anchors() {
                    for v in [a.rect.min.x, a.rect.min.y, a.rect.max.x, a.rect.max.y] {
                        v.to_bits().hash(&mut h);
                    }
                }
            }
        }
        h.finish()
    }

    /// A place for something `size` big near `at` (its centre) that
    /// covers nothing: rings of tries around it, else `at`.
    pub fn free_spot(&self, at: Pos2, size: Vec2) -> Pos2 {
        let fits = |c: Pos2| {
            let r = Rect::from_center_size(c, size).expand(16.0);
            !self.items.iter().any(|i| i.rect().intersects(r))
        };
        let step = Vec2::new(size.x + 40.0, size.y + 40.0) / 2.0;
        for ring in 0..8i32 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    if dx.abs() != ring && dy.abs() != ring {
                        continue;
                    }
                    let c = at + Vec2::new(dx as f32 * step.x, dy as f32 * step.y);
                    if fits(c) {
                        return c;
                    }
                }
            }
        }
        at
    }

    /// The links tables get by themselves (those hidden one by one left
    /// out): from their foreign keys; by their fields' names — a field
    /// named as another table's key (`subs_id`), or ending in it after
    /// `_` (`main_subs_id`). Never by a key named just `id`: in many a
    /// database every table's key is.
    pub fn auto_links(&self) -> Vec<AutoLink> {
        let mut out: Vec<AutoLink> = Vec::new();
        let tables: Vec<(&Item, (String, String), Vec<String>)> = self
            .items
            .iter()
            .filter_map(|it| Some((it, it.table_name()?, it.field_names()?.iter().map(|n| n.to_lowercase()).collect())))
            .collect();
        let conn_of = |it: &Item| match &it.kind {
            Kind::Object { conn, .. } => Some(conn.clone()),
            _ => None,
        };
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (k, (_, n, _)) in tables.iter().enumerate() {
            by_name.entry(n.1.to_lowercase()).or_default().push(k);
        }
        // (Links drawn by hand, and those found: a pair of fields once.)
        let mut joined: std::collections::HashSet<(u64, u64, usize)> = std::collections::HashSet::new();
        for x in &self.links {
            if let Some(f) = x.from_field {
                joined.insert((x.from, x.to, f));
            }
            if let Some(f) = x.to_field {
                joined.insert((x.to, x.from, f));
            }
        }
        let mut found: std::collections::HashSet<(u64, u64, usize)> = std::collections::HashSet::new();
        if self.fk_links {
            for (a, an, af) in &tables {
                let Kind::Object { keys, .. } = &a.kind else { continue };
                for c in keys.iter().filter(|c| c.is_fk()) {
                    let target = (c.ref_schema.clone(), c.ref_table.clone());
                    for (b, bn, bf) in by_name.get(&c.ref_table.to_lowercase()).into_iter().flatten().map(|&k| &tables[k]) {
                        if !same_table(bn, &target) || (conn_of(a).is_some() && conn_of(b).is_some() && conn_of(a) != conn_of(b)) {
                            continue;
                        }
                        let from_field = c.cols.first().and_then(|n| af.iter().position(|x| x.eq_ignore_ascii_case(n)));
                        let to_field = c.ref_cols.first().and_then(|n| bf.iter().position(|x| x.eq_ignore_ascii_case(n))).or_else(|| b.pk_fields().first().copied());
                        if let Some(f) = from_field {
                            found.insert((a.id, b.id, f));
                        }
                        out.push(AutoLink { key: format!("fk:{}:{}:{}", a.id, c.name, b.id), from: a.id, from_field, to: b.id, to_field, fk: true, name: c.name.clone(), key_name: key_name(&bn.1, to_field.and_then(|k| bf.get(k)).map(|s| s.as_str()).unwrap_or(&c.ref_table)), off: false });
                        let _ = an;
                    }
                }
            }
        }
        if self.name_links {
            // Keys by name: the tables whose key it is (a known primary
            // key, else a first field ending in "_id").
            let mut keys: HashMap<String, Vec<(u64, usize)>> = HashMap::new();
            for (it, _, f) in &tables {
                if it.fold.no_auto {
                    continue;
                }
                // (Keys not loaded yet: a table's first field ending in
                // "_id" taken for its key. Views have none.)
                let mut pk = it.pk_fields();
                let guess = match &it.kind {
                    Kind::Object { keys_seen, obj, .. } => !*keys_seen && *obj == ObjKind::Table,
                    _ => false,
                };
                if guess && f.first().is_some_and(|n| n.ends_with("_id")) {
                    pk = vec![0];
                }
                // (A key of several fields: none of them alone.)
                if pk.len() == 1 && f[pk[0]] != "id" && !f[pk[0]].is_empty() {
                    keys.entry(f[pk[0]].clone()).or_default().push((it.id, pk[0]));
                }
            }
            for (a, _, af) in &tables {
                if a.fold.no_auto {
                    continue;
                }
                let a_pk = a.pk_fields();
                let a_fk = a.fk_fields();
                for (i, f) in af.iter().enumerate() {
                    if f == "id" || a_fk.contains(&i) {
                        continue;
                    }
                    // The field's name and each tail of it after a "_".
                    let mut names = vec![f.as_str()];
                    names.extend(f.char_indices().filter(|(_, c)| *c == '_').map(|(k, _)| &f[k + 1..]).filter(|t| !t.is_empty() && *t != "id"));
                    for n in names {
                        for &(bid, j) in keys.get(n).map(|v| v.as_slice()).unwrap_or(&[]) {
                            if bid == a.id {
                                continue;
                            }
                            // Both tables keyed by it: one to one, no way to tell which refers.
                            if n == f && a_pk.contains(&i) {
                                continue;
                            }
                            if joined.contains(&(a.id, bid, i)) || !found.insert((a.id, bid, i)) {
                                continue;
                            }
                            out.push(AutoLink { key: format!("name:{}:{f}:{bid}", a.id), from: a.id, from_field: Some(i), to: bid, to_field: Some(j), fk: false, name: String::new(), key_name: n.to_string(), off: false });
                        }
                    }
                }
            }
        }
        out.retain(|l| !self.hidden_auto.contains(&l.key));
        // (Off at a field: its dot was clicked.)
        let off_at = |id: u64, f: Option<usize>| {
            let (Some(it), Some(f)) = (self.item(id), f) else { return false };
            !it.fold.no_links.is_empty() && it.field_names().and_then(|n| n.get(f).map(|x| x.to_string())).is_some_and(|n| it.fold.no_links.contains(&n))
        };
        for l in &mut out {
            l.off = off_at(l.from, l.from_field) || off_at(l.to, l.to_field);
        }
        out
    }

    /// The colour of a key's links: chosen, else its own by its name.
    pub fn key_color(&self, name: &str) -> Rgb {
        self.key_colors.get(name).copied().unwrap_or_else(|| key_color_of(name))
    }

    /// What `auto_links` depends on, hashed (to keep them till it changes).
    pub fn auto_sig(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.fk_links, self.name_links, &self.hidden_auto).hash(&mut h);
        for it in &self.items {
            if let (Some(n), Some(f)) = (it.table_name(), it.field_names()) {
                (it.id, n, f, it.fold.no_auto, &it.fold.no_links, it.pk_fields()).hash(&mut h);
                if let Kind::Object { keys, conn, .. } = &it.kind {
                    (keys, conn).hash(&mut h);
                }
            }
        }
        for l in &self.links {
            (l.from, l.to, l.from_field, l.to_field).hash(&mut h);
        }
        h.finish()
    }

    /// A link from item to item (a plain arrow).
    pub fn link(&mut self, from: u64, to: u64, label: &str) {
        let id = self.take_id();
        self.links.push(Link { id, from, to, from_field: None, to_field: None, label: label.to_string(), color: [0, 0, 0], style: LineStyle::default(), from_at: At::default(), to_at: At::default() });
    }

    /// Everything's bounds (None: empty).
    pub fn bounds(&self) -> Option<Rect> {
        self.items.iter().map(|i| i.rect()).reduce(|a, b| a.union(b))
    }
}

/// Where boards are kept.
pub fn dir() -> PathBuf {
    crate::config::data_dir().join("boards")
}

fn path_of(id: &str) -> PathBuf {
    dir().join(format!("{id}.json"))
}

pub fn save(b: &Board) -> std::io::Result<()> {
    crate::config::write_changed(&path_of(&b.id), &serde_json::to_vec_pretty(b).map_err(std::io::Error::other)?)
}

pub fn load(id: &str) -> Option<Board> {
    parse(&std::fs::read_to_string(path_of(id)).ok()?)
}

/// A board from its JSON (an older one's notebooks — their cells as they
/// were — taken as statements).
fn parse(s: &str) -> Option<Board> {
    if let Ok(b) = serde_json::from_str(s) {
        return Some(b);
    }
    let mut v: serde_json::Value = serde_json::from_str(s).ok()?;
    for it in v.get_mut("items")?.as_array_mut()? {
        let Some(nb) = it.get_mut("kind").and_then(|k| k.get_mut("Notebook")) else { continue };
        let Some(cells) = nb.get("cells").and_then(|c| c.as_array()).cloned() else { continue };
        let mut parts = Vec::new();
        for (k, c) in cells.iter().enumerate() {
            let text = c.get("text").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
            if text.is_empty() {
                continue;
            }
            let md = c.get("md").and_then(|x| x.as_bool()).unwrap_or(false);
            let what = if md { What::Note } else { what_of(&text, Dialect::Generic, &[]) };
            parts.push(Part { cell: k, sql: text, what, compact: false });
        }
        let snap = Snap {
            tab: nb.get("tab").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            title: nb.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            cell: None,
            parts,
        };
        let note = nb.get("note").cloned().unwrap_or(serde_json::Value::String(String::new()));
        *nb = serde_json::json!({ "snap": serde_json::to_value(&snap).ok()?, "note": note });
    }
    serde_json::from_value(v).ok()
}

/// The boards there are: (id, name), by name.
pub fn list() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = std::fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            (p.extension()? == "json").then_some(())?;
            let b: Board = parse(&std::fs::read_to_string(&p).ok()?)?;
            Some((b.id, b.name))
        })
        .collect();
    v.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
    v
}

pub fn delete(id: &str) {
    let _ = std::fs::remove_file(path_of(id));
}

/// Items all the steps back may hold together (a board of thousands:
/// some tens of steps).
const UNDO_ITEMS: usize = 200_000;

/// An open board: what's on screen, what was last saved and the steps
/// back and forth.
#[derive(Default)]
pub struct Open {
    pub board: Board,
    /// As last committed (a step's start).
    pub committed: Board,
    pub undo: Vec<Board>,
    pub redo: Vec<Board>,
    /// The last commit's change: only the pan or zoom.
    pub view_only: bool,
}

impl Open {
    pub fn new(b: Board) -> Self {
        Self { committed: b.clone(), board: b, undo: Vec::new(), redo: Vec::new(), view_only: false }
    }

    /// The board changed since the last step: that's a step (true: to be
    /// saved). Pan and zoom aren't steps, but are saved.
    pub fn commit(&mut self) -> bool {
        if self.board == self.committed {
            return false;
        }
        // (Compared with the view as it was: no copy of a big board.)
        let view = (self.board.pan, self.board.zoom);
        (self.board.pan, self.board.zoom) = (self.committed.pan, self.committed.zoom);
        let only_view = self.board == self.committed;
        (self.board.pan, self.board.zoom) = view;
        self.view_only = only_view;
        if only_view {
            (self.committed.pan, self.committed.zoom) = view;
            return true;
        }
        let before = std::mem::replace(&mut self.committed, self.board.clone());
        self.undo.push(before);
        // (At most 200 steps back, and fewer of a big board's: each is
        // a whole copy of it.)
        let mut items: usize = self.undo.iter().map(|b| b.items.len()).sum();
        while self.undo.len() > 200 || (self.undo.len() > 1 && items > UNDO_ITEMS) {
            items -= self.undo.remove(0).items.len();
        }
        self.redo.clear();
        true
    }

    pub fn undo(&mut self) -> bool {
        let Some(mut b) = self.undo.pop() else { return false };
        (b.pan, b.zoom) = (self.board.pan, self.board.zoom);
        self.redo.push(std::mem::replace(&mut self.board, b));
        self.committed = self.board.clone();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(mut b) = self.redo.pop() else { return false };
        (b.pan, b.zoom) = (self.board.pan, self.board.zoom);
        self.undo.push(std::mem::replace(&mut self.board, b));
        self.committed = self.board.clone();
        true
    }
}

/// The boards: their list and those open.
#[derive(Default)]
pub struct Boards {
    pub list: Vec<(String, String)>,
    pub open: HashMap<String, Open>,
    /// The board things go to from the tree's menu (the last one shown).
    pub last: Option<String>,
}

impl Boards {
    pub fn load() -> Self {
        Self { list: list(), ..Default::default() }
    }

    pub fn get(&mut self, id: &str) -> Option<&mut Open> {
        if !self.open.contains_key(id) {
            let b = load(id)?;
            self.open.insert(id.to_string(), Open::new(b));
        }
        self.open.get_mut(id)
    }

    pub fn create(&mut self, name: &str) -> String {
        let b = Board::new(name);
        let id = b.id.clone();
        let _ = save(&b);
        self.open.insert(id.clone(), Open::new(b));
        self.list = list();
        id
    }

    pub fn rename(&mut self, id: &str, name: &str) {
        if let Some(o) = self.get(id) {
            o.board.name = name.to_string();
            o.committed.name = name.to_string();
            let _ = save(&o.board);
        }
        self.list = list();
    }

    pub fn remove(&mut self, id: &str) {
        self.open.remove(id);
        delete(id);
        if self.last.as_deref() == Some(id) {
            self.last = None;
        }
        self.list = list();
    }

    pub fn name(&self, id: &str) -> String {
        self.list.iter().find(|(i, _)| i == id).map(|(_, n)| n.clone()).unwrap_or_default()
    }
}

/// What can be dropped on a board from elsewhere (the database tree).
#[derive(Clone, Debug)]
pub struct Drop {
    pub conn: String,
    pub path: Vec<String>,
    pub obj: ObjKind,
    pub name: String,
}

/// What's dragged from the board's own library.
#[derive(Clone, Debug)]
pub enum Lib {
    Shape(Shape),
    Text,
    Entity,
    Line(LineStyle),
    Zone(Pattern),
    /// A workspace, a tab, a notebook's cell (by ids, the cell's number).
    Workspace(String),
    Tab(String),
    Cell(String, usize),
}

/// A tab's cells (a script's: one, its text): markdown or not, text.
pub fn parts_of(cells: &[(bool, String)], d: Dialect, rels: &[Relation]) -> Vec<Part> {
    let mut out = Vec::new();
    // Tables the script makes itself: known to the statements after.
    let mut made: Vec<Relation> = Vec::new();
    for (k, (md, text)) in cells.iter().enumerate() {
        if *md {
            if !text.trim().is_empty() {
                out.push(Part { cell: k, sql: text.trim().to_string(), what: What::Note, compact: false });
            }
            continue;
        }
        for r in crate::sql::split(text, d, true) {
            let sql = text[r].trim();
            if sql.is_empty() {
                continue;
            }
            let what = what_of_in(sql, d, &[&made, rels]);
            if let What::Change { verb, target, cols } | What::Insert { verb, target, cols, .. } = &what {
                if verb == "CREATE TABLE" || verb == "CREATE VIEW" {
                    let name = target.rsplit('.').next().unwrap_or(target);
                    made.retain(|r| !r.name.eq_ignore_ascii_case(&unq(name)));
                    made.push(Relation { name: unq(name), cols: cols.clone(), ..Default::default() });
                }
            }
            out.push(Part { cell: k, sql: sql.to_string(), what, compact: false });
        }
    }
    out
}

/// A name without its quotes, if it has them.
fn unq(s: &str) -> String {
    crate::sql::complete::col_label(s)
}

/// What a statement is, for drawing.
pub fn what_of(sql: &str, d: Dialect, rels: &[Relation]) -> What {
    what_of_in(sql, d, &[rels])
}

/// The same, its tables looked for in these lists (the first first).
pub fn what_of_in(sql: &str, d: Dialect, rels: &[&[Relation]]) -> What {
    use crate::sql::complete::{query_columns_in, scope};
    use crate::sql::lex::{self, Tk};
    let toks: Vec<lex::Tok> = lex::lex(sql, d).into_iter().filter(|t| !t.trivia()).collect();
    let up = |k: usize| toks.get(k).map_or(String::new(), |t| t.text(sql).to_ascii_uppercase());
    let first_line = || {
        let l = sql.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
        if l.chars().count() > 48 { format!("{}…", l.chars().take(47).collect::<String>()) } else { l.to_string() }
    };
    // A dotted name from token k: its text, the token after it.
    let name_at = |mut k: usize| -> (String, usize) {
        let mut s = String::new();
        while let Some(t) = toks.get(k) {
            if !matches!(t.kind, Tk::Word | Tk::Quoted | Tk::Keyword) {
                break;
            }
            s.push_str(t.text(sql));
            k += 1;
            if toks.get(k).is_some_and(|t| t.kind == Tk::Dot) {
                s.push('.');
                k += 1;
            } else {
                break;
            }
        }
        (s, k)
    };
    let close_of = |open: usize| {
        let mut depth = 0;
        for (j, t) in toks.iter().enumerate().skip(open) {
            match t.kind {
                Tk::Open => depth += 1,
                Tk::Close => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(j);
                    }
                }
                _ => {}
            }
        }
        None
    };
    // The first word at the top level among these (after WITH's CTEs).
    let top_word = |words: &[&str]| {
        let mut depth = 0;
        for (j, t) in toks.iter().enumerate() {
            match t.kind {
                Tk::Open => depth += 1,
                Tk::Close => depth -= 1,
                _ if depth == 0 && words.contains(&t.text(sql).to_ascii_uppercase().as_str()) => return Some(j),
                _ => {}
            }
        }
        None
    };
    let rel_cols = |name: &str| -> Vec<(String, String)> {
        let bare = unq(name.rsplit('.').next().unwrap_or(name));
        let schema = name.rsplit_once('.').map(|(s, _)| unq(s.rsplit('.').next().unwrap_or(s)));
        rels.iter()
            .flat_map(|l| l.iter())
            .find(|r| r.name.eq_ignore_ascii_case(&bare) && (r.schema.is_empty() || schema.as_deref().is_none_or(|s| r.schema.eq_ignore_ascii_case(s))))
            .map(|r| r.cols.clone())
            .unwrap_or_default()
    };
    let tables_of = |q: &str| {
        let refs = scope(q, d);
        let mut names: Vec<String> = Vec::new();
        for r in refs {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(&r.table)) {
                names.push(r.table);
            }
        }
        match names.len() {
            0 => "SELECT".to_string(),
            1 | 2 => names.join(", "),
            n => format!("{}, {} +{}", names[0], names[1], n - 2),
        }
    };
    if crate::sql::is_plsql_block(sql, d) || matches!(up(0).as_str(), "DECLARE" | "BEGIN" | "DO") || (up(0) == "CREATE" && (1..6).any(|k| matches!(up(k).as_str(), "FUNCTION" | "PROCEDURE" | "PACKAGE" | "TRIGGER"))) {
        return What::Code { title: first_line() };
    }
    let main = top_word(&["SELECT", "INSERT", "UPDATE", "DELETE", "MERGE"]).map(|k| up(k));
    match up(0).as_str() {
        "SELECT" | "WITH" | "(" | "VALUES" | "TABLE" if !matches!(main.as_deref(), Some("INSERT" | "UPDATE" | "DELETE" | "MERGE")) => {
            What::Query { title: tables_of(sql), cols: query_columns_in(sql, d, rels) }
        }
        _ => {
            let verb = main.clone().filter(|_| up(0) == "WITH").unwrap_or_else(|| up(0));
            let at = toks.iter().position(|t| t.text(sql).eq_ignore_ascii_case(&verb)).unwrap_or(0);
            match verb.as_str() {
                "INSERT" | "REPLACE" | "UPSERT" => {
                    let mut k = at + 1;
                    while matches!(up(k).as_str(), "INTO" | "TABLE" | "OVERWRITE" | "IGNORE" | "OR") {
                        k += 1;
                    }
                    let (target, mut k) = name_at(k);
                    let mut cols: Vec<(String, String)> = Vec::new();
                    let known = rel_cols(&target);
                    if toks.get(k).is_some_and(|t| t.kind == Tk::Open) {
                        if let Some(c) = close_of(k) {
                            cols = toks[k + 1..c]
                                .iter()
                                .filter(|t| matches!(t.kind, Tk::Word | Tk::Quoted | Tk::Keyword))
                                .map(|t| {
                                    let n = t.text(sql).to_string();
                                    let ty = known.iter().find(|(c, _)| unq(c).eq_ignore_ascii_case(&unq(&n))).map(|x| x.1.clone()).unwrap_or_default();
                                    (n, ty)
                                })
                                .collect();
                            k = c + 1;
                        }
                    }
                    if cols.is_empty() {
                        cols = known;
                    }
                    let rest = toks.get(k).map_or("", |t| &sql[t.start..]);
                    let rest_up = up(k);
                    if matches!(rest_up.as_str(), "SELECT" | "WITH" | "(") {
                        let src = query_columns_in(rest, d, rels);
                        // (A table not known, no list: its columns are the query's, in order.)
                        let cols = if cols.is_empty() { src.clone() } else { cols };
                        What::Insert { verb: "INSERT".into(), target, cols, source: Some((tables_of(rest), src)), values: 0 }
                    } else {
                        // VALUES (…), (…): its rows.
                        let mut n = 0;
                        let mut depth = 0;
                        for t in toks.iter().skip(k + 1) {
                            match t.kind {
                                Tk::Open => {
                                    if depth == 0 {
                                        n += 1;
                                    }
                                    depth += 1;
                                }
                                Tk::Close => depth -= 1,
                                _ => {}
                            }
                        }
                        What::Insert { verb: "INSERT".into(), target, cols, source: None, values: n }
                    }
                }
                "CREATE" => {
                    // CREATE [OR REPLACE] [TEMP…] TABLE / VIEW name …
                    let what = (1..8).find(|&k| matches!(up(k).as_str(), "TABLE" | "VIEW"));
                    let Some(w) = what else { return What::Other { title: first_line() } };
                    let mut k = w + 1;
                    if up(k) == "IF" {
                        k += 3;
                    }
                    let (target, mut k) = name_at(k);
                    // (ClickHouse: ON CLUSTER c before the columns.)
                    if up(k) == "ON" && up(k + 1) == "CLUSTER" {
                        k += 3;
                    }
                    let kind = format!("CREATE {}", up(w));
                    if let Some(a) = top_word(&["AS"]).filter(|&a| a >= k) {
                        let q = toks.get(a + 1).map_or("", |t| &sql[t.start..]);
                        let src = query_columns_in(q, d, rels);
                        return What::Insert { verb: kind, target, cols: src.clone(), source: Some((tables_of(q), src)), values: 0 };
                    }
                    // Its columns as defined.
                    let mut cols = Vec::new();
                    if toks.get(k).is_some_and(|t| t.kind == Tk::Open) {
                        if let Some(c) = close_of(k) {
                            let mut item: Vec<&lex::Tok> = Vec::new();
                            let mut depth = 0;
                            let mut push = |item: &mut Vec<&lex::Tok>| {
                                let first = item.first().map(|t| t.text(sql).to_ascii_uppercase()).unwrap_or_default();
                                if !item.is_empty() && !matches!(first.as_str(), "CONSTRAINT" | "PRIMARY" | "UNIQUE" | "FOREIGN" | "CHECK" | "INDEX" | "KEY" | "PROJECTION" | "EXCLUDE" | "LIKE") {
                                    let ty = item.get(1).map_or(String::new(), |t| t.text(sql).to_string());
                                    cols.push((item[0].text(sql).to_string(), ty));
                                }
                                item.clear();
                            };
                            for t in &toks[k + 1..c] {
                                match t.kind {
                                    Tk::Open => depth += 1,
                                    Tk::Close => depth -= 1,
                                    Tk::Comma if depth == 0 => {
                                        push(&mut item);
                                        continue;
                                    }
                                    _ => {}
                                }
                                item.push(t);
                            }
                            push(&mut item);
                        }
                    }
                    What::Change { verb: kind, target, cols }
                }
                "UPDATE" => {
                    let (target, k) = name_at(at + 1);
                    // SET a = …, b = …: the columns set.
                    let mut cols = Vec::new();
                    if let Some(s) = (k..toks.len()).find(|&j| up(j) == "SET") {
                        let mut depth = 0;
                        for j in s + 1..toks.len() {
                            match toks[j].kind {
                                Tk::Open => depth += 1,
                                Tk::Close => depth -= 1,
                                _ if depth == 0 && matches!(up(j).as_str(), "WHERE" | "FROM" | "RETURNING") => break,
                                Tk::Op if depth == 0 && toks[j].text(sql) == "=" => {
                                    if let Some(n) = toks.get(j - 1).filter(|t| matches!(t.kind, Tk::Word | Tk::Quoted | Tk::Keyword)) {
                                        let n = n.text(sql).to_string();
                                        let ty = rel_cols(&target).into_iter().find(|(c, _)| unq(c).eq_ignore_ascii_case(&unq(&n))).map(|x| x.1).unwrap_or_default();
                                        cols.push((n, ty));
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    What::Change { verb: "UPDATE".into(), target, cols }
                }
                "DELETE" | "MERGE" | "TRUNCATE" | "DROP" | "ALTER" => {
                    let mut k = at + 1;
                    while matches!(up(k).as_str(), "FROM" | "INTO" | "TABLE" | "VIEW" | "IF" | "EXISTS" | "ONLY") {
                        k += 1;
                    }
                    let (target, _) = name_at(k);
                    if target.is_empty() {
                        return What::Other { title: first_line() };
                    }
                    What::Change { verb: verb.clone(), target, cols: Vec::new() }
                }
                _ => What::Other { title: first_line() },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Items found by id after they're added, moved in the list, taken
    /// out; a copy finds its own.
    #[test]
    fn items_found_by_id() {
        let mut b = Board::new("b");
        let ids: Vec<u64> = (0..50).map(|k| entity(&mut b, k as f32 * 200.0, &["a"])).collect();
        for (k, id) in ids.iter().enumerate() {
            assert_eq!(b.item(*id).unwrap().rect[0], k as f32 * 200.0);
        }
        b.items.reverse();
        assert_eq!(b.item(ids[3]).unwrap().rect[0], 600.0);
        b.remove(&[ids[3], ids[10]]);
        assert!(b.item(ids[3]).is_none());
        assert_eq!(b.item(ids[11]).unwrap().rect[0], 2200.0);
        let c = b.clone();
        assert_eq!(c.item(ids[12]).unwrap().id, ids[12]);
        b.item_mut(ids[12]).unwrap().rect[0] = 1.0;
        assert_eq!(b.item(ids[12]).unwrap().rect[0], 1.0);
        assert_eq!(c.item(ids[12]).unwrap().rect[0], 2400.0);
    }

    /// A field's row: as `rows` has it, folded or not.
    #[test]
    fn field_rows_as_shown() {
        let mut b = Board::new("b");
        let id = entity(&mut b, 0.0, &["a", "b", "c", "d", "e"]);
        let it = b.item_mut(id).unwrap();
        for (hidden, open) in [(vec![], false), (vec!["b", "d"], false), (vec!["b", "d"], true), (vec!["a", "b", "c", "d", "e"], true)] {
            it.fold.hidden = hidden.iter().map(|s| s.to_string()).collect();
            it.fold.open = open;
            let rows = it.rows();
            for f in 0..5 {
                let k = rows.iter().position(|r| *r == Row::Field(f)).or_else(|| rows.iter().position(|r| matches!(r, Row::Tail(_)))).unwrap();
                assert_eq!(it.field_y(f), it.row_y(k), "{hidden:?} {open} {f}");
                assert_eq!(it.anchor(At::default(), Some(f)).unwrap().1, Some(it.row_y(k)));
                assert_eq!(it.anchors()[0].rows[f], it.row_y(k));
            }
        }
    }

    /// Steps back of a big board: fewer kept (each a copy of it).
    #[test]
    fn fewer_steps_of_a_big_board() {
        let mut o = Open::new(Board::new("b"));
        for _ in 0..10_000 {
            o.board.add(Rect::from_min_size(Pos2::ZERO, Vec2::splat(10.0)), [1, 2, 3], Kind::Text { text: String::new(), size: 16.0 });
        }
        for k in 0..30 {
            o.board.items[0].rect[0] = k as f32 + 1.0;
            assert!(o.commit());
            assert!(!o.view_only);
        }
        let kept: usize = o.undo.iter().map(|b| b.items.len()).sum();
        assert!(kept <= UNDO_ITEMS && o.undo.len() >= 10, "{} steps, {kept} items", o.undo.len());
        o.board.pan = [5.0, 5.0];
        assert!(o.commit() && o.view_only);
        assert_eq!(o.committed.pan, [5.0, 5.0]);
    }

    fn entity(b: &mut Board, x: f32, fields: &[&str]) -> u64 {
        let fields = fields.iter().map(|f| Field { name: f.to_string(), ..Default::default() }).collect();
        b.add(Rect::from_min_size(Pos2::new(x, 0.0), Vec2::new(160.0, 10.0)), [92, 140, 230], Kind::Entity { name: "t".into(), fields, note: String::new() })
    }

    #[test]
    fn items_links_and_steps() {
        let mut b = Board::new("b");
        let a = entity(&mut b, 0.0, &["id", "name"]);
        let c = entity(&mut b, 400.0, &["id", "a_id"]);
        // As tall as its rows.
        assert_eq!(b.item(a).unwrap().rect[3], HEAD_H + 2.0 * ROW_H + 6.0);
        // A field's row by its height; a link from it leaves at the side facing the other.
        let it = b.item(c).unwrap();
        assert_eq!(it.anchor_at(Pos2::new(it.rect[0] + 5.0, it.row_y(1))), (At::default(), Some(1)));
        assert_eq!(it.anchor_at(Pos2::new(it.rect[0] + 5.0, it.rect[1] + 2.0)), (At::default(), None));
        let id = b.take_id();
        b.links.push(Link { id, from: c, to: a, from_field: Some(1), to_field: Some(0), label: String::new(), color: [0, 0, 0], style: LineStyle::default(), from_at: At::default(), to_at: At::default() });
        let v = b.link_path(&b.links[0]).unwrap();
        let (p, q) = (v[0], *v.last().unwrap());
        assert_eq!(p.x, 400.0);
        assert_eq!(q.x, 160.0);
        assert_eq!(p.y, b.item(c).unwrap().row_y(1));
        // Out sideways from each row, along x and y only: one step across.
        assert_eq!(v.len(), 4, "{v:?}");
        assert!(v[1].y == p.y && v[1].x < p.x && v[2].x == v[1].x && v[2].y == q.y, "{v:?}");
        // One under the other: both out at the right, round the farther edge.
        b.item_mut(c).unwrap().rect[0] = 0.0;
        b.item_mut(c).unwrap().rect[1] = 300.0;
        let v = b.link_path(&b.links[0]).unwrap();
        assert_eq!(v.len(), 4, "{v:?}");
        assert!((v[1].x > 160.0 || v[1].x < 0.0) && v[1].x == v[2].x, "{v:?}");
        assert_eq!(dist_to_segment(Pos2::new(v[1].x, 200.0), v[1], v[2]), 0.0);
        b.item_mut(c).unwrap().rect[0] = 400.0;
        b.item_mut(c).unwrap().rect[1] = 0.0;
        // The top one is hit; taking it out takes its links.
        assert_eq!(b.hit(Pos2::new(410.0, 10.0), 0.0), Some(c));
        b.remove(&[c]);
        assert!(b.links.is_empty());
        // A stroke: hit near its line only; moved with its points.
        let s = b.add(Rect::from_min_max(Pos2::new(0.0, 200.0), Pos2::new(100.0, 300.0)), [0, 0, 0], Kind::Stroke { points: vec![[0.0, 200.0], [100.0, 300.0]], width: 2.0 });
        assert_eq!(b.hit(Pos2::new(50.0, 250.0), 2.0), Some(s));
        assert_eq!(b.hit(Pos2::new(90.0, 210.0), 2.0), None);
        b.item_mut(s).unwrap().shift(Vec2::new(10.0, 0.0));
        assert!(matches!(&b.item(s).unwrap().kind, Kind::Stroke { points, .. } if points[0] == [10.0, 200.0]));
    }

    /// Links go round what's between, along x and y only; backgrounds and
    /// frames round an end don't count.
    #[test]
    fn links_routed_round_things() {
        let mut b = Board::new("b");
        let a = entity(&mut b, 0.0, &["id"]);
        let c = entity(&mut b, 500.0, &["a_id"]);
        let id = b.take_id();
        b.links.push(Link { id, from: c, to: a, from_field: Some(0), to_field: Some(0), label: String::new(), color: [0, 0, 0], style: LineStyle::default(), from_at: At::default(), to_at: At::default() });
        let flat = |v: &[Pos2]| v.windows(2).all(|w| w[0].x == w[1].x || w[0].y == w[1].y);
        // Nothing between: straight across.
        assert_eq!(b.link_path(&b.links[0]).unwrap().len(), 2);
        // A background under both and a frame round the first: still straight.
        b.add(Rect::from_min_size(Pos2::new(-100.0, -100.0), Vec2::new(900.0, 400.0)), [0, 0, 0], Kind::Zone { title: String::new(), pattern: Pattern::default() });
        b.add(Rect::from_min_size(Pos2::new(-40.0, -40.0), Vec2::new(260.0, 200.0)), [0, 0, 0], Kind::Frame { shape: Shape::Rect, text: String::new(), fill: false });
        assert_eq!(b.link_path(&b.links[0]).unwrap().len(), 2, "{:?}", b.link_path(&b.links[0]));
        // A shape between: round it.
        let wall = b.add(Rect::from_min_size(Pos2::new(300.0, -60.0), Vec2::new(80.0, 200.0)), [0, 0, 0], Kind::Frame { shape: Shape::Rect, text: String::new(), fill: true });
        let v = b.link_path(&b.links[0]).unwrap();
        let r = b.item(wall).unwrap().rect();
        assert!(flat(&v) && v.len() > 2, "{v:?}");
        assert!(v.windows(2).all(|w| !Rect::from_two_pos(w[0], w[1]).intersects(r.shrink(1.0))), "{v:?}");
    }

    fn what(sql: &str, d: Dialect) -> What {
        let rels = vec![Relation { schema: "public".into(), name: "orders".into(), cols: vec![("id".into(), "int".into()), ("total".into(), "numeric".into()), ("note".into(), "text".into())], ..Default::default() }];
        what_of(sql, d, &rels)
    }

    #[test]
    fn statements_drawn_by_what_they_are() {
        let pg = Dialect::Postgres;
        // A query: its columns, * opened up, an expression as written.
        match what("with t as (select id, total from orders) select t.*, count(*), 1 + 2 as three from t", pg) {
            What::Query { cols, .. } => assert_eq!(cols.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["id", "total", "count(*)", "three"]),
            w => panic!("{w:?}"),
        }
        // INSERT … SELECT: from the query into the table.
        match what("insert into archive (id, sum) select id, total from orders where total > 0", pg) {
            What::Insert { target, cols, source: Some((from, src)), .. } => {
                assert_eq!(target, "archive");
                assert_eq!(cols.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["id", "sum"]);
                assert_eq!(from, "orders");
                assert_eq!(src.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["id", "total"]);
            }
            w => panic!("{w:?}"),
        }
        // VALUES: its rows counted; the table's own columns when none listed.
        match what("insert into orders values (1, 2, 'a'), (2, 3, 'b')", pg) {
            What::Insert { source: None, values: 2, cols, target, .. } => assert_eq!(cols.len(), 3, "{target:?}"),
            w => panic!("{w:?}"),
        }
        assert!(matches!(what("create table big as select * from orders", pg), What::Insert { verb, cols, .. } if verb == "CREATE TABLE" && cols.len() == 3));
        assert!(matches!(what("create table t (id int primary key, name text, constraint c check (id > 0))", pg), What::Change { cols, .. } if cols == vec![("id".to_string(), "int".to_string()), ("name".to_string(), "text".to_string())]));
        assert!(matches!(what("update shop.orders o set note = 'x', total = total * 2 where id = 1", pg), What::Change { verb, target, cols } if verb == "UPDATE" && target == "shop.orders" && cols.len() == 2));
        assert!(matches!(what("delete from orders where id = 1", pg), What::Change { verb, .. } if verb == "DELETE"));
        assert!(matches!(what("declare\n  n number;\nbegin\n  null;\nend;", Dialect::Oracle), What::Code { .. }));
        assert!(matches!(what("do $$ begin perform 1; end $$", pg), What::Code { .. }));
        assert!(matches!(what("CREATE TABLE db.t ON CLUSTER c (id UInt64, d Date) ENGINE = MergeTree ORDER BY id", Dialect::ClickHouse), What::Change { cols, .. } if cols.len() == 2));
        // A table the script makes: its columns known further on.
        let parts = parts_of(&[(false, "create table t (id int, name text);\ninsert into t select 1, 'a';\nupdate t set name = 'b';\nselect * from t;".into())], pg, &[]);
        assert!(matches!(&parts[1].what, What::Insert { cols, .. } if cols.len() == 2), "{:?}", parts[1].what);
        assert!(matches!(&parts[2].what, What::Change { cols, .. } if cols == &vec![("name".to_string(), "text".to_string())]), "{:?}", parts[2].what);
        assert!(matches!(&parts[3].what, What::Query { cols, .. } if cols.len() == 2), "{:?}", parts[3].what);
        // A notebook's cells: markdown as notes, statements split.
        let parts = parts_of(&[(true, "# Hi".into()), (false, "select 1 a;\nselect 2 b;".into())], pg, &[]);
        assert_eq!(parts.len(), 3);
        assert_eq!(parts.iter().map(|p| p.cell).collect::<Vec<_>>(), [0, 1, 1]);
    }

    #[test]
    fn notebooks_and_workspaces_laid_out() {
        let parts = parts_of(&[(false, "select 1 a;\nselect 1 a, 2 b;\ninsert into t select 1 x;".into())], Dialect::Postgres, &[]);
        let snap = Snap { tab: "t".into(), title: "s".into(), cell: None, parts };
        let mut b = Board::new("b");
        let mut it = Item { id: 0, rect: [0.0, 0.0, 10.0, 10.0], color: [0, 0, 0], kind: Kind::Notebook { snap: snap.clone(), note: String::new() }, fold: Fold::default() };
        it.rect[2] = it.natural_w();
        let id = b.add(it.rect(), [0, 0, 0], it.kind.clone());
        let it = b.item(id).unwrap();
        let inside = it.inside();
        assert_eq!(inside.parts.len(), 3);
        // Inside the frame, none over another.
        for (i, (_, _, r)) in inside.parts.iter().enumerate() {
            assert!(it.rect().contains_rect(*r), "{r:?} in {:?}", it.rect());
            for (_, _, q) in &inside.parts[i + 1..] {
                assert!(!r.intersects(*q), "{r:?} {q:?}");
            }
        }
        // A workspace of three such tabs: their frames apart, inside it.
        let ws = Kind::Workspace { ws: "w".into(), name: "W".into(), tabs: vec![snap.clone(), snap.clone(), snap], note: String::new() };
        let mut it = Item { id: 0, rect: [0.0, 0.0, 10.0, 10.0], color: [0, 0, 0], kind: ws, fold: Fold::default() };
        it.rect[2] = it.natural_w().min(900.0);
        it.rect[3] = it.natural_h().unwrap();
        let inside = it.inside();
        assert_eq!(inside.subs.len(), 3);
        for (i, (_, r)) in inside.subs.iter().enumerate() {
            assert!(it.rect().contains_rect(*r), "{r:?} in {:?}", it.rect());
            for (_, q) in &inside.subs[i + 1..] {
                assert!(!r.intersects(*q), "{r:?} {q:?}");
            }
        }
        // A query alone: just its table, its columns linkable rows.
        let one = Snap { tab: "t".into(), title: "q".into(), cell: None, parts: parts_of(&[(false, "select 1 a, 2 b".into())], Dialect::Postgres, &[]) };
        let it = Item { id: 0, rect: [0.0, 0.0, PART_W, 10.0], color: [0, 0, 0], kind: Kind::Notebook { snap: one, note: String::new() }, fold: Fold::default() };
        assert_eq!(it.row_count(), 2);
        assert_eq!(it.natural_h(), Some(table_h(2)));
    }

    #[test]
    fn older_boards_read() {
        let old = r#"{"id":"x","name":"b","items":[{"id":1,"rect":[0,0,340,100],"color":[1,2,3],"kind":{"Notebook":{"tab":"t1","title":"Скрипт 1","cells":[{"md":false,"text":"DECLARE\n  n NUMBER;\nBEGIN\n  NULL;\nEND;"},{"md":false,"text":"select a, b from t"}],"flow":false,"note":"n"}}}],"links":[],"pan":[0,0],"zoom":1,"next":2}"#;
        let b = parse(old).expect("read");
        match &b.items[0].kind {
            Kind::Notebook { snap, note } => {
                assert_eq!((snap.tab.as_str(), snap.title.as_str(), note.as_str()), ("t1", "Скрипт 1", "n"));
                assert!(matches!(snap.parts[0].what, What::Code { .. }));
                assert!(matches!(&snap.parts[1].what, What::Query { cols, .. } if cols.len() == 2));
            }
            k => panic!("{k:?}"),
        }
    }

    #[test]
    fn many_things_laid_out_squarish() {
        let sql: String = (0..12).map(|i| format!("select {i} a, 2 b, 3 c;\n")).collect();
        let snap = Snap { tab: "t".into(), title: "s".into(), cell: None, parts: parts_of(&[(false, sql)], Dialect::Postgres, &[]) };
        for kind in [Kind::Notebook { snap: snap.clone(), note: String::new() }, Kind::Workspace { ws: "w".into(), name: "W".into(), tabs: vec![snap; 9], note: String::new() }] {
            let mut it = Item { id: 0, rect: [0.0, 0.0, 10.0, 10.0], color: [0, 0, 0], kind, fold: Fold::default() };
            it.rect[2] = it.natural_w();
            let (w, h) = (it.rect[2], it.natural_h().unwrap());
            assert!((0.7..2.4).contains(&(w / h)), "{w} × {h}");
        }
    }

    #[test]
    fn notes_head_their_statements() {
        let cells = vec![(true, "# Sales\nWhat was sold, by month".to_string()), (false, "select 1 a;\nselect 2 b;\nselect 3 c;".to_string()), (true, "## Returns".to_string()), (false, "select 4 d;".to_string())];
        let parts = parts_of(&cells, Dialect::Postgres, &[]);
        let w = parts_width(&parts);
        let (r, _) = lay_parts(&parts, w);
        // Each note across the top of its section, its statements under it.
        assert_eq!(r[0].width(), w);
        for k in 1..4 {
            assert!(r[k].top() >= r[0].bottom(), "{:?} under {:?}", r[k], r[0]);
            assert!(r[k].bottom() <= r[4].top(), "{:?} above {:?}", r[k], r[4]);
        }
        assert!(r[5].top() >= r[4].bottom());
        // The three side by side (about square), not in a column.
        assert_eq!(r[1].top(), r[2].top());
    }

    #[test]
    fn lines_and_zones() {
        let mut b = Board::new("b");
        let l = b.add(Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(100.0, 0.0)), [0, 0, 0], Kind::Line { a: [0.0, 0.0], b: [100.0, 0.0], style: LineStyle::default(), label: String::new() });
        assert_eq!(b.hit(Pos2::new(50.0, 2.0), 1.0), Some(l));
        b.item_mut(l).unwrap().set_end(true, Pos2::new(100.0, 80.0));
        assert_eq!(b.item(l).unwrap().rect, [0.0, 0.0, 100.0, 80.0]);
        // A zone goes under the rest; hit by its title or edge only.
        let z = b.add(Rect::from_min_size(Pos2::new(200.0, 0.0), Vec2::new(300.0, 300.0)), [0, 0, 0], Kind::Zone { title: "z".into(), pattern: Pattern::Dots });
        assert_eq!(b.items[0].id, z);
        assert_eq!(b.hit(Pos2::new(350.0, 10.0), 0.0), Some(z));
        assert_eq!(b.hit(Pos2::new(350.0, 150.0), 0.0), None);
        assert_eq!(b.hit(Pos2::new(203.0, 150.0), 0.0), Some(z));
    }

    #[test]
    fn undo_redo_and_view() {
        let mut o = Open::new(Board::new("b"));
        o.board.add(Rect::from_min_size(Pos2::ZERO, Vec2::splat(50.0)), [1, 2, 3], Kind::Text { text: "x".into(), size: 16.0 });
        let _ = o.commit();
        assert_eq!(o.undo.len(), 1);
        // Pan and zoom: kept, but not a step.
        o.board.zoom = 2.0;
        let _ = o.commit();
        assert_eq!(o.undo.len(), 1);
        assert!(o.undo());
        assert!(o.board.items.is_empty());
        assert_eq!(o.board.zoom, 2.0, "the view stays");
        assert!(o.redo());
        assert_eq!(o.board.items.len(), 1);
        // A board as JSON and back.
        let s = serde_json::to_string(&o.board).unwrap();
        assert_eq!(serde_json::from_str::<Board>(&s).unwrap(), o.board);
    }

    fn table(b: &mut Board, x: f32, name: &str, fields: &[(&str, bool)]) -> u64 {
        let fields = fields.iter().map(|(f, k)| Field { name: f.to_string(), key: *k, ..Default::default() }).collect();
        b.add(Rect::from_min_size(Pos2::new(x, 0.0), Vec2::new(200.0, 10.0)), [1, 2, 3], Kind::Entity { name: name.into(), fields, note: String::new() })
    }

    /// Links by names: a key subs_id ↔ subs_id, main_subs_id, subs_subs_id;
    /// never a key named id; off for a table; one hidden.
    #[test]
    fn links_guessed_by_names() {
        let mut b = Board::new("b");
        let subs = table(&mut b, 0.0, "subs", &[("subs_id", true), ("name", false)]);
        let pay = table(&mut b, 400.0, "pay", &[("pay_id", true), ("main_subs_id", false), ("subs_subs_id", false), ("subs_id", false), ("amount", false)]);
        let users = table(&mut b, 800.0, "users", &[("id", true), ("name", false)]);
        let _orders = table(&mut b, 1200.0, "orders", &[("id", true), ("users_id", false), ("user_id", false), ("pay_id", false)]);
        let names = |b: &Board| {
            let mut v: Vec<(u64, String, u64)> = b.auto_links().iter().map(|l| (l.from, b.item(l.from).unwrap().field_names().unwrap()[l.from_field.unwrap()].to_string(), l.to)).collect();
            v.sort();
            v
        };
        let got = names(&b);
        assert!(got.contains(&(pay, "main_subs_id".into(), subs)) && got.contains(&(pay, "subs_subs_id".into(), subs)) && got.contains(&(pay, "subs_id".into(), subs)), "{got:?}");
        // A key named id: nothing guessed by it.
        assert!(!got.iter().any(|g| g.2 == users), "{got:?}");
        // orders.pay_id → pay (pay_id is its key).
        assert!(got.iter().any(|g| g.1 == "pay_id" && g.2 == pay), "{got:?}");
        assert_eq!(got.len(), 4, "{got:?}");
        // One hidden; a table without them; the switch off.
        let key = b.auto_links()[0].key.clone();
        b.hidden_auto.push(key.clone());
        assert!(!b.auto_links().iter().any(|l| l.key == key));
        b.hidden_auto.clear();
        b.item_mut(subs).unwrap().fold.no_auto = true;
        assert_eq!(names(&b).len(), 1);
        b.item_mut(subs).unwrap().fold.no_auto = false;
        b.name_links = false;
        assert!(b.auto_links().is_empty());
        // A link drawn by hand between the same fields: not guessed again.
        b.name_links = true;
        let id = b.take_id();
        b.links.push(Link { id, from: pay, to: subs, from_field: Some(1), to_field: Some(0), label: String::new(), color: [0, 0, 0], style: LineStyle::default(), from_at: At::default(), to_at: At::default() });
        assert_eq!(names(&b).len(), 3);
    }

    /// Foreign keys between database tables: field to field.
    #[test]
    fn links_from_foreign_keys() {
        let mut b = Board::new("b");
        let obj = |name: &str, cols: &[&str], keys: Vec<Constraint>| Kind::Object { conn: "c".into(), path: vec!["s".into(), "tables".into(), name.into()], obj: ObjKind::Table, name: name.into(), cols: cols.iter().map(|c| (c.to_string(), String::new())).collect(), note: String::new(), keys, keys_seen: true };
        let pk = |t: &str| Constraint { schema: "s".into(), table: t.into(), name: "pk".into(), cols: vec!["id".into()], ..Default::default() };
        let cust = b.add(Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 10.0)), [0, 0, 0], obj("customers", &["id", "name"], vec![pk("customers")]));
        let fk = Constraint { schema: "s".into(), table: "orders".into(), name: "orders_customer_fk".into(), cols: vec!["customer_id".into()], ref_schema: "s".into(), ref_table: "customers".into(), ref_cols: vec!["id".into()] };
        let ord = b.add(Rect::from_min_size(Pos2::new(400.0, 0.0), Vec2::new(200.0, 10.0)), [0, 0, 0], obj("orders", &["id", "total", "customer_id"], vec![pk("orders"), fk]));
        let v = b.auto_links();
        assert_eq!(v.len(), 1, "{v:?}");
        assert_eq!((v[0].from, v[0].from_field, v[0].to, v[0].to_field, v[0].fk), (ord, Some(2), cust, Some(0), true));
        assert_eq!(b.item(ord).unwrap().fk_fields(), vec![2]);
        b.fk_links = false;
        assert!(b.auto_links().is_empty());
    }

    /// Fields folded into the tail: links to them end at it; it opens.
    #[test]
    fn fields_folded_into_the_tail() {
        let mut b = Board::new("b");
        let id = table(&mut b, 0.0, "t", &[("a", true), ("b", false), ("c", false), ("d", false)]);
        let it = b.item_mut(id).unwrap();
        it.fold.hidden = vec!["b".into(), "c".into()];
        assert_eq!(it.rows(), vec![Row::Field(0), Row::Field(3), Row::Tail(2)]);
        assert_eq!(it.field_y(3), it.row_y(1));
        assert_eq!(it.field_y(1), it.row_y(2), "a hidden one: at the tail");
        assert_eq!(it.field_at(it.row_y(1)), Some(3));
        assert_eq!(it.field_at(it.row_y(2)), None);
        assert!(it.tail_rect().unwrap().contains(Pos2::new(50.0, it.row_y(2))));
        it.fold.open = true;
        assert_eq!(it.rows(), vec![Row::Field(0), Row::Field(3), Row::Tail(2), Row::Field(1), Row::Field(2)]);
        b.fit_heights();
        assert_eq!(b.item(id).unwrap().rect[3], HEAD_H + 5.0 * ROW_H + 6.0);
    }

    /// On the grid: places on its points, sizes its multiples.
    #[test]
    fn snapped_to_the_grid() {
        let mut b = Board::new("b");
        b.add(Rect::from_min_size(Pos2::new(13.0, 30.0), Vec2::new(170.0, 95.0)), [0, 0, 0], Kind::Frame { shape: Shape::Rect, text: String::new(), fill: true });
        table(&mut b, 405.0, "t", &[("a", true)]);
        b.snap = true;
        b.snap_all();
        for it in &b.items {
            for v in it.rect {
                assert_eq!(v % GRID, 0.0, "{:?}", it.rect);
            }
        }
        assert_eq!(b.items[0].rect, [24.0, 24.0, 192.0, 96.0]);
    }

    #[test]
    fn linked_tables_ordered_together() {
        // 0–3, 3–4 linked; 1, 2 alone.
        let o = order_by_links(5, &[(0, 3), (4, 3)]);
        assert_eq!(o, vec![3, 0, 4, 1, 2]);
    }

    #[test]
    fn keys_grouped() {
        let r = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let k = crate::db::group_keys(vec![r(&["p", "s", "t", "pk", "a", "", "", ""]), r(&["p", "s", "t", "pk", "b", "", "", ""]), r(&["f", "s", "t", "fk", "c", "s", "u", "x"])]);
        assert_eq!(k.len(), 2);
        assert_eq!(k[0].cols, ["a", "b"]);
        assert!(k[1].is_fk() && k[1].ref_cols == ["x"]);
    }
}

