//! Dashboards: tiles on an invisible grid, each showing what one query
//! gives (a tab's or a notebook cell's single SELECT) as a chart, a
//! number or a table, refreshed on its own interval. Tiles stack like
//! Tetris: whatever a tile is put over moves down, everything rises as
//! far up as it can.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::Rgb;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Dash {
    pub id: String,
    pub name: String,
    /// The grid's cell (pixels at 100%).
    pub cell: f32,
    /// Columns across (the width is shared out among them).
    pub cols: i32,
    pub tiles: Vec<Tile>,
    pub next: u64,
    /// The notebook (tab id) its tiles' queries made by the model are kept
    /// in ("": none yet).
    pub notebook: String,
}

impl Default for Dash {
    fn default() -> Self {
        Self { id: crate::db::new_id(), name: String::new(), cell: 70.0, cols: 12, tiles: Vec::new(), next: 1, notebook: String::new() }
    }
}

/// What a tile's query comes from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    /// The tab (its id); empty: none picked yet.
    pub tab: String,
    /// A notebook's cell in it (its id); none: the tab's whole text.
    pub cell: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Chart {
    /// One value, big (the first row's; a second row: the change since).
    Number,
    Table,
    #[default]
    Line,
    Area,
    Bars,
    /// Bars of each X stacked.
    Stacked,
    /// Bars lying (labels down the left).
    HBars,
    Pie,
    Donut,
    Scatter,
    /// One value on an arc from the least to the most.
    Gauge,
    /// Rows × columns of colour: X, Y and a value.
    Heatmap,
}

impl Chart {
    pub const ALL: [Chart; 12] = [Chart::Line, Chart::Area, Chart::Bars, Chart::Stacked, Chart::HBars, Chart::Scatter, Chart::Pie, Chart::Donut, Chart::Number, Chart::Gauge, Chart::Heatmap, Chart::Table];

    pub fn name(self) -> &'static str {
        use crate::i18n::t;
        match self {
            Chart::Number => t("Число", "Number"),
            Chart::Table => t("Таблица", "Table"),
            Chart::Line => t("Линии", "Lines"),
            Chart::Area => t("Области", "Areas"),
            Chart::Bars => t("Столбцы", "Bars"),
            Chart::Stacked => t("Столбцы стопкой", "Stacked bars"),
            Chart::HBars => t("Полосы", "Horizontal bars"),
            Chart::Pie => t("Круг", "Pie"),
            Chart::Donut => t("Кольцо", "Donut"),
            Chart::Scatter => t("Точки", "Scatter"),
            Chart::Gauge => t("Шкала", "Gauge"),
            Chart::Heatmap => t("Тепловая карта", "Heatmap"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tile {
    pub id: u64,
    /// Place and size in grid cells.
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// Its own title (empty: the source's name).
    pub title: String,
    pub source: Source,
    pub chart: Chart,
    /// Refreshed every so many seconds (0: only by hand and on opening).
    pub every: u32,
    /// X's column by name (empty: guessed).
    pub x_col: String,
    /// The values' columns by name (none: every numeric one).
    pub y_cols: Vec<String>,
    /// The gauge's range (None: 0 and the value's next round number).
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// The first series' colour (None: the usual).
    pub color: Option<Rgb>,
    /// Colours of its own by series (a column's name) or slice (a label).
    pub colors: std::collections::BTreeMap<String, Rgb>,
    /// A pie's slices: by rows (labels and a value column) or by columns
    /// (each ticked column one slice, its values summed).
    pub slices: Slices,
    /// A heatmap's rows' column (empty: guessed).
    pub y_col: String,
    /// Its query made or changed by the AI while it may not run queries:
    /// not run till the user does so.
    pub held: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Slices {
    /// By columns when there's one row, else by rows.
    #[default]
    Auto,
    Rows,
    Columns,
}

impl Default for Tile {
    fn default() -> Self {
        Self { id: 0, x: 0, y: 0, w: 4, h: 3, title: String::new(), source: Source::default(), chart: Chart::default(), every: 0, x_col: String::new(), y_cols: Vec::new(), min: None, max: None, color: None, colors: Default::default(), slices: Slices::Auto, y_col: String::new(), held: false }
    }
}

impl Tile {
    fn overlaps(&self, o: &Tile) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
}

/// Sizes a tile may take (cells).
pub const MIN_W: i32 = 1;
pub const MIN_H: i32 = 1;

impl Dash {
    pub fn new(name: &str) -> Self {
        Self { name: name.to_string(), ..Default::default() }
    }

    pub fn tile(&self, id: u64) -> Option<&Tile> {
        self.tiles.iter().find(|t| t.id == id)
    }

    pub fn tile_mut(&mut self, id: u64) -> Option<&mut Tile> {
        self.tiles.iter_mut().find(|t| t.id == id)
    }

    /// A new tile, `w`×`h`, at the first place it fits (top first); its id.
    pub fn add(&mut self, mut t: Tile) -> u64 {
        t.id = self.next;
        self.next += 1;
        t.w = t.w.clamp(MIN_W, self.cols.max(1));
        t.h = t.h.max(MIN_H);
        let (x, y) = self.free_place(t.w, t.h);
        (t.x, t.y) = (x, y);
        let id = t.id;
        self.tiles.push(t);
        id
    }

    /// The first place (row by row from the top) a `w`×`h` tile fits.
    pub fn free_place(&self, w: i32, h: i32) -> (i32, i32) {
        let cols = self.cols.max(1);
        for y in 0.. {
            for x in 0..=(cols - w).max(0) {
                let t = Tile { x, y, w, h, ..Default::default() };
                if !self.tiles.iter().any(|o| o.overlaps(&t)) {
                    return (x, y);
                }
            }
        }
        unreachable!()
    }

    /// Tile `id` put at (x, y), sized w×h (kept inside the columns): those
    /// it now covers moved down out of its way, then everything risen as
    /// far as it goes.
    pub fn place(&mut self, id: u64, x: i32, y: i32, w: i32, h: i32) {
        let cols = self.cols.max(1);
        let Some(k) = self.tiles.iter().position(|t| t.id == id) else { return };
        {
            let t = &mut self.tiles[k];
            t.w = w.clamp(MIN_W, cols);
            t.h = h.max(MIN_H);
            t.x = x.clamp(0, cols - t.w);
            t.y = y.max(0);
        }
        self.push_down(id);
        self.rise(Some(id));
    }

    /// Whatever overlaps tile `id` moved down below it; theirs in turn.
    fn push_down(&mut self, id: u64) {
        let mut todo = vec![id];
        let mut guard = 0;
        while let Some(m) = todo.pop() {
            guard += 1;
            if guard > 10_000 {
                break;
            }
            let Some(mt) = self.tile(m).cloned() else { continue };
            for k in 0..self.tiles.len() {
                let o = &self.tiles[k];
                if o.id != m && o.overlaps(&mt) {
                    self.tiles[k].y = mt.y + mt.h;
                    todo.push(self.tiles[k].id);
                }
            }
        }
    }

    /// Every tile risen as far up as nothing stops it (top ones first;
    /// `held`: the one being placed, risen too but first in its column).
    pub fn rise(&mut self, held: Option<u64>) {
        let mut order: Vec<usize> = (0..self.tiles.len()).collect();
        order.sort_by_key(|&k| (self.tiles[k].y, Some(self.tiles[k].id) != held, self.tiles[k].x));
        for k in order {
            while self.tiles[k].y > 0 {
                let mut up = self.tiles[k].clone();
                up.y -= 1;
                if self.tiles.iter().enumerate().any(|(j, o)| j != k && o.overlaps(&up)) {
                    break;
                }
                self.tiles[k].y -= 1;
            }
        }
        // (Risen in the wrong order, two may meet: pushed apart again.)
        let ids: Vec<u64> = self.tiles.iter().map(|t| t.id).collect();
        for id in ids {
            self.push_down(id);
        }
    }

    /// Fewer or more columns: tiles kept inside them.
    pub fn set_cols(&mut self, cols: i32) {
        self.cols = cols.clamp(2, 48);
        for t in &mut self.tiles {
            t.w = t.w.min(self.cols);
            t.x = t.x.min(self.cols - t.w);
        }
        let ids: Vec<u64> = self.tiles.iter().map(|t| t.id).collect();
        for id in ids {
            self.push_down(id);
        }
        self.rise(None);
    }

    /// Rows the tiles take.
    pub fn rows(&self) -> i32 {
        self.tiles.iter().map(|t| t.y + t.h).max().unwrap_or(0)
    }
}

/// The run key a tile's results go to.
pub fn key(dash: &str, tile: u64) -> String {
    format!("dash:{dash}:{tile}")
}


/// A source's query, checked: exactly one statement, and it reads (a
/// SELECT, a WITH…, VALUES, SHOW…). Err: why not.
pub fn one_select(text: &str, d: crate::sql::Dialect) -> Result<String, String> {
    use crate::i18n::t;
    let stmts: Vec<String> = crate::sql::split(text, d, false).into_iter().map(|r| crate::sql::runnable(&text[r], d)).filter(|s| !s.trim().is_empty()).collect();
    match stmts.len() {
        0 => return Err(t("В источнике нет запроса", "The source has no query").to_string()),
        1 => {}
        n => return Err(format!("{} ({n})", t("В источнике должен быть один SELECT, а запросов несколько", "The source must hold one SELECT, it has several queries"))),
    }
    let s = stmts.into_iter().next().unwrap_or_default();
    let words: Vec<String> = crate::sql::lex::lex(&s, d).into_iter().filter(|tk| matches!(tk.kind, crate::sql::lex::Tk::Keyword | crate::sql::lex::Tk::Word)).map(|tk| tk.text(&s).to_lowercase()).collect();
    let first = words.first().cloned().unwrap_or_default();
    if !matches!(first.as_str(), "select" | "with" | "values" | "show" | "table" | "explain" | "describe" | "desc" | "pragma") {
        return Err(t("Источник должен быть SELECT — изменения данных дашборд не запускает", "The source must be a SELECT: a dashboard runs nothing that changes data").to_string());
    }
    // (A WITH that ends in a change: not either.)
    if first == "with" && words.iter().any(|w| matches!(w.as_str(), "insert" | "update" | "delete" | "merge")) {
        return Err(t("Источник должен быть SELECT — изменения данных дашборд не запускает", "The source must be a SELECT: a dashboard runs nothing that changes data").to_string());
    }
    Ok(s)
}

// Storage: a file each, like boards.

fn dir() -> PathBuf {
    crate::config::data_dir().join("dashboards")
}

fn path_of(id: &str) -> PathBuf {
    dir().join(format!("{id}.json"))
}

pub fn save(d: &Dash) -> std::io::Result<()> {
    crate::config::write_changed(&path_of(&d.id), &serde_json::to_vec_pretty(d).map_err(std::io::Error::other)?)
}

pub fn load(id: &str) -> Option<Dash> {
    serde_json::from_str(&std::fs::read_to_string(path_of(id)).ok()?).ok()
}

/// The dashboards there are: (id, name), by name.
pub fn list() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = std::fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            (p.extension()? == "json").then_some(())?;
            let d: Dash = serde_json::from_str(&std::fs::read_to_string(&p).ok()?).ok()?;
            Some((d.id, d.name))
        })
        .collect();
    v.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
    v
}

/// A tab (or its cell) a dashboard's tile takes its query from.
#[derive(Clone, Debug)]
pub struct Use {
    pub dash: String,
    pub dash_name: String,
    pub cell: Option<String>,
}

/// The dashboards: their list and those open (with when each tile last
/// ran).
#[derive(Default)]
pub struct Dashes {
    pub list: Vec<(String, String)>,
    pub open: HashMap<String, Dash>,
    /// Tiles' last runs (by run key).
    pub ran: HashMap<String, std::time::Instant>,
    /// How long tiles' last runs took (by run key).
    pub took: HashMap<String, std::time::Duration>,
    /// Tabs dashboards take queries from (by tab id).
    pub uses: HashMap<String, Vec<Use>>,
}

impl Dashes {
    pub fn load() -> Self {
        let mut d = Self { list: list(), ..Default::default() };
        d.reindex();
        d
    }

    /// `uses` again, from every dashboard (those open as they are now).
    pub fn reindex(&mut self) {
        let mut uses: HashMap<String, Vec<Use>> = HashMap::new();
        for (id, name) in &self.list {
            let owned;
            let d = match self.open.get(id) {
                Some(d) => d,
                None => match load(id) {
                    Some(d) => {
                        owned = d;
                        &owned
                    }
                    None => continue,
                },
            };
            for t in d.tiles.iter().filter(|t| !t.source.tab.is_empty()) {
                let v = uses.entry(t.source.tab.clone()).or_default();
                if !v.iter().any(|u| u.dash == *id && u.cell == t.source.cell) {
                    v.push(Use { dash: id.clone(), dash_name: name.clone(), cell: t.source.cell.clone() });
                }
            }
        }
        self.uses = uses;
    }

    /// The dashboards a tab's query (`cell`: that cell's; None: any of
    /// it) is on: their names.
    pub fn used_by(&self, tab: &str, cell: Option<&str>) -> Vec<String> {
        let mut v: Vec<String> = self.uses.get(tab).into_iter().flatten().filter(|u| cell.is_none() || u.cell.as_deref() == cell).map(|u| u.dash_name.clone()).collect();
        v.dedup();
        v
    }

    pub fn get(&mut self, id: &str) -> Option<&mut Dash> {
        if !self.open.contains_key(id) {
            let d = load(id)?;
            self.open.insert(id.to_string(), d);
        }
        self.open.get_mut(id)
    }

    pub fn create(&mut self, name: &str) -> String {
        let d = Dash::new(name);
        let id = d.id.clone();
        let _ = save(&d);
        self.open.insert(id.clone(), d);
        self.list = list();
        self.reindex();
        id
    }

    pub fn rename(&mut self, id: &str, name: &str) {
        if let Some(d) = self.get(id) {
            d.name = name.to_string();
            let _ = save(d);
        }
        self.list = list();
        self.reindex();
    }

    pub fn remove(&mut self, id: &str) {
        self.open.remove(id);
        let _ = std::fs::remove_file(path_of(id));
        self.list = list();
        self.reindex();
    }

    pub fn name(&self, id: &str) -> String {
        self.list.iter().find(|(i, _)| i == id).map(|(_, n)| n.clone()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(w: i32, h: i32) -> Tile {
        Tile { w, h, ..Default::default() }
    }

    fn at(d: &Dash, id: u64) -> (i32, i32, i32, i32) {
        let t = d.tile(id).unwrap();
        (t.x, t.y, t.w, t.h)
    }

    fn no_overlaps(d: &Dash) {
        for a in &d.tiles {
            for b in &d.tiles {
                assert!(a.id == b.id || !a.overlaps(b), "{a:?} {b:?}");
            }
            assert!(a.x >= 0 && a.x + a.w <= d.cols && a.y >= 0, "{a:?}");
        }
    }

    /// New tiles fill the rows left to right; one put over another
    /// pushes it down; the rest rise into the room left.
    #[test]
    fn tiles_stack_like_tetris() {
        let mut d = Dash::new("d");
        let a = d.add(tile(6, 2));
        let b = d.add(tile(6, 2));
        let c = d.add(tile(12, 3));
        assert_eq!((at(&d, a), at(&d, b), at(&d, c)), ((0, 0, 6, 2), (6, 0, 6, 2), (0, 2, 12, 3)));
        // C over A: A and B pushed under it… then up as far as they go.
        d.place(c, 0, 0, 12, 3);
        no_overlaps(&d);
        assert_eq!(at(&d, c), (0, 0, 12, 3));
        assert_eq!((at(&d, a).1, at(&d, b).1), (3, 3));
        // A made narrow and moved right of nothing: B rises? (both on row 3).
        d.place(a, 0, 3, 3, 2);
        no_overlaps(&d);
        // C taken out: everything rises to the top.
        d.tiles.retain(|t| t.id != c);
        d.rise(None);
        assert_eq!((at(&d, a).1, at(&d, b).1), (0, 0));
        // Fewer columns: kept inside, no overlaps.
        d.set_cols(4);
        no_overlaps(&d);
        assert!(d.tiles.iter().all(|t| t.w <= 4));
    }

    /// Only one reading statement goes.
    #[test]
    fn one_select_only() {
        use crate::sql::Dialect;
        assert_eq!(one_select("select 1 as x", Dialect::Postgres).unwrap().trim(), "select 1 as x");
        assert!(one_select("  -- note\nwith t as (select 1) select * from t;", Dialect::Postgres).is_ok());
        assert!(one_select("select 1; select 2", Dialect::Postgres).is_err());
        assert!(one_select("delete from t", Dialect::Postgres).is_err());
        assert!(one_select("with t as (select 1) delete from x", Dialect::Postgres).is_err());
        assert!(one_select("", Dialect::Postgres).is_err());
    }
}
