//! The script editor: egui's TextEdit with our own layout (colours by
//! token, problems on a red background or underlined, the bracket pair at
//! the cursor), line numbers with the current statement marked beside
//! them, auto-indent, paired brackets and quotes, and the hints popup.

use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use egui::{Color32, FontFamily, FontId, Key, Modifiers, Stroke};

use crate::config::{Palette, Rgb, Settings};
use crate::db::Relation;
use crate::i18n::t;
use crate::i18n::t as tr;
use crate::sql::check::{Issue, Sev};
use crate::sql::complete::{self, Hints};
use crate::sql::lex::{self, Tk};
use crate::sql::{Dialect, statement_at};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    RunStatement,
    RunScript,
    Explain,
    Format,
    Cancel,
    Save,
    Commit,
    Rollback,
    /// Ctrl+click on a name of the database's: open it (a table's
    /// designer, a function's code…).
    Open { schema: Option<String>, name: String, call: bool },
    /// Ctrl+click on a function, operator or keyword the reference knows:
    /// its help (an entry of sql::help), by the pointer.
    Help { entry: usize, at: egui::Pos2 },
    /// Ctrl+click on a SELECT's `*`: the columns it stands for (name,
    /// type, whose), by the pointer; `range` in the editor `editor`'s text,
    /// `qualify`: written with their table's name.
    Star { cols: Vec<(String, String, String)>, range: Range<usize>, editor: egui::Id, qualify: bool, at: egui::Pos2 },
    /// Compare this code (the pick, or the editor's whole text) with
    /// another: a comparison's tab, it on the left.
    Compare(String),
    /// Ctrl+click on a package's function (or its menu): its place in the
    /// other part.
    Part(Range<usize>),
    /// A new snippet of this text (None: the snippets' settings).
    Snippet(Option<String>),
    /// Look at the bytes the tab's object has in the database (letters lost
    /// on the way here may be whole there).
    CheckBytes,
}

/// Text put in place of `range` in an editor's text on its next frame
/// (from outside it: "* → the columns").
pub fn replace_later(ctx: &egui::Context, editor: egui::Id, range: Range<usize>, with: String) {
    ctx.data_mut(|d| d.insert_temp(editor.with("replace-later"), (range, with)));
}

pub struct Popup {
    pub hints: Hints,
    /// The row picked; with `typed_first`, row 0 is the word as typed and
    /// the hints start at 1.
    pub sel: usize,
    pub forced: bool,
    pub typed_first: bool,
    /// The row was chosen by the arrows.
    pub moved: bool,
}

impl Popup {
    /// Rows shown.
    fn rows(&self) -> usize {
        self.hints.items.len() + self.typed_first as usize
    }

    /// The hint a row is (None: the word as typed).
    fn item(&self, row: usize) -> Option<usize> {
        if self.typed_first { row.checked_sub(1) } else { Some(row) }
    }
}

fn wanted_values_id() -> egui::Id {
    egui::Id::new("want-values")
}

/// Columns' values an editor's hints want of the database (schema, table,
/// column), for the app to ask for; taken once a frame.
pub fn take_wanted_values(ctx: &egui::Context) -> Vec<(String, String, String)> {
    ctx.data_mut(|d| d.remove_temp::<Vec<(String, String, String)>>(wanted_values_id())).unwrap_or_default()
}

fn wanted_parts_id() -> egui::Id {
    egui::Id::new("want-parts")
}

/// Partitions an editor's hints want of the database (schema, table),
/// for the app to ask for; taken once a frame.
pub fn take_wanted_parts(ctx: &egui::Context) -> Vec<(String, String)> {
    ctx.data_mut(|d| d.remove_temp::<Vec<(String, String)>>(wanted_parts_id())).unwrap_or_default()
}

/// What an editor keeps between frames.
#[derive(Default)]
pub struct EditorState {
    pub popup: Option<Popup>,
    /// What's likely typed next (shown dimmed at this place; Tab takes it).
    pub ghost: Option<(usize, String)>,
    /// A table's partitions asked for, hinted once they're in.
    parts_wait: Option<(String, String)>,
    /// A column's values asked for, hinted once they're in.
    values_wait: Option<(String, String, String)>,
    /// The card about the name under the pointer.
    pub(crate) hover: crate::card::Hover,
    /// Ctrl+.: what can be done with the query there.
    pub(crate) quick: Option<QuickMenu>,
    /// A snippet put in: its fields, gone through by Tab.
    pub(crate) snip: Option<SnipRun>,
    /// Ctrl+J: the snippets to pick from.
    pub(crate) snip_list: Option<SnipList>,
    /// The lamp: (text, caret, pick's other end) looked at, when, whether
    /// something offers itself.
    lamp: Option<((u64, usize, usize), std::time::Instant, Option<bool>)>,
    /// What may stay on top of a scrolled text, as of a text with such
    /// blocks; and where the lines that do are now.
    sticky: Option<(u64, Vec<crate::sql::sticky::Scope>)>,
    sticky_rect: Option<egui::Rect>,
    /// A long text changed: looked through again once the typing pauses.
    sticky_wait: Option<(u64, std::time::Instant)>,
    /// Those lines' numbers.
    pub(crate) sticky_now: Vec<usize>,
    /// Each with where it's drawn and where its line is.
    #[cfg(test)]
    pub(crate) sticky_at: Vec<(usize, f32, f32)>,
    /// The caret's row's top, on the screen.
    #[cfg(test)]
    pub(crate) caret_top: Option<f32>,
    /// The caret's middle, on the screen.
    #[cfg(test)]
    pub(crate) caret_at: Option<egui::Pos2>,
    /// The pick grown by meaning.
    grown: Grown,
    /// How the statements' last runs went.
    pub ran: crate::ran::Marks,
    job: Option<(u64, LayoutJob)>,
    /// Dimmed words between the text's (UNION sides' names, parameters'),
    /// as of the text with this hash.
    inlays: Option<(u64, Vec<crate::sql::inlay::Inlay>)>,
    /// Those shown in the last layout (not folded away; a parameter's not
    /// while the caret or the mouse is in its call).
    pub(crate) inlays_shown: Vec<crate::sql::inlay::Inlay>,
    /// Calls the mouse is over: their parameters' names hidden (till the
    /// mouse leaves their lines, so the text moved under it stays still).
    hover_calls: Vec<Range<usize>>,
    /// Parameters' names always shown: the caret stands left of the one at
    /// this byte (None: right of it, by its argument; the byte's the same).
    pub(crate) inlay_left: Option<usize>,
    /// Where the mouse was pressed (the caret comes there a frame later).
    inlay_press: Option<egui::Pos2>,
    /// The caret as drawn (its place, its side), and since when: it blinks.
    caret_blink: Option<((usize, bool), f64)>,
    /// The parameters' hint shown while typing in a call.
    pub(crate) sig: Option<crate::sql::inlay::Sig>,
    /// Places the model changed (bytes of `ai_marks_for`): marked till the
    /// text's changed again.
    pub ai_marks: Vec<Range<usize>>,
    pub ai_marks_for: String,
    /// The text's brackets, CASEs and blocks, as of `job`.
    blocks: Vec<crate::sql::bands::Block>,
    /// The rainbow bands as of `job` (painted under the text).
    bands: Vec<(Range<usize>, Color32)>,
    /// On blank lines: (the line's start, from col, to col, colour).
    pub blank_bands: Vec<(usize, usize, usize, Color32)>,
    /// (layout key, block start) → the x its lines' text starts at.
    frame_x: std::collections::HashMap<(u64, usize), f32>,
    /// What can be folded: (its first line's start, its end), as of `job`.
    foldable: Vec<(usize, usize)>,
    /// Folded: the starts of the lines whose blocks are folded.
    pub folds: Vec<usize>,
    /// The caret: where, and since when (for the same-word marks).
    caret_since: Option<(usize, std::time::Instant)>,
    /// The places of the name under the caret, as of a layout key.
    pub(crate) words: Option<Words>,
    /// F2: a name being renamed.
    pub(crate) rename: Option<Rename>,
    /// The name's places are lit now (for the marks by the scroll bar).
    words_lit: bool,
    /// (layout key, byte under the pointer) → its bracket pair.
    hover_pair: Option<(u64, usize, Option<(usize, usize)>)>,
    /// Cursor (bytes) as of the last frame: (primary, secondary).
    pub cursor: Option<(usize, usize)>,
    /// Put the cursor here (bytes) next frame and focus.
    pub goto: Option<usize>,
    /// Pick this (bytes) next frame, focus, and scroll it into sight.
    pub select: Option<(usize, usize)>,
    /// The function the menu's open on: where it's declared, its body.
    pub(crate) twin: Option<crate::sql::twin::Twin>,
    /// Where the hints' list is, and it's being pressed (a click, its
    /// scroll bar): it stays though the press took the focus.
    popup_rect: Option<egui::Rect>,
    popup_held: bool,
    /// Frames more to ask for the focus (a menu closing after a choice in
    /// it takes it away).
    refocus: u8,
    /// A pick waiting to be scrolled to (once laid out).
    scroll_to: Option<(usize, usize)>,
    /// What a search found here (lit under the text), and the one it's on.
    pub marks: Vec<Range<usize>>,
    pub mark_now: Option<Range<usize>>,
    pub focus: bool,
    /// A block (column) selection, made with Alt and the mouse.
    pub block: Option<crate::block::Block>,
    /// The mouse is making the block now.
    block_drag: bool,
    /// Several carets (more than one), as of the text of this hash.
    many: Option<(crate::multi::Carets, u64)>,
    /// The caret(s) as they were before an Alt press (a click: one more).
    alt_from: Option<crate::multi::Carets>,
    /// The carets that went with texts by hash: Ctrl+Z gives them back too.
    many_log: std::collections::VecDeque<(u64, crate::multi::Carets)>,
    /// What was last done at them (the same again: the same undo step).
    many_kind: Option<u8>,
    /// Where a Ctrl+click led (lit a moment).
    flash: Option<(Range<usize>, std::time::Instant)>,
    /// The text's rect, as of the last frame (where an Alt press lands).
    pub text_rect: Option<egui::Rect>,
    /// (text hash, cursor) → bracket pair and the statement there.
    around: Option<(u64, usize, Option<(usize, usize)>, Option<Range<usize>>)>,
}

impl EditorState {
    /// The keys back to the code (a window over it closing took them).
    pub fn refocus(&mut self) {
        self.refocus = 2;
    }

    /// The caret at `r`'s start, scrolled into sight, the place lit a
    /// moment (the caret there already or not).
    pub fn go_to(&mut self, r: Range<usize>) {
        self.goto = Some(r.start);
        self.refocus = 2;
        self.scroll_to = Some((r.start, r.start));
        self.flash = Some((r, std::time::Instant::now()));
    }

    /// How many carets there are, when more than one.
    pub fn carets(&self) -> Option<usize> {
        self.many.as_ref().map(|m| m.0.len())
    }
}

#[cfg(test)]
impl EditorState {
    pub(crate) fn sticky_spot(&self) -> Option<egui::Rect> {
        self.sticky_rect
    }

    pub(crate) fn sticky_bottom(&self) -> Option<f32> {
        self.sticky_rect.map(|r| r.bottom())
    }
}

/// Where the name at `at` is used (and defined), as of the layout `key`.
pub(crate) struct Words {
    key: u64,
    at: usize,
    pub places: Vec<Range<usize>>,
    pub defs: Vec<Range<usize>>,
}

/// A name being renamed (F2): its places, the new name typed so far.
pub(crate) struct Rename {
    pub(crate) places: Vec<Range<usize>>,
    defs: Vec<Range<usize>>,
    /// The text it was asked for (an edit meanwhile ends it).
    of: u64,
    new: String,
    /// As it's written at the caret.
    old: String,
    /// Its places' colours in the text.
    colors: Vec<Option<Color32>>,
    /// The box's spot: the caret's place's start.
    at: usize,
    first: bool,
}

/// F2 at `at`: the name there to be renamed, its places marked.
impl Rename {
    /// The new name's shown in the text (typed, and not the old one).
    fn previewed(&self) -> bool {
        !self.new.is_empty() && self.new != self.old
    }
}

/// The quick actions' menu: what can be done, the row it's on.
pub(crate) struct QuickMenu {
    pub(crate) fixes: Vec<crate::sql::quick::Fix>,
    sel: usize,
    /// The text they're for.
    of: u64,
    /// Where it opens: by the caret as it was (bytes).
    at: usize,
}

/// A snippet being filled in.
pub(crate) struct SnipRun {
    /// Its fields' places (each field may be in several), in Tab's order;
    /// the last: where the caret stays at the end.
    pub(crate) stops: Vec<Vec<Range<usize>>>,
    /// The field the caret is in.
    pub(crate) at: usize,
    /// The whole snippet's place: the caret going out of it ends it.
    whole: Range<usize>,
    /// The text as of the places (an edit moves them).
    seen: String,
}

/// The snippets' list (Ctrl+J): what's typed to find one, the row on,
/// the pick it goes in place of (and wraps, where it says so).
pub(crate) struct SnipList {
    pub(crate) q: String,
    pub(crate) sel: usize,
    pick: Range<usize>,
    of: u64,
}

/// How many lines may stay on top in so high a view.
fn sticky_most(view: egui::Rangef, row_h: f32) -> usize {
    ((view.span() / row_h.max(1.0) / 4.0) as usize).min(crate::sql::sticky::MOST)
}

/// How much of the top the lines kept there will take once the caret's row
/// is scrolled up to it.
fn sticky_room(st: &EditorState, output: &egui::text_edit::TextEditOutput, clip: egui::Rect, at: CCursor, cx: &Ctx) -> f32 {
    let Some((_, v)) = st.sticky.as_ref().filter(|_| cx.settings.sticky_lines) else { return 0.0 };
    let h = output.galley.pos_from_cursor(at).height();
    crate::sql::sticky::over(v, output.galley.layout_from_cursor(at).row, sticky_most(cx.under.unwrap_or(clip.y_range()), h)) as f32 * h
}

/// The first lines of what the top line is in, kept on top: a click goes
/// to the line; the next one pushes the last out as it ends.
fn sticky_ui(ui: &egui::Ui, ctx: &egui::Context, id: egui::Id, text: &str, st: &mut EditorState, output: &egui::text_edit::TextEditOutput, cx: &Ctx) {
    st.sticky_rect = None;
    st.sticky_now.clear();
    #[cfg(test)]
    {
        st.sticky_at.clear();
        st.caret_top = output.cursor_range.map(|c| output.galley.pos_from_cursor(c.primary).top() + output.galley_pos.y);
    }
    let mut view = ui.clip_rect();
    // (Under the header of a notebook's cell.)
    if let Some(u) = cx.under {
        view.min.y = view.min.y.max(u.min);
    }
    let whole = output.response.rect;
    if !cx.settings.sticky_lines || cx.outer_wheel && cx.under.is_none() || text.len() >= 2_000_000 || output.galley_pos.y >= view.top() || whole.bottom() <= view.top() {
        return;
    }
    let Some((_, job)) = st.job.as_ref().filter(|(_, j)| j.text == *text) else { return };
    let key = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (text, cx.dialect, cx.settings.blank_line_splits, &st.foldable).hash(&mut h);
        h.finish()
    };
    let changed = st.sticky.as_ref().is_none_or(|(k, _)| *k != key);
    let pause = std::time::Duration::from_millis(250);
    let wait = changed && st.sticky.is_some() && text.len() > 100_000 && {
        if st.sticky_wait.is_none_or(|(k, _)| k != key) {
            st.sticky_wait = Some((key, std::time::Instant::now()));
        }
        st.sticky_wait.is_some_and(|(_, t)| t.elapsed() < pause)
    };
    if wait {
        ctx.request_repaint_after(pause);
    } else if changed {
        let pal = if cx.dark { &cx.settings.dark } else { &cx.settings.light };
        // (What folds has the blocks, unless they're not looked for.)
        let blocks = if pal.bands || pal.frames { st.foldable.clone() } else { crate::sql::bands::analyse(text, cx.dialect).1.into_iter().map(|b| (b.range.start, b.range.end)).collect() };
        st.sticky = Some((key, crate::sql::sticky::scopes(text, cx.dialect, cx.settings.blank_line_splits, &blocks)));
    }
    let rows = &output.galley.rows;
    let rect = |l: usize| rows.get(l).map(|r| r.rect().translate(output.galley_pos.to_vec2()));
    let Some(row_h) = rows.iter().map(|r| r.rect().height()).find(|h| *h >= 1.0) else { return };
    let top = view.top();
    let most = sticky_most(cx.under.unwrap_or(view.y_range()), row_h);
    if most == 0 {
        return;
    }
    // (line, its scope's last line's bottom, that line), the outermost first.
    let mut on: Vec<(usize, f32, usize)> = Vec::new();
    for s in &st.sticky.as_ref().unwrap().1 {
        // Its place: under those it's in (not those on their way out: they
        // are gone by the time it gets there); the last one when full.
        let deep = on.iter().filter(|x| x.2 >= s.line).count();
        let y = top + deep.min(most - 1) as f32 * row_h;
        let (Some(a), Some(z)) = (rect(s.line), rect(s.end)) else { break };
        if a.top() >= y - 0.5 {
            break;
        }
        // (When full, one that's over gives its place back at once, to the
        // one left out for it: else it goes up under the one above.)
        let over = if deep >= most { y + row_h } else { y };
        // (Folded away, or over.)
        if a.height() >= 1.0 && z.bottom() > over + 1.0 {
            on.push((s.line, z.bottom(), s.end));
        }
    }
    crate::sql::sticky::fit(&mut on, most);
    if on.is_empty() {
        return;
    }
    let v = ui.visuals();
    let ground = crate::themes::mix(v.panel_fill, v.text_color(), if v.dark_mode { 0.085 } else { 0.07 });
    let hot = crate::themes::mix(v.panel_fill, v.text_color(), if v.dark_mode { 0.15 } else { 0.13 });
    let (weak, line_c) = (v.weak_text_color(), v.widgets.noninteractive.bg_stroke.color);
    let painter = ui.painter().with_clip_rect(view);
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let mut bottom = top;
    let mut go = None;
    // The innermost first: one pushed out goes under those over it.
    for (n, &(l, end, _)) in on.iter().enumerate().rev() {
        let y = top + n as f32 * row_h;
        let y = y + (end - (y + row_h)).min(0.0);
        #[cfg(test)]
        st.sticky_at.insert(0, (l, y, rect(l).map_or(0.0, |r| r.top())));
        let r = egui::Rect::from_min_max(egui::pos2(view.left(), y), egui::pos2(view.right(), y + row_h));
        let resp = ui.interact(r.intersect(view), id.with(("sticky", n)), egui::Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
        if n + 1 == on.len() {
            let sh = if v.dark_mode { 70 } else { 28 };
            for i in 0..4 {
                let yy = r.bottom() + 1.0 + i as f32;
                painter.hline(view.x_range(), yy, Stroke::new(1.0, Color32::from_black_alpha(sh / (i + 1) as u8)));
            }
        }
        painter.rect_filled(r, 0.0, if resp.hovered() { hot } else { ground });
        if n + 1 == on.len() {
            painter.hline(view.x_range(), r.bottom(), Stroke::new(1.0, line_c));
        }
        // The line with its colours, as laid out in the text.
        let (a, b) = (starts[l], starts.get(l + 1).map_or(text.len(), |e| e - 1));
        let mut line = LayoutJob { text: text[a..b].to_string(), ..Default::default() };
        line.wrap.max_width = f32::INFINITY;
        let from = job.sections.partition_point(|s| s.byte_range.end.0 <= a);
        for s in job.sections[from..].iter().take_while(|s| s.byte_range.start.0 < b) {
            let (x, z) = (s.byte_range.start.0.max(a) - a, s.byte_range.end.0.min(b) - a);
            let mut format = s.format.clone();
            format.background = Color32::TRANSPARENT;
            format.underline = Stroke::NONE;
            line.sections.push(egui::text::LayoutSection { leading_space: 0.0, byte_range: egui::text::ByteIndex(x)..egui::text::ByteIndex(z), format });
        }
        let g = ui.fonts_mut(|f| f.layout_job(line));
        painter.galley(egui::pos2(output.galley_pos.x, y), g, v.text_color());
        painter.text(egui::pos2(output.galley_pos.x - 18.0, r.center().y), egui::Align2::RIGHT_CENTER, (l + 1).to_string(), FontId::monospace(cx.settings.font_size * 0.85), weak);
        if resp.clicked() {
            go = Some(a + text[a..b].len() - text[a..b].trim_start().len());
        }
        bottom = bottom.max(r.bottom());
    }
    st.sticky_rect = Some(egui::Rect::from_min_max(view.min, egui::pos2(view.right(), bottom)));
    st.sticky_now = on.iter().map(|x| x.0).collect();
    if let Some(b) = go {
        st.select = Some((b, b));
        ctx.request_repaint();
    }
}

/// The picks before each growth (primary, secondary), to go back by; good
/// while the text (`of`) and the last one (`now`) are as they were left.
#[derive(Default)]
struct Grown {
    of: u64,
    now: (usize, usize),
    back: Vec<(usize, usize)>,
}

/// The pick a step larger (or back): the new (primary, secondary).
fn resize_pick(g: &mut Grown, text: &str, (p, s): (usize, usize), larger: bool, cx: &Ctx) -> Option<(usize, usize)> {
    let of = text_hash(text);
    if g.of != of || g.now != (p, s) {
        *g = Grown { of, now: (p, s), back: Vec::new() };
    }
    if larger {
        let r = crate::sql::grow::grow(text, floor(text, p.min(s))..floor(text, p.max(s)), cx.dialect, cx.settings.blank_line_splits)?;
        g.back.push((p, s));
        g.now = (r.end, r.start);
    } else {
        g.now = g.back.pop()?;
    }
    Some(g.now)
}

/// The quick actions at `sel`, looking at the bytes the object has in the
/// database among them.
fn fixes_at(text: &str, sel: Range<usize>, cx: &Ctx) -> Vec<crate::sql::quick::Fix> {
    let mut all: Vec<_> = if cx.db.bytes { vec![crate::sql::quick::bytes(text, &sel)] } else { Vec::new() };
    all.extend(crate::sql::quick::fixes(text, sel, cx.dialect, cx.rels, cx.lent, cx.db.keys, cx.settings.blank_line_splits));
    all
}

fn open_quick(st: &mut EditorState, text: &str, a: usize, b: usize, cx: &Ctx) {
    let fixes = fixes_at(text, a..b, cx);
    st.popup = None;
    st.sig = None;
    st.quick = Some(QuickMenu { fixes, sel: 0, of: text_hash(text), at: b });
}

/// A quick action done, undone in one step.
fn do_fix(ctx: &egui::Context, id: egui::Id, text: &mut String, fix: &crate::sql::quick::Fix, out: &mut Out) {
    if fix.edits.is_empty() {
        out.actions.push(Action::CheckBytes);
        return;
    }
    undo_point(ctx, id, text, None);
    let (new, at) = fix.apply(text);
    *text = new;
    set_cursor(ctx, id, text, at.end, at.start);
    undo_point(ctx, id, text, Some((at.start, at.end)));
    out.changed = true;
}

/// The snippets offered here: what's typed in the list found in their
/// words first, then in what they are.
pub(crate) fn snippets_found(q: &str, cx: &Ctx) -> Vec<crate::snippets::Snip> {
    let all = cx.db.snippets.map_or_else(|| crate::snippets::offered(&crate::snippets::Prefs::default(), cx.dialect), <[_]>::to_vec);
    let q = q.trim().to_lowercase();
    let mut v: Vec<(u8, usize, crate::snippets::Snip)> = all
        .into_iter()
        .enumerate()
        .filter_map(|(k, s)| {
            let key = s.key.to_lowercase();
            let rank = if q.is_empty() || key.starts_with(&q) {
                0
            } else if key.contains(&q) {
                1
            } else if s.about.to_lowercase().contains(&q) {
                2
            } else {
                return None;
            };
            Some((rank, k, s))
        })
        .collect();
    v.sort_by_key(|x| (x.0, x.1));
    v.into_iter().map(|x| x.2).collect()
}

/// A snippet's text as it's put in (the program's: in the hints' case).
fn snippet_body(s: &crate::snippets::Snip, cx: &Ctx) -> String {
    if s.cased { crate::snippets::cased_body(&s.body, cx.settings.hint_case, cx.dialect) } else { s.body.clone() }
}

/// A snippet put in place of `r` (the pick, if any, where it says
/// $SELECTION): its first field picked, Tab to the next. Undone at once.
fn put_snippet(ctx: &egui::Context, id: egui::Id, text: &mut String, st: &mut EditorState, r: Range<usize>, body: &str, cx: &Ctx, out: &mut Out) {
    let r = floor(text, r.start)..floor(text, r.end.max(r.start));
    let ls = line_start(text, r.start);
    let indent: String = text[ls..r.start].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let picked = text[r.clone()].to_string();
    let laid = crate::snippets::lay(body, &crate::snippets::Vars { selection: &picked, user: cx.db.user, indent: &indent, case: None });
    undo_point(ctx, id, text, None);
    text.replace_range(r.clone(), &laid.text);
    out.changed = true;
    st.popup = None;
    st.ghost = None;
    st.many = None;
    let stops: Vec<Vec<Range<usize>>> = laid.stops.iter().map(|s| s.iter().map(|x| x.start + r.start..x.end + r.start).collect()).collect();
    let first = stops[0][0].clone();
    if stops.len() > 1 {
        st.snip = Some(SnipRun { stops, at: 0, whole: r.start..r.start + laid.text.len(), seen: text.clone() });
        go_stop(ctx, id, text, st, 0);
    } else {
        st.snip = None;
        set_cursor(ctx, id, text, first.start, first.start);
    }
    undo_point(ctx, id, text, Some((first.end, first.start)));
}

/// To a snippet's field: picked in each of its places; the last: the
/// caret there, the snippet done.
fn go_stop(ctx: &egui::Context, id: egui::Id, text: &str, st: &mut EditorState, k: usize) {
    let Some(run) = st.snip.as_mut() else { return };
    let k = k.min(run.stops.len() - 1);
    run.at = k;
    let places = run.stops[k].clone();
    let last = k + 1 == run.stops.len();
    st.many = None;
    if last {
        st.snip = None;
        set_cursor(ctx, id, text, places[0].start, places[0].start);
    } else if places.len() == 1 {
        set_cursor(ctx, id, text, places[0].end, places[0].start);
    } else {
        set_many(ctx, id, text, st, crate::multi::Carets::picks(&places));
    }
    ctx.request_repaint();
}

/// The snippet's places moved with what was typed; done once the caret's
/// out of it (or the keys went elsewhere).
fn follow_snippet(st: &mut EditorState, text: &str, caret: Option<(usize, usize)>, focused: bool) {
    let Some(run) = st.snip.as_mut() else { return };
    if !focused {
        st.snip = None;
        return;
    }
    if run.seen != text {
        let Some(ch) = crate::snippets::changes(&run.seen, text) else {
            st.snip = None;
            return;
        };
        use crate::snippets::moved;
        for (k, places) in run.stops.iter_mut().enumerate() {
            let on = k == run.at;
            for p in places.iter_mut() {
                // (The field the caret's in grows by what's typed at its
                // edges; the others keep out of it.)
                let a = moved(&ch, p.start, !on);
                let b = moved(&ch, p.end, on).max(a);
                *p = a..b;
            }
        }
        run.whole = moved(&ch, run.whole.start, false)..moved(&ch, run.whole.end, true);
        run.seen = text.to_string();
    }
    if let Some((p, s)) = caret {
        if p.min(s) < run.whole.start || p.max(s) > run.whole.end {
            st.snip = None;
        }
    }
}

fn start_rename(st: &mut EditorState, text: &str, at: usize, cx: &Ctx) -> bool {
    let Some(s) = crate::sql::refs::rename_places(text, cx.dialect, at, cx.settings.blank_line_splits) else { return false };
    let Some(here) = s.at.iter().find(|r| r.start <= at && at <= r.end).cloned() else { return false };
    st.popup = None;
    st.sig = None;
    // (The name's colour as laid out, for the new one drawn over it.)
    let color_at = |at: usize| st.job.as_ref().and_then(|(_, j)| j.sections.iter().find(|x| x.byte_range.start.0 <= at && at < x.byte_range.end.0).map(|x| x.format.color)).filter(|c| c.a() > 0);
    let colors: Vec<Option<Color32>> = s.at.iter().map(|p| color_at(p.start)).collect();
    st.rename = Some(Rename { colors, new: text[here.clone()].to_string(), old: text[here.clone()].to_string(), at: here.start, places: s.at, defs: s.defs, of: text_hash(text), first: true });
    true
}

/// "мест", "места", "место" after a number.
fn ru_places(n: usize) -> &'static str {
    match (n % 10, n % 100) {
        (1, x) if x != 11 => "место",
        (2..=4, x) if !(12..=14).contains(&x) => "места",
        _ => "мест",
    }
}

fn text_hash(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// The bracket pair and the statement at the cursor, worked out once per
/// text and cursor (not every frame).
fn around(st: &mut EditorState, text: &str, at: Option<usize>, cx: &Ctx) -> (Option<(usize, usize)>, Option<Range<usize>>) {
    let Some(at) = at else { return (None, None) };
    let h = text_hash(text);
    if let Some((hh, aa, p, r)) = &st.around {
        if *hh == h && *aa == at {
            return (*p, r.clone());
        }
    }
    let pair = bracket_pair(text, at, cx.dialect);
    let stmt = statement_at(text, at, cx.dialect, cx.settings.blank_line_splits);
    st.around = Some((h, at, pair, stmt.clone()));
    (pair, stmt)
}

pub struct Ctx<'a> {
    pub dialect: Dialect,
    pub settings: &'a Settings,
    pub dark: bool,
    pub issues: &'a [Issue],
    /// Where the server said a statement failed.
    pub server_err: Option<&'a (Range<usize>, String)>,
    pub rels: &'a [Relation],
    /// Relations from elsewhere for hints: a notebook's CTEs from cells above.
    pub lent: &'a [Relation],
    /// Functions and procedures, for their parameters in a call.
    pub routines: &'a [crate::db::Routine],
    /// What hints know of the database beyond its tables: partitions and
    /// values asked for so far, keys.
    pub db: crate::sql::complete::Db<'a>,
    /// Rows it takes at least (a notebook's cell: as many as its text has).
    pub rows: usize,
    /// A package's other part (its specification or its body).
    pub other: Option<&'a str>,
    /// Shown, selectable, not changed (locked, or another window is typing
    /// in it).
    pub read_only: bool,
    /// The wheel while selecting goes to the scroll area outside (a
    /// notebook's), left for it in `OUTER_WHEEL` — scroll areas between
    /// (a cell's results below) would take it otherwise.
    pub outer_wheel: bool,
    /// The view's part under what covers its top (a notebook cell's header
    /// stuck there); None: the whole of it.
    pub under: Option<egui::Rangef>,
}

/// Where a notebook cell's editor leaves the wheel for the notebook.
pub fn outer_wheel_id() -> egui::Id {
    egui::Id::new("outer-wheel")
}

/// Where a notebook cell's editor leaves its moved caret for the notebook.
pub fn outer_caret_id() -> egui::Id {
    egui::Id::new("outer-caret")
}

pub struct Out {
    pub changed: bool,
    /// Read-only, and an edit was tried.
    pub refused: bool,
    pub actions: Vec<Action>,
}

pub fn rgb(c: Rgb) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn byte_of(text: &str, ci: usize) -> usize {
    text.char_indices().nth(ci).map_or(text.len(), |(b, _)| b)
}

/// A byte offset moved back onto a character's start (offsets kept from
/// before an edit may land inside a letter).
pub fn floor(text: &str, b: usize) -> usize {
    let mut b = b.min(text.len());
    while !text.is_char_boundary(b) {
        b -= 1;
    }
    b
}

fn char_of(text: &str, b: usize) -> usize {
    text[..floor(text, b)].chars().count()
}

fn line_start(text: &str, b: usize) -> usize {
    text[..b].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, b: usize) -> usize {
    text[b..].find('\n').map_or(text.len(), |i| b + i)
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// The bracket by the cursor and its pair.
fn bracket_pair(text: &str, at: usize, d: Dialect) -> Option<(usize, usize)> {
    let toks = lex::lex(text, d);
    let br: Vec<&lex::Tok> = toks.iter().filter(|t| matches!(t.kind, Tk::Open | Tk::Close)).collect();
    let here = br.iter().position(|t| t.start == at).or_else(|| br.iter().position(|t| t.end == at))?;
    let t = br[here];
    if t.kind == Tk::Open {
        let mut depth = 0;
        for b in &br[here..] {
            depth += if b.kind == Tk::Open { 1 } else { -1 };
            if depth == 0 {
                return Some((t.start, b.start));
            }
        }
    } else {
        let mut depth = 0;
        for b in br[..=here].iter().rev() {
            depth += if b.kind == Tk::Close { 1 } else { -1 };
            if depth == 0 {
                return Some((b.start, t.start));
            }
        }
    }
    None
}

/// The bands' hues, as in listok (fixed: a desktop scheme may be one hue).
const BAND_HUES: [f32; 6] = [45.0, 285.0, 205.0, 120.0, 330.0, 170.0];

const RAINBOW_DARK: [Color32; 4] = [Color32::from_rgb(255, 215, 0), Color32::from_rgb(218, 112, 214), Color32::from_rgb(23, 159, 255), Color32::from_rgb(120, 200, 120)];
const RAINBOW_LIGHT: [Color32; 4] = [Color32::from_rgb(175, 130, 0), Color32::from_rgb(160, 50, 160), Color32::from_rgb(0, 100, 200), Color32::from_rgb(30, 130, 60)];

pub fn error_bg(dark: bool) -> Color32 {
    if dark { Color32::from_rgba_unmultiplied(220, 40, 40, 90) } else { Color32::from_rgba_unmultiplied(255, 60, 60, 70) }
}

fn warn_color(dark: bool) -> Color32 {
    if dark { Color32::from_rgb(230, 170, 40) } else { Color32::from_rgb(200, 120, 0) }
}

/// The bands' colours, full strength.
fn band_hues(dark: bool) -> Vec<Color32> {
    let (s, v) = if dark { (0.5, 0.97) } else { (0.75, 0.62) };
    BAND_HUES.iter().map(|&h| Color32::from(egui::ecolor::Hsva::new(h / 360.0, s, v, 1.0))).collect()
}

/// The bands on the rows in sight, as one mesh: every edge on a whole
/// pixel, the same one for the pieces either side of it (no seams, no
/// overlaps), each row down to the next one's top.
#[allow(clippy::too_many_arguments)]
fn band_mesh(text: &str, bands: &[(Range<usize>, Color32)], blank: &[(usize, usize, usize, Color32)], galley: &egui::Galley, at: egui::Pos2, clip: egui::Rect, ppp: f32, char_w: f32, radius: f32) -> egui::Mesh {
    let px = |v: f32| (v * ppp).round() / ppp;
    let mesh = egui::Mesh::default();
    let mut pieces: Vec<(egui::Rect, Color32)> = Vec::new();
    let rows = &galley.rows;
    if rows.is_empty() {
        return mesh;
    }
    // The rows in sight (one per line: nothing wraps).
    let first = rows.partition_point(|r| at.y + r.max_y() < clip.top());
    let last = rows.partition_point(|r| at.y + r.min_y() <= clip.bottom());
    if first >= last {
        return mesh;
    }
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    if starts.len() != rows.len() {
        return mesh;
    }
    let lo = starts[first];
    let hi = starts.get(last).copied().unwrap_or(text.len());
    let mut i = bands.partition_point(|(r, _)| r.end <= lo);
    while let Some((r, c)) = bands.get(i) {
        if r.start >= hi {
            break;
        }
        i += 1;
        let mut a = r.start.max(lo);
        while a < r.end.min(hi) {
            let l = starts.partition_point(|&s| s <= a) - 1;
            let ls = starts[l];
            let le = text[ls..].find('\n').map_or(text.len(), |k| ls + k);
            let b = r.end.min(le);
            let row = &rows[l];
            if b > a && row.row.size.y > 0.0 && text.is_char_boundary(a) && text.is_char_boundary(b) {
                let c0 = text[ls..a].chars().count();
                let c1 = c0 + text[a..b].chars().count();
                let x = |c: usize| px(at.x + row.pos.x + row.row.x_offset(egui::text::CharIndex(c)));
                let top = px(at.y + row.min_y());
                let bottom = px(at.y + rows.get(l + 1).map_or(row.max_y(), |n| n.min_y().max(row.max_y())));
                let rect = egui::Rect::from_min_max(egui::pos2(x(c0), top), egui::pos2(x(c1), bottom));
                if rect.width() > 0.0 {
                    pieces.push((rect, *c));
                }
            }
            a = le + 1;
        }
    }
    // Blank lines: by columns.
    for &(ls, c0, c1, c) in blank {
        if ls < lo || ls > hi {
            continue;
        }
        let l = starts.partition_point(|&s| s <= ls) - 1;
        if l < first || l >= last || starts[l] != ls {
            continue;
        }
        let row = &rows[l];
        let x = |c: usize| px(at.x + row.pos.x + c as f32 * char_w);
        let top = px(at.y + row.min_y());
        let bottom = px(at.y + rows.get(l + 1).map_or(row.max_y(), |n| n.min_y().max(row.max_y())));
        let rect = egui::Rect::from_min_max(egui::pos2(x(c0), top), egui::pos2(x(c1), bottom));
        if rect.width() > 0.0 {
            pieces.push((rect, c));
        }
    }
    rounded_pieces(pieces, radius)
}

/// The corner points of `r`, clockwise, its corners [nw, ne, se, sw]
/// rounded by those radii.
fn rounded_rect_points(r: egui::Rect, radii: [f32; 4]) -> Vec<egui::Pos2> {
    use std::f32::consts::FRAC_PI_2;
    const STEPS: usize = 6;
    let mut pts = Vec::new();
    let mut corner = |c: egui::Pos2, ix: f32, iy: f32, rr: f32, rev: bool| {
        if rr <= 0.1 {
            pts.push(c);
            return;
        }
        let center = c + egui::vec2(ix * rr, iy * rr);
        let mut arc: Vec<egui::Pos2> = (0..=STEPS)
            .map(|k| {
                let f = k as f32 / STEPS as f32 * FRAC_PI_2;
                center + egui::vec2(-ix * f.cos(), -iy * f.sin()) * rr
            })
            .collect();
        if rev {
            arc.reverse();
        }
        pts.extend(arc);
    };
    corner(r.left_top(), 1.0, 1.0, radii[0], false);
    corner(r.right_top(), -1.0, 1.0, radii[1], true);
    corner(r.right_bottom(), -1.0, -1.0, radii[2], false);
    corner(r.left_bottom(), 1.0, -1.0, radii[3], true);
    pts
}

/// Coloured pieces (the bands) as one shape: where pieces touch side by
/// side and row under row they make one, whose outer corners are rounded
/// (its inner ones stay square); each piece keeps its colour.
fn rounded_pieces(mut pieces: Vec<(egui::Rect, Color32)>, radius: f32) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    pieces.sort_by(|a, b| a.0.top().total_cmp(&b.0.top()).then(a.0.left().total_cmp(&b.0.left())));
    // Rows, each of segments: (its span, the pieces in it).
    let mut rows: Vec<(f32, f32, Vec<(egui::Rect, Vec<usize>)>)> = Vec::new();
    for (i, (r, _)) in pieces.iter().enumerate() {
        if rows.last().is_none_or(|x| (x.0 - r.top()).abs() > 0.5) {
            rows.push((r.top(), r.bottom(), Vec::new()));
        }
        let segs = &mut rows.last_mut().unwrap().2;
        match segs.last_mut() {
            Some((span, ids)) if r.left() <= span.right() + 0.5 => {
                *span = span.union(*r);
                ids.push(i);
            }
            _ => segs.push((*r, vec![i])),
        }
    }
    let overlap = |a: &egui::Rect, b: &egui::Rect| (a.right().min(b.right()) - a.left().max(b.left())).max(0.0);
    for ri in 0..rows.len() {
        let above = ri.checked_sub(1).filter(|&j| (rows[j].1 - rows[ri].0).abs() < 0.5);
        let below = Some(ri + 1).filter(|&j| j < rows.len() && (rows[ri].1 - rows[j].0).abs() < 0.5);
        for (span, ids) in &rows[ri].2 {
            let near = |j: Option<usize>| {
                j.and_then(|j| rows[j].2.iter().map(|s| s.0).filter(|s| overlap(s, span) > 0.5).max_by(|a, b| overlap(a, span).total_cmp(&overlap(b, span))))
            };
            let (up, down) = (near(above), near(below));
            let h = span.height();
            let lim = |d: f32| radius.min(h / 2.0).min(d / 2.0);
            let outer = |n: Option<egui::Rect>, left: bool| match n {
                None => lim(f32::INFINITY),
                Some(o) if left && o.left() > span.left() + 0.5 => lim(o.left() - span.left()),
                Some(o) if !left && o.right() < span.right() - 0.5 => lim(span.right() - o.right()),
                _ => 0.0,
            };
            let (nw, ne, se, sw) = (outer(up, true), outer(up, false), outer(down, false), outer(down, true));
            for &i in ids {
                let (r, c) = pieces[i];
                let w = r.width() / 2.0;
                let at_l = (r.left() - span.left()).abs() < 0.5;
                let at_r = (r.right() - span.right()).abs() < 0.5;
                let radii = [if at_l { nw.min(w) } else { 0.0 }, if at_r { ne.min(w) } else { 0.0 }, if at_r { se.min(w) } else { 0.0 }, if at_l { sw.min(w) } else { 0.0 }];
                if radii.iter().all(|x| *x <= 0.1) {
                    mesh.add_colored_rect(r, c);
                    continue;
                }
                let pts = rounded_rect_points(r, radii);
                let i0 = mesh.vertices.len() as u32;
                mesh.colored_vertex(r.center(), c);
                for p in &pts {
                    mesh.colored_vertex(*p, c);
                }
                let n = pts.len() as u32;
                for k in 0..n {
                    mesh.add_triangle(i0, i0 + 1 + k, i0 + 1 + (k + 1) % n);
                }
            }
        }
    }
    mesh
}

/// The text laid out with colours.
pub fn layout(text: &str, cx: &Ctx, pair: Option<(usize, usize)>, font: f32, mono_bold: bool) -> LayoutJob {
    layout_blocks(text, cx, pair, font, mono_bold, &[], false).0
}

/// What a text lays out with besides its colours: its blocks (for the
/// frames) and what can be folded (byte ranges over more than a line).
#[derive(Default)]
struct Found {
    blocks: Vec<crate::sql::bands::Block>,
    /// (the start of its first line, its end).
    foldable: Vec<(usize, usize)>,
    /// The rainbow bands, when the editor paints them itself.
    bands: Vec<(Range<usize>, Color32)>,
    blank_bands: Vec<(usize, usize, usize, Color32)>,
}

/// The text laid out with colours, and its blocks (for the frames).
/// `own_bands`: the bands come back to be painted by the caller (as text
/// backgrounds egui rounds each piece's edges on its own: hairline gaps
/// between neighbours at most scales).
/// The "-- " before each directive (its own colour's "--" and the spaces
/// up to the "@"), but on the line holding `caret`.
pub fn directive_dashes(text: &str, caret: Option<usize>) -> Vec<Range<usize>> {
    if !text.contains('@') {
        return Vec::new();
    }
    let caret_line = caret.map(|c| {
        let c = floor(text, c.min(text.len()));
        let a = text[..c].rfind('\n').map_or(0, |i| i + 1);
        let z = text[c..].find('\n').map_or(text.len(), |i| c + i);
        a..z
    });
    let mut out = Vec::new();
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let lead = line.len() - line.trim_start().len();
        let body = &line[lead..];
        if !body.starts_with("--") {
            continue;
        }
        let gap = body[2..].len() - body[2..].trim_start_matches([' ', '\t']).len();
        let a = start + lead;
        if !body[2 + gap..].starts_with('@') || caret_line.as_ref().is_some_and(|l| l.start <= a && a <= l.end) {
            continue;
        }
        // A directive (not "-- @author" and the like).
        let comment = body.trim_end_matches(['\n', '\r']);
        if crate::script::paint(comment, &mut Vec::new()).is_none() {
            continue;
        }
        out.push(a..a + 2 + gap);
    }
    out
}

fn layout_blocks(text: &str, cx: &Ctx, pair: Option<(usize, usize)>, font: f32, mono_bold: bool, hidden: &[Range<usize>], own_bands: bool) -> (LayoutJob, Found) {
    layout_veiled(text, cx, pair, font, mono_bold, hidden, &[], &[], own_bands)
}

/// An inlay's room: its label in the smaller font and its frame.
fn inlay_width(label: &str, char_w: f32) -> f32 {
    label.chars().count() as f32 * char_w * INLAY_SCALE + 14.0
}

const INLAY_SCALE: f32 = 0.85;

#[allow(clippy::too_many_arguments)]
fn layout_veiled(text: &str, cx: &Ctx, pair: Option<(usize, usize)>, font: f32, mono_bold: bool, hidden: &[Range<usize>], veiled: &[Range<usize>], room: &[(usize, f32)], own_bands: bool) -> (LayoutJob, Found) {
    use crate::sql::embed::Class;
    let pal: &Palette = if cx.dark { &cx.settings.dark } else { &cx.settings.light };
    // Every byte's class; SQL inside strings (dynamic SQL, $$ bodies) too.
    let spans = crate::sql::embed::classify(text, cx.dialect, cx.settings.embedded_sql);
    let mono = FontId::monospace(font);
    // Extra room between lines, as set.
    let spacing = cx.settings.fonts.code_spacing.clamp(0.0, 12.0);
    let bold = if mono_bold && pal.bold_keywords { FontId::new(font, FontFamily::Name("mono-bold".into())) } else { mono.clone() };
    let rainbow = if cx.dark { RAINBOW_DARK } else { RAINBOW_LIGHT };
    // SQL in a string: a faint wash of the string colour, deeper ones more.
    let wash = |level: u8| {
        let c = rgb(pal.string);
        let a = (if cx.dark { 16 } else { 22 }) * level.min(3);
        Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
    };
    let fmt_of = |sp: &crate::sql::embed::Span| -> TextFormat {
        let mut f = TextFormat::simple(mono.clone(), rgb(pal.text));
        match sp.class {
            Class::Keyword => {
                f.color = rgb(pal.keyword);
                f.font_id = bold.clone();
            }
            Class::Function => f.color = rgb(pal.function),
            Class::Type => f.color = rgb(pal.type_),
            Class::Str => f.color = rgb(pal.string),
            Class::Number => f.color = rgb(pal.number),
            Class::Comment => {
                f.color = rgb(pal.comment);
                f.italics = pal.italic_comments;
            }
            Class::Quoted => f.color = rgb(pal.quoted),
            Class::Param => f.color = rgb(pal.param),
            Class::Op => f.color = rgb(pal.operator),
            Class::Bracket(depth) => f.color = if pal.rainbow { rainbow[depth as usize % 4] } else { rgb(pal.operator) },
            Class::TableAlias => f.color = rgb(pal.table_alias),
            Class::ColumnAlias => f.color = rgb(pal.column_alias),
            Class::Schema => f.color = rgb(pal.schema),
            Class::DirMark => f.color = rgb(pal.directive_mark),
            Class::Dir(k) => {
                use crate::sql::embed::Dir;
                f.color = rgb(match k {
                    Dir::Loop => pal.directive_loop,
                    Dir::Cond => pal.directive_cond,
                    Dir::Var => pal.directive_var,
                    Dir::Misc => pal.directive_other,
                });
                f.font_id = bold.clone();
            }
            Class::Hint => f.color = rgb(pal.hint),
            Class::HintArg => f.color = rgb(pal.hint_arg),
            Class::Text => {}
        }
        if sp.level > 0 {
            f.background = wash(sp.level);
        }
        // Backgrounds that meet edge to edge: egui's 1px grow would make
        // them overlap (darker seams, at 1.2× too).
        f.expand_bg = 0.0;
        f
    };
    // Overlays: problems, the server's error, the bracket pair.
    let mut over: Vec<(Range<usize>, u8)> = Vec::new();
    for i in cx.issues {
        over.push((i.range.clone(), if i.sev == Sev::Error { 1 } else { 2 }));
    }
    if let Some((r, _)) = cx.server_err {
        over.push((r.clone(), 3));
    }
    if let Some((a, b)) = pair {
        over.push((a..a + 1, 4));
        over.push((b..b + 1, 4));
    }
    // Rainbow bands under the indents (listok's hues).
    let (found, blocks) = if (pal.bands || pal.frames) && text.len() < 2_000_000 { crate::sql::bands::analyse(text, cx.dialect) } else { Default::default() };
    let mut blank_bands: Vec<(usize, usize, usize, Color32)> = Vec::new();
    let bands: Vec<(Range<usize>, Color32)> = if pal.bands {
        let alpha = if cx.dark { 0.24 } else { 0.30 };
        let hues: Vec<Color32> = band_hues(cx.dark).into_iter().map(|c| c.gamma_multiply(alpha)).collect();
        let mut v = Vec::new();
        for b in found {
            let c = hues[b.level % hues.len()];
            match b.cols {
                Some((a, z)) => blank_bands.push((b.range.start, a, z, c)),
                None => v.push((b.range, c)),
            }
        }
        v
    } else {
        Vec::new()
    };
    let mut cuts: Vec<usize> = spans.iter().map(|t| t.range.start).collect();
    for (r, _) in &bands {
        cuts.push(r.start);
        cuts.push(r.end);
    }
    for (r, _) in &over {
        // (Ranges found before the last edit may end inside a letter.)
        cuts.push(floor(text, r.start));
        cuts.push(floor(text, r.end));
    }
    for r in hidden.iter().chain(veiled) {
        cuts.push(r.start.min(text.len()));
        cuts.push(r.end.min(text.len()));
    }
    for (at, _) in room {
        if *at < text.len() && text.is_char_boundary(*at) {
            cuts.push(*at);
        }
    }
    cuts.push(text.len());
    cuts.sort_unstable();
    cuts.dedup();
    // Folded away: laid out as nothing (no width, no height).
    let mut gone = TextFormat::simple(FontId::monospace(0.5), Color32::TRANSPARENT);
    gone.line_height = Some(0.0);
    gone.expand_bg = 0.0;
    // A directive's "-- ": next to no width, the line's height kept.
    let mut veil = TextFormat::simple(FontId::monospace(0.5), Color32::TRANSPARENT);
    veil.expand_bg = 0.0;
    let mut hi = 0;
    let mut vi = 0;
    let mut job = LayoutJob { text: text.to_string(), ..Default::default() };
    job.wrap.max_width = f32::INFINITY;
    let pair_bg = if cx.dark { Color32::from_rgba_unmultiplied(120, 160, 255, 70) } else { Color32::from_rgba_unmultiplied(80, 120, 255, 60) };
    let mut ti = 0;
    let mut bi = 0;
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if a >= b {
            continue;
        }
        while ti + 1 < spans.len() && spans[ti + 1].range.start <= a {
            ti += 1;
        }
        while hi < hidden.len() && hidden[hi].end <= a {
            hi += 1;
        }
        if hidden.get(hi).is_some_and(|r| r.start <= a && b <= r.end) {
            job.sections.push(egui::text::LayoutSection { leading_space: 0.0, byte_range: egui::text::ByteIndex(a)..egui::text::ByteIndex(b), format: gone.clone() });
            continue;
        }
        while vi < veiled.len() && veiled[vi].end <= a {
            vi += 1;
        }
        if veiled.get(vi).is_some_and(|r| r.start <= a && b <= r.end) {
            // (A renamed name's room before it: its new name drawn there.)
            let lead = room.binary_search_by_key(&a, |r| r.0).map_or(0.0, |k| room[k].1);
            job.sections.push(egui::text::LayoutSection { leading_space: lead, byte_range: egui::text::ByteIndex(a)..egui::text::ByteIndex(b), format: veil.clone() });
            continue;
        }
        let mut f = spans.get(ti).map(&fmt_of).unwrap_or_else(|| TextFormat::simple(mono.clone(), rgb(pal.text)));
        f.expand_bg = 0.0;
        while bi < bands.len() && bands[bi].0.end <= a {
            bi += 1;
        }
        if let Some((_, c)) = bands.get(bi).filter(|(r, _)| !own_bands && r.start <= a && b <= r.end) {
            f.background = *c;
        }
        for (r, kind) in &over {
            if r.start <= a && b <= r.end.max(r.start + 1) && r.start < text.len() {
                match kind {
                    1 => f.background = error_bg(cx.dark),
                    2 => f.underline = Stroke::new(1.6, warn_color(cx.dark)),
                    // (The server's error: drawn under the text, as a pick.)
                    3 => {}
                    _ => {
                        if f.background == Color32::TRANSPARENT {
                            f.background = pair_bg;
                        }
                    }
                }
            }
        }
        if spacing > 0.0 {
            f.line_height = Some((font * 1.2 + spacing).round());
        }
        // An inlay's room before it.
        let lead = room.binary_search_by_key(&a, |r| r.0).map_or(0.0, |k| room[k].1);
        job.sections.push(egui::text::LayoutSection { leading_space: lead, byte_range: egui::text::ByteIndex(a)..egui::text::ByteIndex(b), format: f });
    }
    // Foldable: blocks and statements over more than a line.
    let mut spans_: Vec<Range<usize>> = if text.len() < 2_000_000 { crate::sql::split(text, cx.dialect, cx.settings.blank_line_splits).into_iter().map(|r| r.start..r.start + text[r.clone()].trim_end().len()).filter(|r| text[r.clone()].contains('\n')).collect() } else { Vec::new() };
    spans_.extend(blocks.iter().filter(|b| b.range.end <= text.len() && text[b.range.clone()].contains('\n')).map(|b| b.range.clone()));
    let line_starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    // One per first line: the longest.
    let mut foldable: Vec<(usize, usize)> = spans_.into_iter().map(|r| (line_starts[line_starts.partition_point(|&x| x <= r.start) - 1], r.end)).collect();
    foldable.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    foldable.dedup_by_key(|f| f.0);
    (job, Found { blocks: if pal.frames { blocks } else { Vec::new() }, foldable, bands: if own_bands { bands } else { Vec::new() }, blank_bands: if own_bands { blank_bands } else { Vec::new() } })
}

/// The inlays drawn in the room left for them (before their places).
fn paint_inlays(ui: &egui::Ui, text: &str, st: &EditorState, output: &egui::text_edit::TextEditOutput, char_w: f32, cx: &Ctx) {
    let list = &st.inlays_shown;
    if list.is_empty() || output.galley.text() != text {
        return;
    }
    let font = FontId::monospace(cx.settings.font_size * INLAY_SCALE);
    let color = ui.visuals().weak_text_color();
    let fill = if cx.dark { Color32::from_white_alpha(14) } else { Color32::from_black_alpha(12) };
    let painter = ui.painter().with_clip_rect(output.text_clip_rect);
    let clip = output.text_clip_rect;
    // A UNION side's names: past their line's end, as a dim note.
    let mut ends: Vec<(usize, Vec<&str>)> = Vec::new();
    for i in list.iter().filter(|i| i.call.is_none() && i.at <= text.len()) {
        let e = text[i.at..].find('\n').map_or(text.len(), |k| i.at + k);
        match ends.last_mut() {
            Some((x, v)) if *x == e => v.push(&i.label),
            _ => ends.push((e, vec![&i.label])),
        }
    }
    for (e, names) in ends {
        let at = output.galley.pos_from_cursor(egui::text::CCursor::new(char_of(text, e))).translate(output.galley_pos.to_vec2());
        if at.max.y < clip.min.y || at.min.y > clip.max.y {
            continue;
        }
        let label = format!("→ {}", names.join(", "));
        let w = inlay_width(&label, char_w);
        let r = egui::Rect::from_min_max(egui::pos2(at.min.x + char_w * 2.0, at.min.y + 1.0), egui::pos2(at.min.x + char_w * 2.0 + w - 8.0, at.max.y - 1.0));
        painter.rect_filled(r, 3.0, fill);
        painter.text(egui::pos2(r.min.x + 4.0, r.center().y), egui::Align2::LEFT_CENTER, label, font.clone(), color);
    }
    for i in list.iter().filter(|i| i.call.is_some()) {
        if i.at > text.len() || !text.is_char_boundary(i.at) {
            continue;
        }
        let w = inlay_width(&i.label, char_w);
        let at = output.galley.pos_from_cursor(egui::text::CCursor::new(char_of(text, i.at))).translate(output.galley_pos.to_vec2());
        if at.max.y < clip.min.y || at.min.y > clip.max.y {
            continue;
        }
        let r = egui::Rect::from_min_max(egui::pos2(at.min.x - w + 5.0, at.min.y + 1.0), egui::pos2(at.min.x - 3.0, at.max.y - 1.0));
        // (Not where no room was left: a folded or hidden place.)
        if r.width() < 6.0 || r.min.x < output.galley_pos.x - 1.0 {
            continue;
        }
        painter.rect_filled(r, 3.0, fill);
        painter.text(egui::pos2(r.min.x + 4.0, r.center().y), egui::Align2::LEFT_CENTER, &i.label, font.clone(), color);
    }
}

/// A parameter's name is shown right before this byte.
fn name_before(st: &EditorState, at: usize) -> bool {
    st.inlays_shown.iter().any(|i| i.call.is_some() && i.at == at)
}

/// The next key steps over the name by the caret (which is `left` of it, or
/// right): it's taken, the side it comes to (true: left).
fn hop_key(i: &mut egui::InputState, left: bool) -> Option<bool> {
    // (What's typed before it goes first: the caret isn't there by then.)
    let k = i.events.iter().position(|e| matches!(e, egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Cut | egui::Event::Ime(_) | egui::Event::Key { pressed: true, .. }))?;
    let egui::Event::Key { key, modifiers: m, .. } = &i.events[k] else { return None };
    let over = match key {
        Key::ArrowLeft => !left && m.is_none(),
        Key::ArrowRight => left && m.is_none(),
        Key::Backspace => !left && !m.alt,
        Key::Delete => left && !m.alt && !m.shift,
        _ => false,
    };
    over.then(|| {
        i.events.remove(k);
        !left
    })
}

fn row_height_of(ctx: &egui::Context, font: f32) -> f32 {
    ctx.fonts_mut(|f| f.row_height(&FontId::monospace(font)))
}

/// The caret, on its side of a parameter's name.
fn paint_caret(ui: &egui::Ui, text: &str, st: &mut EditorState, output: &egui::text_edit::TextEditOutput, char_w: f32, row_h: f32, changed: bool) {
    let Some(r) = output.cursor_range else { return };
    let c = byte_of(text, r.primary.index.0);
    let mut at = egui::text_selection::text_cursor_state::cursor_rect(&output.galley, &r.primary, row_h).translate(output.galley_pos.to_vec2() - egui::vec2(output.galley.rect.left(), 0.0));
    if let Some(i) = st.inlays_shown.iter().find(|i| i.call.is_some() && st.inlay_left == Some(c) && i.at == c) {
        at = at.translate(egui::vec2(1.0 - inlay_width(&i.label, char_w), 0.0));
    }
    let (now, shown) = ui.input(|i| (i.time, i.focused));
    let spot = (c, st.inlay_left.is_some());
    if changed || st.caret_blink.is_none_or(|(s, _)| s != spot) {
        st.caret_blink = Some((spot, now));
    }
    if shown {
        let since = now - st.caret_blink.map_or(now, |x| x.1);
        egui::text_selection::visuals::paint_text_cursor(ui, &ui.painter().with_clip_rect(output.text_clip_rect.expand(1.0)), at, since);
    }
}

/// How each statement's last run went: a strip by its lines in the
/// gutter, a note after its last line (its time and error in a tip).
fn paint_ran(ui: &egui::Ui, ctx: &egui::Context, id: egui::Id, text: &str, st: &EditorState, output: &egui::text_edit::TextEditOutput, char_w: f32, gutter: f32, cx: &Ctx) {
    use crate::ran::How;
    let list = st.ran.list();
    // (A notebook's cell with one statement: its header says it.)
    if !cx.settings.run_marks || list.is_empty() || (cx.outer_wheel && list.len() < 2) {
        return;
    }
    let rows = &output.galley.rows;
    let gp = output.galley_pos.to_vec2();
    let clip = ui.clip_rect();
    let painter = ui.painter();
    let font = FontId::monospace(cx.settings.font_size * INLAY_SCALE);
    let weak = ui.visuals().weak_text_color();
    let (green, red, blue, amber) = if cx.dark {
        (Color32::from_rgb(95, 180, 110), Color32::from_rgb(235, 95, 90), Color32::from_rgb(100, 155, 245), Color32::from_rgb(220, 170, 70))
    } else {
        (Color32::from_rgb(40, 140, 65), Color32::from_rgb(200, 45, 45), Color32::from_rgb(40, 95, 210), Color32::from_rgb(170, 110, 0))
    };
    let pointer = ctx.pointer_hover_pos().filter(|p| clip.contains(*p) && output.response.contains_pointer());
    let line_of = |b: usize| text.as_bytes()[..b.min(text.len())].iter().filter(|&&c| c == b'\n').count();
    // Already there after a line: the dimmed guess, a UNION's names.
    let mut taken: std::collections::HashMap<usize, f32> = std::collections::HashMap::new();
    if let Some((at, g)) = st.ghost.as_ref() {
        taken.insert(line_of(*at), (g.lines().next().unwrap_or("").chars().count() + 1) as f32 * char_w);
    }
    for i in st.inlays_shown.iter().filter(|i| i.call.is_none()) {
        *taken.entry(line_of(i.at)).or_insert(char_w * 3.0) += inlay_width(&i.label, char_w);
    }
    for m in list {
        let (l0, l1) = m.lines;
        if l1 >= rows.len() {
            continue;
        }
        let c = match m.how {
            How::Running => blue,
            How::Rows(..) | How::Done(_) => green,
            How::Failed(_) => red,
            How::Stopped => amber,
        };
        let (top, bottom) = (rows[l0].rect().top() + gp.y, rows[l1].rect().bottom() + gp.y);
        if bottom < clip.top() || top > clip.bottom() {
            continue;
        }
        let x = output.galley_pos.x - gutter + 1.0;
        painter.rect_filled(egui::Rect::from_min_max(egui::pos2(x, top + 1.5), egui::pos2(x + 2.5, bottom - 1.5)), 1.0, c.gamma_multiply(0.75));
        // (Its last line folded away: the strip only.)
        let r = rows[l1].rect().translate(gp);
        if rows.len() > 1 && r.height() < 1.0 {
            continue;
        }
        let time = crate::app::fmt_took(m.time());
        let loops = if m.times > 1 { format!("×{} · ", m.times) } else { String::new() };
        let what = match &m.how {
            How::Running => format!("{loops}{} · {time}", crate::i18n::t("выполняется", "running")),
            How::Rows(n, more) => format!("{loops}{}{} · {time}", crate::card::rows_text(*n as u64), if *more { crate::i18n::t(" (есть ещё)", " (more exist)") } else { "" }),
            How::Done(Some(n)) => format!("{loops}{} {} · {time}", crate::i18n::t("затронуто", "affected"), crate::card::rows_text(*n)),
            How::Done(None) => format!("{loops}{} · {time}", crate::i18n::t("готово", "done")),
            How::Failed(e) => {
                let e = e.lines().next().unwrap_or("");
                format!("{loops}{}", if e.chars().count() > 90 { e.chars().take(89).chain(['…']).collect() } else { e.to_string() })
            }
            How::Stopped => format!("{loops}{} · {time}", crate::i18n::t("остановлено", "stopped")),
        };
        let used = taken.entry(l1).or_insert(0.0);
        let (x, y, s) = (r.right() + char_w * 2.0 + *used, r.center().y, cx.settings.font_size * 0.28);
        // A tick, a cross, a dot: drawn, whatever the font has.
        let line = Stroke::new(1.6, c);
        let at = |dx: f32, dy: f32| egui::pos2(x + s + dx * s, y + dy * s);
        match m.how {
            How::Rows(..) | How::Done(_) => {
                painter.add(egui::Shape::line(vec![at(-1.0, 0.1), at(-0.3, 0.8), at(1.0, -0.8)], line));
            }
            How::Failed(_) => {
                painter.line_segment([at(-0.8, -0.8), at(0.8, 0.8)], line);
                painter.line_segment([at(0.8, -0.8), at(-0.8, 0.8)], line);
            }
            How::Running => {
                painter.circle_filled(at(0.0, 0.0), s * 0.8, c);
            }
            How::Stopped => {
                painter.rect_filled(egui::Rect::from_center_size(at(0.0, 0.0), egui::Vec2::splat(s * 1.5)), 1.0, c);
            }
        }
        let text_c = if matches!(m.how, How::Failed(_)) { c } else { weak };
        let w = painter.text(egui::pos2(x + s * 2.0 + 5.0, y), egui::Align2::LEFT_CENTER, what, font.clone(), text_c);
        *used += w.right() - x + char_w * 1.5;
        let whole = egui::Rect::from_min_max(egui::pos2(x, r.top()), egui::pos2(w.right(), r.bottom()));
        if pointer.is_some_and(|p| whole.contains(p)) && m.how != How::Running {
            egui::Tooltip::always_open(ctx.clone(), ui.layer_id(), id.with("ran"), egui::PopupAnchor::Pointer).show(|ui| {
                if let How::Failed(e) = &m.how {
                    ui.label(e);
                }
                ui.label(egui::RichText::new(format!("{} {} · {time}", crate::i18n::t("Выполнялся в", "Ran at"), m.when)).small().weak());
            });
        }
    }
}

/// The lamp by the caret's line when something offers itself, and the
/// quick actions' menu (the lamp's click, Ctrl+.).
#[allow(clippy::too_many_arguments)]
fn quick_ui(ui: &egui::Ui, ctx: &egui::Context, id: egui::Id, text: &mut String, st: &mut EditorState, output: &egui::text_edit::TextEditOutput, gutter: f32, row_h: f32, cx: &Ctx, out: &mut Out) {
    let tr = crate::i18n::t;
    let gp = output.galley_pos.to_vec2();
    let hash = text_hash(text);
    let sel = output.cursor_range.map(|r| (byte_of(text, r.primary.index.0), byte_of(text, r.secondary.index.0)));
    let place = |b: usize| output.galley.pos_from_cursor(CCursor::new(char_of(text, b))).translate(gp);
    let mut open: Option<(usize, usize)> = None;
    if let Some((p, s)) = sel.filter(|_| cx.settings.quick_lamp && !cx.read_only && output.response.has_focus()) {
        let key = (hash, p, s);
        if st.lamp.as_ref().is_none_or(|l| l.0 != key) {
            st.lamp = Some((key, std::time::Instant::now(), None));
        }
        let l = st.lamp.as_mut().unwrap();
        let wait = std::time::Duration::from_millis(400);
        if l.2.is_none() {
            if l.1.elapsed() >= wait {
                l.2 = Some(fixes_at(text, p.min(s)..p.max(s), cx).iter().any(|f| f.lit));
            } else {
                ctx.request_repaint_after(wait - l.1.elapsed());
            }
        }
        if l.2 == Some(true) {
            let y = place(p).center().y;
            let c = egui::pos2(output.galley_pos.x - gutter + 8.0, y);
            let hit = egui::Rect::from_center_size(c, egui::vec2(14.0, row_h));
            let r = ui.interact(hit, id.with("lamp"), egui::Sense::click()).on_hover_text(format!("{} ({})", tr("Быстрые действия", "Quick actions"), crate::keys::label(&cx.settings.keys, crate::keys::Cmd::Quick)));
            let yellow = if cx.dark { Color32::from_rgb(250, 205, 80) } else { Color32::from_rgb(215, 150, 0) };
            let yellow = if r.hovered() { yellow } else { yellow.gamma_multiply(0.85) };
            let (painter, k) = (ui.painter(), (cx.settings.font_size * 0.3).clamp(3.0, 6.0));
            // (Over an error's dot.)
            painter.circle_filled(c, k + 2.0, ui.visuals().extreme_bg_color);
            painter.circle_filled(c - egui::vec2(0.0, k * 0.3), k, yellow);
            for d in [0.95, 1.4] {
                painter.hline(c.x - k * 0.45..=c.x + k * 0.45, c.y + k * d, Stroke::new(1.2, yellow));
            }
            if r.clicked() {
                open = Some((p.min(s), p.max(s)));
            }
        }
    }
    if let Some((a, b)) = open {
        open_quick(st, text, a, b, cx);
        ctx.memory_mut(|m| m.request_focus(id));
        return;
    }
    if st.quick.as_ref().is_some_and(|m| m.of != hash) {
        st.quick = None;
    }
    let Some(m) = st.quick.as_mut() else { return };
    let mut done: Option<usize> = None;
    let area = egui::Area::new(id.with("quick")).order(egui::Order::Foreground).constrain(true).fixed_pos(place(m.at.min(text.len())).left_bottom() + egui::vec2(0.0, 2.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_min_width(300.0);
            ui.set_max_width(560.0);
            if m.fixes.is_empty() {
                ui.label(egui::RichText::new(tr("Здесь предложить нечего", "Nothing to offer here")).weak());
                return;
            }
            let moved = ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
            for (k, f) in m.fixes.iter().enumerate() {
                let sel = k == m.sel;
                let r = ui.add(egui::Button::selectable(sel, &f.title).frame_when_inactive(sel).truncate());
                if r.hovered() && moved {
                    m.sel = k;
                }
                if r.clicked() {
                    done = Some(k);
                }
            }
            // What it puts in.
            if m.fixes.get(m.sel).is_some_and(|f| f.edits.is_empty()) {
                ui.add_space(4.0);
                ui.label(egui::RichText::new(crate::sql::garble::bytes_tip()).weak());
            } else if let Some(f) = m.fixes.get(m.sel) {
                ui.add_space(4.0);
                let longest = f.edits.iter().map(|e| e.1.trim_matches('\n')).max_by_key(|s| s.len()).unwrap_or("");
                let mut lines: Vec<String> = longest.lines().take(8).map(|l| if l.chars().count() > 70 { l.chars().take(69).chain(['…']).collect() } else { l.to_string() }).collect();
                if longest.lines().count() > 8 {
                    lines.push("…".into());
                }
                ui.label(egui::RichText::new(lines.join("\n")).monospace().weak());
            }
            ui.label(egui::RichText::new(tr("↑↓ выбор · Enter применить · Esc закрыть", "↑↓ choose · Enter do it · Esc close")).weak().small());
        });
    });
    if let Some(f) = done.and_then(|k| st.quick.take().and_then(|m| m.fixes.into_iter().nth(k))) {
        do_fix(ctx, id, text, &f, out);
        ctx.memory_mut(|m| m.request_focus(id));
    } else if ctx.input(|i| i.pointer.any_pressed()) && !area.response.contains_pointer() {
        st.quick = None;
    }
}

/// The snippets' list (Ctrl+J), by the caret: found by what's typed, the
/// one on shown as it'd go in.
fn snip_list_ui(ctx: &egui::Context, id: egui::Id, text: &mut String, st: &mut EditorState, output: &egui::text_edit::TextEditOutput, cx: &Ctx, out: &mut Out) {
    let tr = crate::i18n::t;
    if st.snip_list.as_ref().is_some_and(|l| l.of != text_hash(text) || l.pick.end > text.len()) {
        st.snip_list = None;
    }
    let Some(l) = st.snip_list.as_mut() else { return };
    let found = snippets_found(&l.q, cx);
    l.sel = l.sel.min(found.len().saturating_sub(1));
    let gp = output.galley_pos.to_vec2();
    let at = output.galley.pos_from_cursor(CCursor::new(char_of(text, l.pick.start))).translate(gp).left_bottom() + egui::vec2(0.0, 2.0);
    let mut done: Option<usize> = None;
    let mut settings = false;
    let mut save = false;
    let area = egui::Area::new(id.with("snippets")).order(egui::Order::Foreground).constrain(true).fixed_pos(at).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_min_width(420.0);
            ui.set_max_width(620.0);
            let q = if l.q.is_empty() { egui::RichText::new(tr("наберите, чтобы найти", "type to find")).weak() } else { egui::RichText::new(format!("{}▏", l.q)) };
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("✂ {}", tr("Сниппеты", "Snippets"))).strong());
                ui.label(egui::RichText::new("🔎").weak());
                ui.label(q);
            });
            ui.separator();
            if found.is_empty() {
                ui.label(egui::RichText::new(tr("ничего не нашлось", "nothing found")).weak());
            }
            let moved = ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO);
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                for (k, s) in found.iter().enumerate() {
                    let on = k == l.sel;
                    let r = ui.add(egui::Button::selectable(on, egui::RichText::new(format!("{}   {}", s.key, s.about))).frame_when_inactive(on).truncate());
                    if on {
                        r.scroll_to_me(None);
                    }
                    if r.hovered() && moved {
                        l.sel = k;
                    }
                    if r.clicked() {
                        done = Some(k);
                    }
                }
            });
            // As it'd go in (with the pick, where it takes it).
            if let Some(s) = found.get(l.sel) {
                ui.add_space(4.0);
                let picked = text.get(l.pick.clone()).unwrap_or("");
                let laid = crate::snippets::lay(&snippet_body(s, cx), &crate::snippets::Vars { selection: picked, user: cx.db.user, indent: "", case: None });
                let mut lines: Vec<String> = laid.text.lines().take(12).map(|l| if l.chars().count() > 80 { l.chars().take(79).chain(['…']).collect() } else { l.to_string() }).collect();
                if laid.text.lines().count() > 12 {
                    lines.push("…".into());
                }
                egui::Frame::NONE.fill(ui.visuals().extreme_bg_color).corner_radius(4.0).inner_margin(6.0).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(egui::RichText::new(lines.join("\n")).monospace());
                });
            }
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(tr("↑↓ выбор · Enter вставить · Tab — к следующему полю · Esc закрыть", "↑↓ choose · Enter put in · Tab: to the next field · Esc close")).weak().small());
            });
            ui.horizontal(|ui| {
                if !l.pick.is_empty() && ui.small_button(tr("Сохранить выделенное как сниппет…", "Save the pick as a snippet…")).clicked() {
                    save = true;
                }
                if ui.small_button(tr("Настроить сниппеты…", "Set up snippets…")).clicked() {
                    settings = true;
                }
            });
        });
    });
    if let Some(k) = done {
        let pick = l.pick.clone();
        st.snip_list = None;
        if let Some(s) = found.get(k) {
            put_snippet(ctx, id, text, st, pick, &snippet_body(s, cx), cx, out);
        }
        ctx.memory_mut(|m| m.request_focus(id));
    } else if save || settings {
        let pick = l.pick.clone();
        st.snip_list = None;
        out.actions.push(Action::Snippet(save.then(|| text[pick].to_string())));
    } else if ctx.input(|i| i.pointer.any_pressed()) && !area.response.contains_pointer() {
        st.snip_list = None;
    }
}

/// The card about the table or column the pointer rests on.
fn hover_card(ui: &egui::Ui, ctx: &egui::Context, id: egui::Id, text: &str, st: &mut EditorState, output: &egui::text_edit::TextEditOutput, cx: &Ctx, not_now: bool) {
    if ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(_) | egui::Event::Key { pressed: true, .. }))) {
        st.hover.typed();
    }
    if ctx.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
        st.hover.moved();
    }
    let busy = not_now || !cx.settings.hover_cards || st.popup.is_some() || st.quick.is_some() || st.rename.is_some() || ctx.input(|i| i.pointer.any_down() || i.modifiers.command);
    let Some(pos) = output.response.hover_pos().filter(|_| !busy) else {
        st.hover.clear();
        return;
    };
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$' || c == '#';
    let b = byte_of(text, output.galley.cursor_from_pos(pos - output.galley_pos).index.0);
    // (The caret's place is between letters: the word on either side.)
    let a = text[..b].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(b, |(i, _)| i);
    let z = text[b..].char_indices().find(|(_, c)| !is_word(*c)).map_or(text.len(), |(i, _)| b + i);
    let at = |b: usize| output.galley.pos_from_cursor(CCursor::new(char_of(text, b))).translate(output.galley_pos.to_vec2());
    let rect = egui::Rect::from_min_max(at(a).min, at(z).max);
    if a == z || !rect.contains(pos) {
        st.hover.clear();
        return;
    }
    let key = st.job.as_ref().map_or(0, |j| j.0);
    let tell = || {
        let var = crate::sql::vars::at(text, a, cx.dialect, cx.rels, cx.settings.blank_line_splits).map(|(_, v)| crate::sql::hover::Name::Var(Box::new(v)));
        var.or_else(|| crate::sql::hover::at(text, a, cx.dialect, cx.rels, cx.lent, cx.settings.blank_line_splits).map(|(_, n)| n))
    };
    if let Some(name) = st.hover.of(ctx, key, a..z, cx.rels.len(), tell) {
        egui::Tooltip::always_open(ctx.clone(), ui.layer_id(), id.with("card"), egui::PopupAnchor::ParentRect(rect)).gap(4.0).show(|ui| crate::card::show(ui, name, cx.db));
    }
}

/// The model's changes: under their text, a green ground (till the text's
/// changed by hand).
fn paint_ai_marks(ui: &egui::Ui, text: &str, st: &mut EditorState, output: &egui::text_edit::TextEditOutput) {
    if st.ai_marks.is_empty() {
        return;
    }
    if st.ai_marks_for != text {
        st.ai_marks.clear();
        st.ai_marks_for.clear();
        return;
    }
    if output.galley.text() != text {
        return;
    }
    let fill = Color32::from_rgba_unmultiplied(80, 200, 110, 46);
    let line = Color32::from_rgb(80, 200, 110);
    let painter = ui.painter().with_clip_rect(output.text_clip_rect);
    let gp = output.galley_pos.to_vec2();
    for r in &st.ai_marks {
        if r.end > text.len() || !text.is_char_boundary(r.start) || !text.is_char_boundary(r.end) {
            continue;
        }
        // Line by line: from its start to its end (or the line's).
        let mut a = r.start;
        while a < r.end {
            let e = text[a..r.end].find('\n').map_or(r.end, |k| a + k);
            let p0 = output.galley.pos_from_cursor(egui::text::CCursor::new(char_of(text, a))).translate(gp);
            let p1 = output.galley.pos_from_cursor(egui::text::CCursor::new(char_of(text, e))).translate(gp);
            let rect = egui::Rect::from_min_max(p0.min, egui::pos2(p1.max.x.max(p0.min.x + 4.0), p0.max.y));
            painter.rect_filled(rect, 2.0, fill);
            painter.line_segment([egui::pos2(output.text_clip_rect.left() + 1.0, p0.min.y), egui::pos2(output.text_clip_rect.left() + 1.0, p0.max.y)], egui::Stroke::new(3.0, line));
            a = e + 1;
        }
    }
}

/// The calls the mouse is over: their parameters' names hidden next frame;
/// kept so while the mouse stays on their lines.
fn hover_calls(ui: &egui::Ui, text: &str, st: &mut EditorState, output: &egui::text_edit::TextEditOutput) {
    let before = st.hover_calls.len();
    let p = ui.ctx().pointer_hover_pos().filter(|p| output.text_clip_rect.contains(*p) && output.response.hovered());
    match (p, st.inlays.as_ref()) {
        (Some(p), Some((_, list))) if output.galley.text() == text => {
            let b = byte_of(text, output.galley.cursor_from_pos(p - output.galley_pos).index.0);
            let line = |x: usize| text[..x.min(text.len())].matches('\n').count();
            let here = line(b);
            st.hover_calls.retain(|c| c.end <= text.len() && line(c.start) <= here && here <= line(c.end));
            for c in list.iter().filter_map(|i| i.call.as_ref()) {
                if c.start <= b && b <= c.end && !st.hover_calls.contains(c) {
                    st.hover_calls.push(c.clone());
                }
            }
        }
        _ => st.hover_calls.clear(),
    }
    if st.hover_calls.len() != before {
        ui.ctx().request_repaint();
    }
}

/// Replaces `r` with `with` and puts the cursor after it (or at "$0").
fn edit(text: &mut String, r: Range<usize>, with: &str) -> usize {
    let (with, mark) = match with.find("$0") {
        Some(i) => (with.replacen("$0", "", 1), Some(i)),
        None => (with.to_string(), None),
    };
    text.replace_range(r.clone(), &with);
    r.start + mark.unwrap_or(with.len())
}

/// These carets from now on (one: just the text's own).
fn set_many(ctx: &egui::Context, id: egui::Id, text: &str, st: &mut EditorState, m: crate::multi::Carets) {
    let c = m.main();
    set_cursor(ctx, id, text, c.head, c.anchor);
    st.many = (m.len() > 1).then(|| (m, text_hash(text)));
    st.many_kind = None;
    st.popup = None;
    ctx.request_repaint();
}

/// The commands that add carets; with several, the typing, deletions,
/// moves, copy and paste go to each. Whether the text changed.
fn many_keys(ui: &egui::Ui, ctx: &egui::Context, id: egui::Id, text: &mut String, st: &mut EditorState, cx: &Ctx) -> bool {
    use crate::keys::Cmd;
    use crate::multi::{Carets, Edit, Move};
    enum Do {
        Edit(Edit),
        Paste(String),
        Copy(bool),
        Go(Move, bool),
    }
    let own = egui::text_edit::TextEditState::load(ctx, id).and_then(|s| s.cursor.char_range()).map_or((text.len(), text.len()), |r| (byte_of(text, r.secondary.index.0), byte_of(text, r.primary.index.0)));
    // The text or its caret changed by something else: one caret again.
    if st.many.as_ref().is_some_and(|(m, h)| (m.main().anchor, m.main().head) != own || *h != text_hash(text)) {
        st.many = None;
    }
    let cmds: Vec<Cmd> = ui.input_mut(|i| {
        let mut v = Vec::new();
        for c in [Cmd::NextSame, Cmd::AllSame, Cmd::DropSame, Cmd::CaretUp, Cmd::CaretDown] {
            while crate::keys::take(i, &cx.settings.keys, c) {
                v.push(c);
            }
        }
        v
    });
    if !cmds.is_empty() {
        let mut m = st.many.take().map_or_else(|| Carets::one(own.0, own.1), |m| m.0);
        for c in cmds {
            match c {
                Cmd::NextSame => m.add_next(text),
                Cmd::AllSame => m.add_all(text),
                Cmd::DropSame => m.drop_last(),
                _ => m.add_line(text, c == Cmd::CaretUp),
            }
        }
        st.block = None;
        set_many(ctx, id, text, st, m);
    }
    if st.many.is_none() {
        return false;
    }
    let (tab, pairs) = (cx.settings.tab_width.max(1), cx.settings.auto_pairs);
    let mac = cfg!(target_os = "macos");
    let mut todo: Vec<Do> = Vec::new();
    ui.input_mut(|i| {
        i.events.retain(|e| {
            let mut go = |d: Do| {
                todo.push(d);
                false
            };
            match e {
                egui::Event::Text(t) => go(Do::Edit(Edit::Type(t.clone(), pairs))),
                egui::Event::Ime(egui::ImeEvent::Commit(t)) => go(Do::Edit(Edit::Type(t.clone(), pairs))),
                egui::Event::Ime(egui::ImeEvent::Preedit { .. }) => false,
                egui::Event::Paste(t) => go(Do::Paste(t.clone())),
                egui::Event::Copy => go(Do::Copy(false)),
                egui::Event::Cut => go(Do::Copy(true)),
                egui::Event::Key { key, pressed: true, modifiers: m, .. } => {
                    let word = if mac { m.alt } else { m.command };
                    // (A Mac's ⌘← is the line's start.)
                    let edge = mac && m.command;
                    if m.alt && !mac {
                        return true;
                    }
                    match key {
                        Key::Backspace => go(Do::Edit(Edit::Backspace { word, pairs })),
                        Key::Delete => go(Do::Edit(Edit::Delete { word })),
                        Key::Enter if !m.command && !m.alt => go(Do::Edit(Edit::Enter { tab })),
                        Key::Tab if !m.command && !m.alt => go(Do::Edit(if m.shift { Edit::Untab { tab } } else { Edit::Tab { tab } })),
                        Key::ArrowLeft => go(Do::Go(if edge { Move::Home } else if word { Move::WordLeft } else { Move::Left }, m.shift)),
                        Key::ArrowRight => go(Do::Go(if edge { Move::End } else if word { Move::WordRight } else { Move::Right }, m.shift)),
                        Key::ArrowUp if !m.command && !m.alt => go(Do::Go(Move::Up, m.shift)),
                        Key::ArrowDown if !m.command && !m.alt => go(Do::Go(Move::Down, m.shift)),
                        Key::Home if !m.command => go(Do::Go(Move::Home, m.shift)),
                        Key::End if !m.command => go(Do::Go(Move::End, m.shift)),
                        _ => true,
                    }
                }
                _ => true,
            }
        });
    });
    if todo.is_empty() {
        return false;
    }
    let Some((mut m, mut hash)) = st.many.take() else { return false };
    let mut changed = false;
    for d in todo {
        let edit = match d {
            Do::Go(to, pick) => {
                m.go(text, to, pick);
                st.many_kind = None;
                continue;
            }
            Do::Copy(cut) => {
                let s = m.text(text);
                if s.is_empty() {
                    continue;
                }
                ctx.copy_text(s);
                if !cut {
                    continue;
                }
                // (What's picked goes; a bare caret takes nothing.)
                Edit::Paste(vec![String::new()])
            }
            Do::Paste(t) => Edit::Paste(m.pieces(&t)),
            Do::Edit(e) => e,
        };
        if cx.read_only {
            continue;
        }
        let kind = match &edit {
            Edit::Type(..) => Some(0),
            Edit::Backspace { .. } => Some(1),
            Edit::Delete { .. } => Some(2),
            _ => None,
        };
        let was = (m.clone(), m.main());
        if kind.is_none() || kind != st.many_kind {
            undo_point(ctx, id, text, Some((was.1.anchor, was.1.head)));
            st.many_log.push_back((hash, was.0));
        }
        st.many_kind = kind;
        let edits = m.edit(text, &edit);
        if edits.is_empty() {
            continue;
        }
        // A keyword typed at each takes the style's case (the same length).
        let fo = cx.settings.format;
        if let (Edit::Type(s, _), true, true) = (&edit, fo.case_while_typing, m.len() <= 50) {
            if s.len() == 1 {
                let ends: Vec<_> = m.all().iter().filter(|c| c.anchor == c.head && text[..c.head].ends_with(s.as_str())).collect();
                for c in ends {
                    if let Some((r, w)) = crate::sql::autocase::on_typed(text, c.head - 1, cx.dialect, fo.keywords) {
                        text.replace_range(r, &w);
                    }
                }
            }
        }
        for f in st.folds.iter_mut() {
            *f = crate::multi::moved(&edits, *f, false);
        }
        changed = true;
        hash = text_hash(text);
        st.many_log.push_back((hash, m.clone()));
        while st.many_log.len() > 200 {
            st.many_log.pop_front();
        }
    }
    let c = m.main();
    set_cursor(ctx, id, text, c.head, c.anchor);
    st.many = (m.len() > 1).then_some((m, hash));
    st.popup = None;
    changed
}

/// The carets besides the text's own, and their picks (those on screen).
fn paint_many(ui: &egui::Ui, text: &str, st: &EditorState, output: &egui::text_edit::TextEditOutput, under: egui::layers::ShapeIdx, radius: f32, dark: bool) {
    // (While Alt is down for a click: those there were.)
    let held = st.alt_from.as_ref().filter(|_| st.block.is_none_or(|b| b.anchor == b.head));
    let Some(m) = st.many.as_ref().map(|m| &m.0).or(held).filter(|m| m.fit(text)) else { return };
    let gp = output.galley_pos;
    let clip = ui.clip_rect().intersect(output.text_clip_rect);
    // (A huge text: only the shown part's counted through.)
    let edge = |y: f32| output.galley.cursor_from_pos(egui::vec2(0.0, y - gp.y)).index.0;
    let (from, to) = (line_start(text, byte_of(text, edge(clip.top()))), line_end(text, byte_of(text, edge(clip.bottom()))));
    let (mut at, mut n) = (from, char_of(text, from));
    let mut chars = |b: usize| {
        let b = b.clamp(from, to).max(at);
        n += text[at..b].chars().count();
        at = b;
        CCursor::new(n)
    };
    let base = ui.visuals().selection.bg_fill;
    let fill = Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), if dark { 120 } else { 100 });
    let stroke = ui.visuals().text_cursor.stroke;
    let stroke = Stroke::new(stroke.width.max(1.5), stroke.color);
    let painter = ui.painter().with_clip_rect(clip);
    let main = m.main();
    let mut shapes = Vec::new();
    for c in m.all().iter().filter(|c| c.range().end >= from && c.range().start <= to) {
        let r = c.range();
        let (a, b) = (chars(r.start), chars(r.end));
        if *c != main && a != b {
            let rows = selection_rows(&output.galley, gp - egui::vec2(output.galley.rect.left(), 0.0), &CCursorRange::two(a, b));
            shapes.push(egui::Shape::mesh(rounded_rows(&rows, radius, fill)));
        }
        if (from..=to).contains(&c.head) {
            let p = output.galley.pos_from_cursor(if c.head == r.start { a } else { b }).translate(gp.to_vec2());
            painter.line_segment([p.center_top(), p.center_bottom()], stroke);
        }
    }
    if st.block.is_none() {
        ui.painter().set(under, egui::Shape::Vec(shapes));
    }
}

/// The block selection: made by the mouse (Alt held), the text's caret
/// kept at its head, its columns painted under the text, a tall caret when
/// it's thin.
#[allow(clippy::too_many_arguments)]
fn block_mouse_and_paint(ui: &egui::Ui, ctx: &egui::Context, id: egui::Id, text: &str, st: &mut EditorState, output: &egui::text_edit::TextEditOutput, alt_press: bool, under: egui::layers::ShapeIdx, char_w: f32) {
    use crate::block::{self, Block};
    let gp = output.galley_pos;
    let to_lc = |pos: egui::Pos2| {
        let c = output.galley.cursor_from_pos(pos - gp);
        let line = text[..byte_of(text, c.index.0)].matches('\n').count();
        (line, ((pos.x - gp.x) / char_w).round().max(0.0) as usize)
    };
    if st.block_drag {
        if alt_press {
            if let Some(o) = ctx.input(|i| i.pointer.press_origin()) {
                let (l, c) = to_lc(o);
                st.block = Some(Block::at(l, c));
            }
        }
        if let (Some(b), Some(p)) = (st.block.as_mut(), ctx.input(|i| i.pointer.interact_pos())) {
            b.head = to_lc(p);
        }
        if !ctx.input(|i| i.pointer.primary_down()) {
            st.block_drag = false;
            let from = st.alt_from.take();
            // Just a click: a caret more there (or one less).
            if let Some(b) = st.block.filter(|b| b.anchor == b.head) {
                st.block = None;
                let spot = ctx.input(|i| i.pointer.interact_pos()).map(|p| byte_of(text, output.galley.cursor_from_pos(p - gp).index.0));
                if let (Some(mut m), Some(at)) = (from.filter(|m| m.fit(text)), spot.or(Some(block::caret(text, &b)))) {
                    m.toggle(at);
                    set_many(ctx, id, text, st, m);
                }
            }
        }
    }
    let Some(b) = st.block else { return };
    let sp = block::spans(text);
    let (l0, l1) = b.lines();
    let (c0, c1) = b.cols();
    // The text's caret at the block's head (no selection of its own).
    let at = block::caret(text, &b);
    if output.cursor_range.is_none_or(|r| r.primary != r.secondary || byte_of(text, r.primary.index.0) != at) {
        set_cursor(ctx, id, text, at, at);
        ctx.request_repaint();
    }
    let row = |l: usize| {
        let ci = char_of(text, sp[l.min(sp.len() - 1)].0);
        output.galley.pos_from_cursor(egui::text::CCursor::new(ci)).translate(gp.to_vec2())
    };
    let x = |c: usize| gp.x + c as f32 * char_w;
    let fill = ui.visuals().selection.bg_fill;
    let mut shapes = Vec::new();
    if c0 < c1 {
        for l in l0..=l1.min(sp.len() - 1) {
            let r = row(l);
            if r.height() > 0.5 {
                shapes.push(egui::Shape::rect_filled(egui::Rect::from_x_y_ranges(x(c0)..=x(c1), r.y_range()), 0.0, fill));
            }
        }
    }
    ui.painter().set(under, egui::Shape::Vec(shapes));
    let stroke = ui.visuals().text_cursor.stroke;
    // Stuck to the lines' ends: a caret at each.
    if b.tail {
        for (l, c) in block::tail_spots(text, &b) {
            let r = row(l);
            if r.height() > 0.5 {
                ui.painter().line_segment([egui::pos2(x(c), r.top()), egui::pos2(x(c), r.bottom())], egui::Stroke::new(stroke.width.max(1.5), stroke.color));
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
        return;
    }
    // A caret as tall as the block, where typing goes.
    let (top, bottom) = (row(l0).top(), row(l1).bottom());
    let cx = if b.head.1 == c1 { x(c1) } else { x(c0) };
    ui.painter().line_segment([egui::pos2(cx, top), egui::pos2(cx, bottom)], egui::Stroke::new(stroke.width.max(1.5), stroke.color));
    ctx.request_repaint_after(std::time::Duration::from_millis(500));
}

/// A selection's rows on screen (as egui lays them: a selected line end
/// shows as half a row's height).
fn selection_rows(g: &egui::Galley, at: egui::Pos2, cr: &egui::text_selection::CCursorRange) -> Vec<egui::Rect> {
    let [a, b] = cr.sorted_cursors();
    if a == b || g.rows.is_empty() {
        return Vec::new();
    }
    let (la, lb) = (g.layout_from_cursor(a), g.layout_from_cursor(b));
    let mut out = Vec::new();
    for ri in la.row..=lb.row.min(g.rows.len() - 1) {
        let pr = &g.rows[ri];
        let left = if ri == la.row { pr.row.x_offset(la.column) } else { 0.0 };
        let right = if ri == lb.row {
            pr.row.x_offset(lb.column)
        } else {
            pr.row.size.x + if pr.ends_with_newline { pr.row.height() / 2.0 } else { 0.0 }
        };
        if right - left < 0.5 {
            continue;
        }
        let o = at + pr.pos.to_vec2();
        out.push(egui::Rect::from_min_max(egui::pos2(o.x + left, o.y), egui::pos2(o.x + right, o.y + pr.row.size.y)));
    }
    out
}

/// Rows stacked into one shape: its outer corners rounded, and where a
/// row sticks out past the next, the inner corner filled round too.
fn rounded_rows(rows: &[egui::Rect], radius: f32, color: Color32) -> egui::Mesh {
    use std::f32::consts::FRAC_PI_2;
    const STEPS: usize = 6;
    let mut mesh = egui::Mesh::default();
    // A fan from `c` through `pts`.
    let fan = |mesh: &mut egui::Mesh, c: egui::Pos2, pts: &[egui::Pos2], closed: bool| {
        let i0 = mesh.vertices.len() as u32;
        mesh.colored_vertex(c, color);
        for p in pts {
            mesh.colored_vertex(*p, color);
        }
        let n = pts.len() as u32;
        for k in 0..n {
            if k + 1 == n && !closed {
                break;
            }
            mesh.add_triangle(i0, i0 + 1 + k, i0 + 1 + (k + 1) % n);
        }
    };
    // Touching and overlapping: the same shape.
    let joined = |a: &egui::Rect, b: &egui::Rect| (a.bottom() - b.top()).abs() < 1.0 && a.right() > b.left() + 0.5 && a.left() < b.right() - 0.5;
    for (i, r) in rows.iter().enumerate() {
        let up = i.checked_sub(1).map(|j| rows[j]).filter(|u| joined(u, r));
        let down = rows.get(i + 1).copied().filter(|d| joined(r, d));
        let h = r.height();
        let lim = |d: f32| radius.min(h / 2.0).min(r.width() / 2.0).min(d / 2.0);
        // Outer radius of a corner, given the neighbour's edge there
        // (None: no neighbour) and on which side being further out rounds it.
        let outer = |n: Option<f32>, mine: f32, out_is_less: bool| match n {
            None => lim(f32::INFINITY),
            Some(x) if (out_is_less && x > mine + 0.5) || (!out_is_less && x < mine - 0.5) => lim((x - mine).abs()),
            _ => 0.0,
        };
        let nw = outer(up.map(|u| u.left()), r.left(), true);
        let ne = outer(up.map(|u| u.right()), r.right(), false);
        let sw = outer(down.map(|d| d.left()), r.left(), true);
        let se = outer(down.map(|d| d.right()), r.right(), false);
        // The row: a convex outline, clockwise.
        let mut pts: Vec<egui::Pos2> = Vec::new();
        let mut corner = |c: egui::Pos2, ix: f32, iy: f32, rr: f32, rev: bool| {
            if rr <= 0.1 {
                pts.push(c);
                return;
            }
            let center = c + egui::vec2(ix * rr, iy * rr);
            let mut arc: Vec<egui::Pos2> = (0..=STEPS)
                .map(|k| {
                    let f = k as f32 / STEPS as f32 * FRAC_PI_2;
                    center + egui::vec2(-ix * f.cos(), -iy * f.sin()) * rr
                })
                .collect();
            if rev {
                arc.reverse();
            }
            pts.extend(arc);
        };
        corner(r.left_top(), 1.0, 1.0, nw, false);
        corner(r.right_top(), -1.0, 1.0, ne, true);
        corner(r.right_bottom(), -1.0, -1.0, se, false);
        corner(r.left_bottom(), 1.0, -1.0, sw, true);
        fan(&mut mesh, r.center(), &pts, true);
        // Inner corners: where the neighbour sticks out past this row, the
        // angle between them filled round.
        let mut inner = |c: egui::Pos2, dx: f32, dy: f32, d: f32| {
            let rr = lim(d);
            if rr <= 0.1 {
                return;
            }
            let center = c + egui::vec2(dx * rr, dy * rr);
            let arc: Vec<egui::Pos2> = (0..=STEPS)
                .map(|k| {
                    let f = k as f32 / STEPS as f32 * FRAC_PI_2;
                    center + egui::vec2(-dx * f.sin(), -dy * f.cos()) * rr
                })
                .collect();
            fan(&mut mesh, c, &arc, false);
        };
        if let Some(u) = up {
            if u.left() < r.left() - 0.5 {
                inner(r.left_top(), -1.0, 1.0, r.left() - u.left());
            }
            if u.right() > r.right() + 0.5 {
                inner(r.right_top(), 1.0, 1.0, u.right() - r.right());
            }
        }
        if let Some(d) = down {
            if d.left() < r.left() - 0.5 {
                inner(r.left_bottom(), -1.0, -1.0, r.left() - d.left());
            }
            if d.right() > r.right() + 0.5 {
                inner(r.right_bottom(), 1.0, -1.0, d.right() - r.right());
            }
        }
    }
    mesh
}

/// A rounded frame a whole screen pixel wide, on the pixel grid (at any
/// scale); its corners gone over again, faintly, so their smoothed pixels
/// don't come out paler than the sides.
pub fn crisp_frame(painter: &egui::Painter, rect: egui::Rect, radius: f32, color: Color32, ppp: f32) {
    let px = 1.0 / ppp;
    let w = px * ppp.round().max(1.0);
    let snap = |v: f32| (v * ppp).round() / ppp;
    let r = egui::Rect::from_min_max(egui::pos2(snap(rect.left()) + w / 2.0, snap(rect.top()) + w / 2.0), egui::pos2(snap(rect.right()) - w / 2.0, snap(rect.bottom()) - w / 2.0));
    painter.rect_stroke(r, radius, Stroke::new(w, color), egui::StrokeKind::Middle);
    // The corners once more, faintly: their smoothed pixels as strong as
    // the sides'.
    let k = radius + w;
    let faint = color.gamma_multiply(0.5);
    for (cx, cy) in [(r.left(), r.top()), (r.right(), r.top()), (r.left(), r.bottom()), (r.right(), r.bottom())] {
        let clip = egui::Rect::from_center_size(egui::pos2(cx, cy), egui::vec2(k * 2.0, k * 2.0));
        painter.with_clip_rect(clip.intersect(painter.clip_rect())).rect_stroke(r, radius, Stroke::new(w, faint), egui::StrokeKind::Middle);
    }
}

/// The name at `at` (letters, digits, _ $ #, or a quoted one).
/// The function, operator or keyword at byte `at` the reference has help
/// for: where it is and its entry. Not a qualified name (schema.f), not a
/// column named like a function (no bracket after it).
pub fn help_at(text: &str, at: usize, d: crate::sql::Dialect) -> Option<(Range<usize>, usize)> {
    let at = floor(text, at.min(text.len()));
    // A directive's word (-- @for).
    let ls = line_start(text, at);
    let line = &text[ls..line_end(text, at)];
    let body = line.trim_start();
    if body.starts_with("--") && crate::script::shape(body).is_some() {
        let k = ls + line.find('@')?;
        let w: String = text[k + 1..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        if at < k || at > k + 1 + w.len() {
            return None;
        }
        let e = crate::sql::help::lookup_in(&format!("@{}", w.to_ascii_lowercase()), d, false, &["directive".to_string()]).or_else(|| crate::sql::help::lookup_in("@set", d, false, &["directive".to_string()]))?;
        let idx = crate::sql::help::entries().iter().position(|x| std::ptr::eq(x, e))?;
        return Some((k..k + 1 + w.len(), idx));
    }
    let r = crate::sql::statement_at(text, at, d, false).filter(|r| r.start <= at && at <= r.end).unwrap_or(0..text.len());
    let (place, idx) = crate::sql::help::at(&text[r.clone()], at - r.start, d)?;
    Some((r.start + place.start..r.start + place.end, idx))
}

fn name_at(text: &str, at: usize) -> Option<Range<usize>> {
    let at = floor(text, at.min(text.len()));
    let is = |c: char| c.is_alphanumeric() || c == '_' || c == '$' || c == '#';
    let a = text[..at].char_indices().rev().take_while(|(_, c)| is(*c)).last().map_or(at, |(i, _)| i);
    let b = text[at..].char_indices().find(|(_, c)| !is(*c)).map_or(text.len(), |(i, _)| at + i);
    (b > a).then_some(a..b)
}

/// Ctrl held: the name under the pointer underlined, a hand; a click goes
/// where it leads — in the text (an alias's table, a CTE, the script's own
/// function: picked and lit), or to the database (an action).
fn follow_links(ui: &mut egui::Ui, ctx: &egui::Context, id: egui::Id, text: &str, st: &mut EditorState, output: &egui::text_edit::TextEditOutput, cx: &Ctx, out: &mut Out) {
    let gp = output.galley_pos;
    let rect_of = |r: &Range<usize>| {
        let a = output.galley.pos_from_cursor(CCursor::new(char_of(text, r.start))).translate(gp.to_vec2());
        let b = output.galley.pos_from_cursor(CCursor::new(char_of(text, r.end))).translate(gp.to_vec2());
        egui::Rect::from_min_max(a.min, egui::pos2(b.max.x.max(a.min.x + 2.0), a.max.y))
    };
    // The place led to, lit a moment.
    if let Some((r, since)) = st.flash.clone() {
        let t = since.elapsed().as_secs_f32();
        if t > 1.4 || r.end > text.len() {
            st.flash = None;
        } else {
            let k = (1.0 - t / 1.4).clamp(0.0, 1.0);
            let c = ui.visuals().selection.stroke.color;
            let rect = rect_of(&r).expand2(egui::vec2(2.0, 1.0));
            ui.painter().rect_filled(rect, 3.0, ui.visuals().selection.bg_fill.gamma_multiply(0.6 * k));
            ui.painter().rect_stroke(rect, 3.0, egui::Stroke::new(1.5, c.gamma_multiply(k)), egui::StrokeKind::Outside);
            ctx.request_repaint();
        }
    }
    if !ctx.input(|i| i.modifiers.command) {
        return;
    }
    let Some(pos) = ctx.pointer_hover_pos().filter(|p| output.response.rect.contains(*p)) else { return };
    let at = byte_of(text, output.galley.cursor_from_pos(pos - gp).index.0);
    // A SELECT's `*`: the columns it stands for.
    let star_here = text.get(at..).is_some_and(|r| r.starts_with('*')) || (at > 0 && text.get(at - 1..at) == Some("*"));
    if star_here {
        let at_star = if text.get(at..).is_some_and(|r| r.starts_with('*')) { at } else { at - 1 };
        // (A script's &x put in first: "from bis.calls_&m".)
        let star = match crate::sql::complete::resolved_at(text, at_star, cx.dialect) {
            Some((t, map, a)) => crate::sql::complete::star_at(&t, a, cx.dialect, cx.rels, cx.lent).map(|(r, c, q)| (crate::sql::complete::back(&map, r.start, false)..crate::sql::complete::back(&map, r.end, true), c, q)),
            None => crate::sql::complete::star_at(text, at_star, cx.dialect, cx.rels, cx.lent),
        };
        if let Some((range, cols, qualify)) = star {
            let wr = rect_of(&(at_star..at_star + 1));
            if wr.expand(3.0).contains(pos) {
                ui.painter().hline(wr.x_range(), wr.bottom() - 1.0, egui::Stroke::new(1.2, ui.visuals().hyperlink_color));
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                if output.response.clicked() {
                    out.actions.push(Action::Star { cols, range, editor: id, qualify, at: pos });
                }
                return;
            }
        }
    }
    // A package's own function: from its heading to its other place, from
    // a call to its body.
    if output.response.clicked() && name_at(text, at).is_some_and(|w| rect_of(&w).expand(2.0).contains(pos)) {
        if let Some(p) = crate::sql::twin::jump(text, cx.other, at, cx.dialect) {
            if p.other {
                out.actions.push(Action::Part(p.at));
            } else {
                st.go_to(p.at);
                ctx.request_repaint();
            }
            return;
        }
    }
    // A function, operator or keyword the reference knows: its help.
    if let Some((r, entry)) = help_at(text, at, cx.dialect) {
        let wr = rect_of(&r);
        if wr.expand(2.0).contains(pos) {
            ui.painter().hline(wr.x_range(), wr.bottom() - 1.0, egui::Stroke::new(1.2, ui.visuals().hyperlink_color));
            ctx.set_cursor_icon(egui::CursorIcon::Help);
            if output.response.clicked() {
                out.actions.push(Action::Help { entry, at: pos });
            }
            return;
        }
    }
    let Some(mut word) = name_at(text, at) else { return };
    // A name made with a script's &x: as it comes out (calls_&m → calls_062026).
    let resolved = crate::sql::complete::resolved_at(text, word.start, cx.dialect);
    if let Some((_, map, _)) = &resolved {
        loop {
            let Some((r, _)) = map.iter().find(|(r, _)| r.start == word.end) else { break };
            word.end = name_at(text, r.end).filter(|w| w.start == r.end).map_or(r.end, |w| w.end);
        }
    }
    let wr = rect_of(&word);
    if !wr.expand(2.0).contains(pos) {
        return;
    }
    let link = ui.visuals().hyperlink_color;
    ui.painter().hline(wr.x_range(), wr.bottom() - 1.0, egui::Stroke::new(1.2, link));
    ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    if !output.response.clicked() {
        return;
    }
    let has_col = |t: &str, c: &str| cx.rels.iter().any(|r| r.name.eq_ignore_ascii_case(t) && r.cols.iter().any(|(n, _)| n.eq_ignore_ascii_case(c)));
    // A call of the script's own @fun (f(…), x | f): where it's made.
    let called = text[word.end..].trim_start().starts_with('(') || text[..word.start].trim_end().ends_with('|');
    let own_fun = if called && text.contains('@') { crate::script::fun_at(text, &text[word.clone()], cx.dialect).filter(|r| !r.contains(&word.start)) } else { None };
    let target = match &resolved {
        _ if own_fun.is_some() => own_fun.map(crate::sql::follow::Target::Here),
        Some((t, map, a)) => crate::sql::follow::follow(t, *a, cx.dialect, &has_col).map(|x| match x.1 {
            crate::sql::follow::Target::Here(r) => crate::sql::follow::Target::Here(crate::sql::complete::back(map, r.start, false)..crate::sql::complete::back(map, r.end, true)),
            o => o,
        }),
        None => crate::sql::follow::follow(text, word.start, cx.dialect, &has_col).map(|x| x.1),
    };
    match target {
        Some(crate::sql::follow::Target::Here(r)) => {
            set_cursor(ctx, id, text, r.start, r.end);
            ui.scroll_to_rect(rect_of(&r), Some(egui::Align::Center));
            st.flash = Some((r, std::time::Instant::now()));
        }
        Some(crate::sql::follow::Target::Object { schema, name, call }) => out.actions.push(Action::Open { schema, name, call }),
        None => {}
    }
}

/// A menu's lines to a package's function's two places; the one chosen.
/// (`code`: in the code's menu, more lines after.)
pub fn twin_menu(ui: &mut egui::Ui, w: &crate::sql::twin::Twin, code: bool) -> Option<crate::sql::twin::Place> {
    let mut go = None;
    for (p, label) in [(&w.decl, t("К объявлению", "To the declaration of")), (&w.body, t("К телу", "To the body of"))] {
        let Some(p) = p else { continue };
        let b = egui::Button::new(format!("ƒ  {label} {}", w.name));
        if ui.add(if code { b.shortcut_text(if cfg!(target_os = "macos") { t("⌘+щелчок", "⌘+click") } else { t("Ctrl+щелчок", "Ctrl+click") }) } else { b }).clicked() {
            go = Some(p.clone());
            ui.close();
        }
    }
    if code && (w.decl.is_some() || w.body.is_some()) {
        ui.separator();
    }
    go
}

fn set_cursor(ctx: &egui::Context, id: egui::Id, text: &str, a: usize, b: usize) {
    let mut st = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    st.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(char_of(text, b)), CCursor::new(char_of(text, a)))));
    st.store(ctx, id);
}

/// An undo point of the editor's own (egui's undo keeps one only once
/// the text stood still a second): `text` with this selection (anchor,
/// caret; None: the one egui has).
fn undo_point(ctx: &egui::Context, id: egui::Id, text: &str, sel: Option<(usize, usize)>) {
    let mut s = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    let r = match sel {
        Some((a, b)) => CCursorRange::two(CCursor::new(char_of(text, b)), CCursor::new(char_of(text, a))),
        None => s.cursor.char_range().unwrap_or_else(|| CCursorRange::one(CCursor::new(text.chars().count()))),
    };
    let mut u = s.undoer();
    u.add_undo(&(r, text.to_string()));
    s.set_undoer(u);
    s.store(ctx, id);
}

/// The id of a tab's editor (a package's parts: each its own undo).
pub fn tab_editor(tab: &str, body: bool) -> egui::Id {
    egui::Id::new(("editor", tab, body))
}

/// A tab's text about to be replaced from outside: `text` can be undone to.
pub fn replacing(ctx: &egui::Context, tab: &str, body: bool, text: &str) {
    undo_point(ctx, tab_editor(tab, body), text, None);
}

/// Where `new` differs from `old` (in `new`), on whole characters: the
/// same bytes before and after, cut back to where characters start (two
/// letters may share their first byte).
fn changed_span(old: &str, new: &str) -> Range<usize> {
    let mut p = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
    while !new.is_char_boundary(p) || !old.is_char_boundary(p) {
        p -= 1;
    }
    let mut tail = old.bytes().rev().zip(new.bytes().rev()).take_while(|(a, b)| a == b).count().min(old.len() - p).min(new.len() - p);
    while !new.is_char_boundary(new.len() - tail) || !old.is_char_boundary(old.len() - tail) {
        tail -= 1;
    }
    p..new.len() - tail
}

/// What closes the brackets a paste (`r` in `text`) left open, those the
/// rest of its statement doesn't close already.
fn closers(text: &str, r: Range<usize>, d: Dialect) -> Option<String> {
    use crate::sql::lex::{self, Tk};
    let part = &text[r.clone()];
    let mut open: Vec<char> = Vec::new();
    for t in lex::lex(part, d) {
        match (t.kind, t.text(part)) {
            (Tk::Open, "(") => open.push(')'),
            (Tk::Open, "[") => open.push(']'),
            (Tk::Close, _) => {
                open.pop();
            }
            _ => {}
        }
    }
    if open.is_empty() {
        return None;
    }
    // Closed further on (before the statement's end) by brackets of no
    // pair there: the outer ones.
    let rest = &text[r.end..];
    let (mut depth, mut spare) = (0usize, 0usize);
    for t in lex::lex(rest, d) {
        match t.kind {
            Tk::Open => depth += 1,
            Tk::Close if depth == 0 => spare += 1,
            Tk::Close => depth -= 1,
            Tk::Semi | Tk::Slash if depth == 0 => break,
            _ => {}
        }
    }
    let need = open.len().saturating_sub(spare);
    (need > 0).then(|| open[open.len() - need..].iter().rev().collect())
}

/// What Enter puts in place of `a..b`: a new line as far in as this one, a
/// level more where a block or a bracket opens ("$0": the caret).
pub(crate) fn new_line(text: &str, a: usize, b: usize, tab: usize) -> String {
    let ls = line_start(text, a);
    let line = &text[ls..a];
    let mut ind = indent_of(line).to_string();
    let trimmed = line.trim_end().to_ascii_uppercase();
    if trimmed.ends_with('(') || ["BEGIN", "THEN", "LOOP", "ELSE", "DECLARE", "IS", "AS"].iter().any(|w| trimmed.ends_with(w) && trimmed[..trimmed.len() - w.len()].ends_with([' ', '\t']) || trimmed == *w) {
        ind += &" ".repeat(tab);
    }
    // A directive's block (-- @for …, -- @else): its lines a level in.
    if line.trim_start().starts_with("--") && text[a..line_end(text, a)].trim().is_empty() && matches!(crate::script::shape(line.trim()), Some(crate::script::Shape::Open | crate::script::Shape::Mid)) {
        ind += &" ".repeat(tab);
    }
    // Between ( and ): the ) on a line of its own.
    let closing = text[b..].starts_with(')') && line.trim_end().ends_with('(');
    if closing { format!("\n{ind}$0\n{}", indent_of(line)) } else { format!("\n{ind}") }
}

fn accept(text: &mut String, p: &Popup, sel: usize) -> usize {
    let (r, insert, skip) = complete::fitted(text, p.hints.range.clone(), &p.hints.items[sel].insert);
    edit(text, r, &insert) + skip
}

/// The lines a range touches: start of the first, end of the last.
fn lines_of(text: &str, a: usize, b: usize) -> (usize, usize) {
    let b = if b > a && text[..b].ends_with('\n') { b - 1 } else { b };
    (line_start(text, a), line_end(text, b))
}

/// The lines of a..b moved over the line above (or below): how far they
/// went (None: nothing there to pass).
fn move_lines(text: &mut String, a: usize, b: usize, up: bool) -> Option<isize> {
    let (s, e) = lines_of(text, a, b);
    let block = text[s..e].to_string();
    if up {
        if s == 0 {
            return None;
        }
        let ps = line_start(text, s - 1);
        let prev = text[ps..s - 1].to_string();
        text.replace_range(ps..e, &format!("{block}\n{prev}"));
        Some(ps as isize - s as isize)
    } else {
        if e >= text.len() {
            return None;
        }
        let ne = line_end(text, e + 1);
        let next = text[e + 1..ne].to_string();
        text.replace_range(s..ne, &format!("{next}\n{block}"));
        Some((ne - e) as isize)
    }
}

fn toggle_comment(text: &mut String, a: usize, b: usize) -> (usize, usize) {
    let (s, e) = lines_of(text, a, b);
    let block = &text[s..e];
    let all = block.lines().filter(|l| !l.trim().is_empty()).all(|l| l.trim_start().starts_with("--"));
    let new: Vec<String> = block
        .split('\n')
        .map(|l| {
            if l.trim().is_empty() {
                l.to_string()
            } else if all {
                let ind = indent_of(l);
                let rest = &l[ind.len()..];
                format!("{ind}{}", rest.strip_prefix("-- ").or_else(|| rest.strip_prefix("--")).unwrap_or(rest))
            } else {
                format!("-- {l}")
            }
        })
        .collect();
    let joined = new.join("\n");
    text.replace_range(s..e, &joined);
    (s, s + joined.len())
}

/// Text going into /* … */: each "/*" and "*/" in it gets one more "\"
/// between its two characters ("*/" → "*\/", "*\/" → "*\\/"), so none
/// ends the outer comment (nor opens one inside it, where comments nest);
/// `unescape_ends` takes one off. Commented twice, undone twice: as it was.
pub fn escape_ends(s: &str) -> String {
    shift_ends(s, true)
}

pub fn unescape_ends(s: &str) -> String {
    shift_ends(s, false)
}

fn shift_ends(s: &str, more: bool) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len() + 8);
    let mut i = 0;
    let mut from = 0;
    while i < b.len() {
        let pair = match b[i] {
            b'/' => b'*',
            b'*' => b'/',
            _ => {
                i += 1;
                continue;
            }
        };
        let mut j = i + 1;
        while j < b.len() && b[j] == b'\\' {
            j += 1;
        }
        let k = j - i - 1;
        if j < b.len() && b[j] == pair && (more || k > 0) {
            out.push_str(&s[from..=i]);
            let k = if more { k + 1 } else { k - 1 };
            out.extend(std::iter::repeat_n('\\', k));
            // (The second character may start a pair of its own: "*/*".)
            from = j;
            i = j;
        } else {
            i += 1;
        }
    }
    out.push_str(&s[from..]);
    out
}

/// /* … */ round the picked text (or the line's, nothing picked), the
/// comments in it escaped; inside a block comment already: it's taken off,
/// its inner ones as they were. Returns the text's new range.
fn toggle_block(text: &mut String, a: usize, b: usize, d: Dialect) -> (usize, usize) {
    let toks = crate::sql::lex::lex(text, d);
    let inside = toks.iter().find(|t| t.kind == crate::sql::lex::Tk::BlockComment && t.start <= a && b <= t.end);
    if let Some(t) = inside {
        let end = if t.open { t.end } else { t.end - 2 };
        let body = &text[t.start + 2..end];
        // (The space put before "*/" after a "/", see below.)
        let body = if !t.open && body.ends_with("/ ") { &body[..body.len() - 1] } else { body };
        let inner = unescape_ends(body);
        text.replace_range(t.start..t.end, &inner);
        return (t.start, t.start + inner.len());
    }
    let (s, e) = if a == b {
        let (s, e) = lines_of(text, a, b);
        (s + indent_of(&text[s..e]).len(), e)
    } else {
        (a, b)
    };
    // A "/" right before the closing "*/" would make "/*" of them (which
    // opens a comment inside where comments nest): a space between.
    let body = escape_ends(&text[s..e]);
    let gap = if body.ends_with('/') { " " } else { "" };
    let wrapped = format!("/*{body}{gap}*/");
    text.replace_range(s..e, &wrapped);
    (s, s + wrapped.len())
}

fn shift_lines(text: &mut String, a: usize, b: usize, tab: usize, out: bool) -> (usize, usize) {
    let (s, e) = lines_of(text, a, b);
    let pad = " ".repeat(tab);
    let new: Vec<String> = text[s..e]
        .split('\n')
        .map(|l| {
            if out {
                let n = l.len() - l.trim_start_matches(' ').len();
                if l.starts_with('\t') { l[1..].to_string() } else { l[n.min(tab)..].to_string() }
            } else if l.is_empty() {
                l.to_string()
            } else {
                format!("{pad}{l}")
            }
        })
        .collect();
    let joined = new.join("\n");
    text.replace_range(s..e, &joined);
    (s, s + joined.len())
}

/// Shortcuts that work when the editor has focus.
fn shortcuts(i: &mut egui::InputState, keys: &crate::keys::Keymap) -> Vec<Action> {
    use crate::keys::{Cmd, take};
    let mut v = Vec::new();
    for (c, a) in [
        (Cmd::Commit, Action::Commit),
        (Cmd::Rollback, Action::Rollback),
        (Cmd::RunScript, Action::RunScript),
        (Cmd::RunStatement, Action::RunStatement),
        (Cmd::Format, Action::Format),
        (Cmd::Explain, Action::Explain),
        (Cmd::Cancel, Action::Cancel),
        (Cmd::Save, Action::Save),
    ] {
        if take(i, keys, c) {
            v.push(a);
        }
    }
    v
}

/// A read-only text's keys: those that would change it taken out (a cut
/// copies); whether there were any.
fn refuse_edits(i: &mut egui::InputState, keys: &crate::keys::Keymap) -> bool {
    use egui::Event;
    let mut tried = false;
    for c in [crate::keys::Cmd::Rename, crate::keys::Cmd::Quick, crate::keys::Cmd::Snippets] {
        tried |= crate::keys::take(i, keys, c);
    }
    let mut cut = false;
    i.events.retain(|e| {
        let edit = match e {
            Event::Text(_) | Event::Paste(_) | Event::Ime(egui::ImeEvent::Commit(_)) => true,
            Event::Cut => {
                cut = true;
                true
            }
            Event::Key { key: Key::Backspace | Key::Delete, pressed: true, .. } => true,
            Event::Key { key: Key::Enter | Key::Tab, pressed: true, modifiers, .. } => !modifiers.command && !modifiers.alt,
            Event::Key { key: Key::Z | Key::Y, pressed: true, modifiers, .. } => modifiers.command,
            _ => false,
        };
        tried |= edit;
        !edit
    });
    if cut {
        i.events.push(Event::Copy);
    }
    tried
}

pub fn show(ui: &mut egui::Ui, id: egui::Id, text: &mut String, st: &mut EditorState, cx: &Ctx) -> Out {
    // Read-only: whatever the keys below would do is undone at the end.
    let kept = cx.read_only.then(|| text.clone());
    let mut out = Out { changed: false, refused: false, actions: Vec::new() };
    let ctx = ui.ctx().clone();
    // (Esc takes the focus off before this: it's only to close the menu.)
    if st.quick.is_some() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        st.quick = None;
        ctx.memory_mut(|m| m.request_focus(id));
    }
    if st.snip_list.is_some() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        st.snip_list = None;
        ctx.memory_mut(|m| m.request_focus(id));
    }
    // (And several carets become one.)
    if st.many.is_some() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        st.many = None;
        ctx.memory_mut(|m| m.request_focus(id));
    }
    let focused = ctx.memory(|m| m.has_focus(id));
    if cx.read_only {
        st.popup = None;
        st.rename = None;
        if focused {
            out.refused = ui.input_mut(|i| refuse_edits(i, &cx.settings.keys));
        }
    }
    // Pasted (or a bracket typed, maybe round a selection): laid out after,
    // when that's on (the text as it was, to see what changed).
    // (Pasted with brackets left open: they're closed; each fix-up an
    // undo step of its own, after the paste's.)
    let fo = cx.settings.format;
    let pasting = focused && !cx.read_only && (fo.on_paste || cx.settings.auto_pairs) && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))));
    let bracket = focused && !cx.read_only && fo.on_paste && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "(" || t == "[")));
    let mut wrapped: Option<Range<usize>> = None;
    let was = (pasting || bracket).then(|| (text.clone(), egui::text_edit::TextEditState::load(&ctx, id).and_then(|s| s.cursor.char_range())));
    let tab = cx.settings.tab_width.max(1);
    // Put in from outside ("* → the columns").
    if let Some((r, with)) = ctx.data_mut(|d| d.remove_temp::<(Range<usize>, String)>(id.with("replace-later"))) {
        if !cx.read_only && r.start <= r.end && r.end <= text.len() && text.is_char_boundary(r.start) && text.is_char_boundary(r.end) {
            text.replace_range(r.clone(), &with);
            out.changed = true;
            let e = r.start + with.len();
            set_cursor(&ctx, id, text, e, e);
            ctx.memory_mut(|m| m.request_focus(id));
        }
    }
    if let Some(g) = st.goto.take() {
        let g = floor(text, g.min(text.len()));
        set_cursor(&ctx, id, text, g, g);
        ctx.memory_mut(|m| m.request_focus(id));
    }
    if let Some((a, b)) = st.select.take() {
        let (a, b) = (floor(text, a.min(text.len())), floor(text, b.min(text.len())));
        set_cursor(&ctx, id, text, a, b);
        ctx.memory_mut(|m| m.request_focus(id));
        st.scroll_to = Some((a, b));
    }
    if std::mem::take(&mut st.focus) || st.refocus > 0 {
        if st.refocus > 0 {
            st.refocus -= 1;
            ctx.request_repaint();
        }
        ctx.memory_mut(|m| m.request_focus(id));
    }
    // (The window knows the keys are an editor's.)
    if focused {
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("editor-focused"), true));
    }
    // Focus gone (Esc, a click elsewhere): no block.
    if !focused && !st.block_drag {
        st.block = None;
    }
    if !focused && !st.block_drag {
        st.many = None;
    }
    // A snippet's fields: Tab to the next, Shift+Tab back. A hint takes Tab
    // only when chosen by the arrows (Enter takes it always): what's typed
    // in a field isn't to turn into the first hint on the way out.
    if focused && st.snip.is_some() && !st.popup.as_ref().is_some_and(|p| p.moved) && st.snip_list.is_none() {
        let (back, next) = ctx.input_mut(|i| (i.consume_key(Modifiers::SHIFT, Key::Tab), i.consume_key(Modifiers::NONE, Key::Tab)));
        let at = st.snip.as_ref().map_or(0, |r| r.at);
        if next || back {
            st.popup = None;
        }
        if next {
            go_stop(&ctx, id, text, st, at + 1);
        } else if back {
            go_stop(&ctx, id, text, st, at.saturating_sub(1));
        }
    }
    let took = focused && many_keys(ui, &ctx, id, text, st, cx);
    out.changed |= took;
    let undoing = focused && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: Key::Z | Key::Y, pressed: true, modifiers, .. } if modifiers.command)));
    // A block selection takes the typing, Backspace / Delete, copy, cut and
    // paste for all its lines; a move, Esc, Enter or undo ends it.
    if focused && st.block.is_some() {
        use crate::block::{self, Op};
        let mut ops: Vec<Op> = Vec::new();
        let (mut copy, mut end) = (false, false);
        ui.input_mut(|i| {
            i.events.retain(|e| match e {
                egui::Event::Text(t) => {
                    match ops.last_mut() {
                        Some(Op::Insert(p)) if p.len() == 1 => p[0].push_str(t),
                        _ => ops.push(Op::Insert(vec![t.clone()])),
                    }
                    false
                }
                egui::Event::Paste(t) => {
                    ops.push(Op::Insert(st.block.as_ref().map_or_else(|| vec![t.clone()], |b| block::pieces(t, b))));
                    false
                }
                egui::Event::Copy => {
                    copy = true;
                    false
                }
                egui::Event::Cut => {
                    copy = true;
                    ops.push(Op::Delete);
                    false
                }
                egui::Event::Key { key: Key::Backspace, pressed, .. } => {
                    if *pressed {
                        ops.push(Op::Backspace);
                    }
                    false
                }
                egui::Event::Key { key: Key::Delete, pressed, .. } => {
                    if *pressed {
                        ops.push(Op::Delete);
                    }
                    false
                }
                egui::Event::Key { key: Key::Escape, pressed: true, .. } => {
                    end = true;
                    false
                }
                egui::Event::Key { key, pressed: true, modifiers, .. }
                    if matches!(key, Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight | Key::Home | Key::End | Key::PageUp | Key::PageDown | Key::Enter | Key::Tab) || (modifiers.command && matches!(key, Key::Z | Key::Y | Key::A)) =>
                {
                    end = true;
                    true
                }
                _ => true,
            });
        });
        if let Some(b) = st.block.as_mut() {
            if copy {
                ctx.copy_text(block::text_of(text, b));
            }
            // (Cut of a caret-thin block deletes nothing.)
            let thin = b.cols().0 == b.cols().1;
            let mut stuck = false;
            for op in &ops {
                if copy && thin && *op == Op::Delete {
                    continue;
                }
                // Typed past the lines' ends: stuck to them, spaces gone
                // (the first Ctrl+Z gives back the padded column).
                if matches!(op, Op::Insert(_)) && block::past_ends(text, b) {
                    undo_point(&ctx, id, text, None);
                    let (mut padded, mut pb) = (text.clone(), *b);
                    block::edit(&mut padded, &mut pb, op);
                    let c = block::caret(&padded, &pb);
                    undo_point(&ctx, id, &padded, Some((c, c)));
                    b.tail = true;
                    stuck = true;
                }
                block::edit(text, b, op);
                out.changed = true;
            }
            if stuck {
                let c = block::caret(text, b);
                set_cursor(&ctx, id, text, c, c);
                undo_point(&ctx, id, text, Some((c, c)));
            }
        }
        st.popup = None;
        if end {
            st.block = None;
        }
    }
    let cur = egui::text_edit::TextEditState::load(&ctx, id).and_then(|s| s.cursor.char_range()).map(|r| (byte_of(text, r.primary.index.0), byte_of(text, r.secondary.index.0)));
    // By a parameter's name that stays: ← → Backspace Delete step over it.
    let keep = cx.settings.inlay_params && cx.settings.inlay_keep;
    let was_left = keep && cur.is_some_and(|(p, s)| p == s && st.inlay_left == Some(p));
    let hop = match cur {
        Some((p, s)) if keep && focused && p == s && st.many.is_none() && st.block.is_none() && name_before(st, p) => ui.input_mut(|i| hop_key(i, was_left)),
        _ => None,
    };
    let (went_right, went_home) = ctx.input(|i| (i.key_pressed(Key::ArrowRight), i.key_pressed(Key::Home)));
    let mut typed: Option<String> = None;
    let mut forced = false;
    if focused {
        let (p, s) = cur.unwrap_or((text.len(), text.len()));
        let (a, b) = (p.min(s), p.max(s));
        let mut new_sel: Option<(usize, usize)> = None;
        let mut to_ai: Option<String> = None;
        let mut fix: Option<crate::sql::quick::Fix> = None;
        // A snippet to put in: where, its text.
        let mut snip_go: Option<(Range<usize>, String)> = None;
        let found = st.snip_list.as_ref().map(|l| snippets_found(&l.q, cx));
        ui.input_mut(|i| {
            out.actions = shortcuts(i, &cx.settings.keys);
            // The snippets' list open: the keys are its own.
            if let (Some(l), Some(found)) = (st.snip_list.as_mut(), found.as_ref()) {
                let n = found.len().max(1);
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    l.sel = (l.sel + 1) % n;
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    l.sel = (l.sel + n - 1) % n;
                }
                let go = i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Tab);
                if i.consume_key(Modifiers::NONE, Key::Backspace) {
                    l.q.pop();
                    l.sel = 0;
                }
                i.events.retain(|e| match e {
                    egui::Event::Text(t) => {
                        l.q.push_str(t);
                        l.sel = 0;
                        false
                    }
                    _ => true,
                });
                if crate::keys::take(i, &cx.settings.keys, crate::keys::Cmd::Snippets) {
                    st.snip_list = None;
                } else if go {
                    if let Some(s) = found.get(l.sel) {
                        snip_go = Some((l.pick.clone(), snippet_body(s, cx)));
                    }
                    st.snip_list = None;
                }
                return;
            }
            if crate::keys::take(i, &cx.settings.keys, crate::keys::Cmd::Compare) {
                let a = floor(text, a.min(text.len()));
                let b = floor(text, b.min(text.len()));
                out.actions.push(Action::Compare(if a < b { text[a..b].to_string() } else { text.clone() }));
            }
            if crate::keys::take(i, &cx.settings.keys, crate::keys::Cmd::Ai) {
                let a = floor(text, a.min(text.len()));
                let b = floor(text, b.min(text.len()));
                to_ai = Some(if a < b { text[a..b].to_string() } else { String::new() });
            }
            if let Some(m) = st.quick.as_mut() {
                let n = m.fixes.len().max(1);
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    m.sel = (m.sel + 1) % n;
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    m.sel = (m.sel + n - 1) % n;
                }
                if i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Tab) {
                    fix = st.quick.take().filter(|m| m.of == text_hash(text)).and_then(|m| m.fixes.into_iter().nth(m.sel));
                } else if i.events.iter().any(|e| matches!(e, egui::Event::Text(_) | egui::Event::Key { pressed: true, .. })) {
                    // (Any other key goes on with the text.)
                    st.quick = None;
                }
            }
            if !cx.read_only && crate::keys::take(i, &cx.settings.keys, crate::keys::Cmd::Snippets) {
                let (a, b) = (floor(text, a.min(text.len())), floor(text, b.min(text.len())));
                st.popup = None;
                st.quick = None;
                st.many = None;
                st.snip_list = Some(SnipList { q: String::new(), sel: 0, pick: a..b, of: text_hash(text) });
            }
            if !cx.read_only && crate::keys::take(i, &cx.settings.keys, crate::keys::Cmd::Quick) {
                open_quick(st, text, floor(text, a.min(text.len())), floor(text, b.min(text.len())), cx);
            }
            if let Some(pop) = st.popup.as_mut() {
                let n = pop.rows();
                let was = pop.sel;
                if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    pop.sel = (pop.sel + 1) % n;
                }
                if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    pop.sel = (pop.sel + n - 1) % n;
                }
                if i.consume_key(Modifiers::NONE, Key::PageDown) {
                    pop.sel = (pop.sel + 8).min(n - 1);
                }
                if i.consume_key(Modifiers::NONE, Key::PageUp) {
                    pop.sel = pop.sel.saturating_sub(8);
                }
                pop.moved |= pop.sel != was;
                let as_typed = pop.item(pop.sel).is_none();
                if i.consume_key(Modifiers::NONE, Key::Escape) {
                    st.popup = None;
                } else if as_typed && (i.key_pressed(Key::Enter) || i.key_pressed(Key::Tab)) {
                    // The word as typed: nothing put in; Enter / Tab do
                    // what they'd do without hints (a new line, an indent).
                    st.popup = None;
                } else if i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Tab) {
                    if let Some(k) = pop.item(pop.sel) {
                        let it = &pop.hints.items[k];
                        if it.kind == complete::Kind::Snippet {
                            let (r, ins, _) = complete::fitted(text, pop.hints.range.clone(), &it.insert);
                            snip_go = Some((r, ins));
                        } else {
                            let c = accept(text, pop, k);
                            new_sel = Some((c, c));
                            out.changed = true;
                        }
                    }
                    st.popup = None;
                }
            }
            if crate::keys::take(i, &cx.settings.keys, crate::keys::Cmd::Hints) {
                forced = true;
            }
            // The dimmed guess after the cursor: Tab puts it in.
            if st.popup.is_none() && a == b {
                if let Some((_, g)) = st.ghost.clone().filter(|(at, _)| *at == a) {
                    if i.consume_key(Modifiers::NONE, Key::Tab) {
                        let c = edit(text, a..a, &g);
                        new_sel = Some((c, c));
                        out.changed = true;
                        st.ghost = None;
                    }
                }
            }
            if !cx.read_only && crate::keys::take(i, &cx.settings.keys, crate::keys::Cmd::Rename) {
                start_rename(st, text, p, cx);
            }
            for (cmd, larger) in [(crate::keys::Cmd::Grow, true), (crate::keys::Cmd::Shrink, false)] {
                while crate::keys::take(i, &cx.settings.keys, cmd) {
                    st.popup = None;
                    if let Some(n) = resize_pick(&mut st.grown, text, new_sel.unwrap_or((p, s)), larger, cx) {
                        new_sel = Some(n);
                    }
                }
            }
            if crate::keys::take(i, &cx.settings.keys, crate::keys::Cmd::BlockComment) {
                let (s, e) = toggle_block(text, a, b, cx.dialect);
                new_sel = Some((e, s));
                out.changed = true;
            }
            if crate::keys::take(i, &cx.settings.keys, crate::keys::Cmd::Comment) {
                let (s, e) = toggle_comment(text, a, b);
                new_sel = Some((e, s));
                out.changed = true;
            }
            if crate::keys::take(i, &cx.settings.keys, crate::keys::Cmd::Duplicate) {
                let (s, e) = lines_of(text, a, b);
                let block = text[s..e].to_string();
                text.insert_str(e, &format!("\n{block}"));
                new_sel = Some((p + block.len() + 1, p + block.len() + 1));
                out.changed = true;
            }
            for (cmd, up) in [(crate::keys::Cmd::MoveUp, true), (crate::keys::Cmd::MoveDown, false)] {
                if crate::keys::take(i, &cx.settings.keys, cmd) {
                    if let Some(d) = move_lines(text, a, b, up) {
                        let at = |x: usize| (x as isize + d) as usize;
                        new_sel = Some((at(p), at(s)));
                        out.changed = true;
                    }
                }
            }
            if i.consume_key(Modifiers::SHIFT, Key::Tab) {
                let (s, e) = shift_lines(text, a, b, tab, true);
                new_sel = Some((e, s));
                out.changed = true;
            }
            if i.consume_key(Modifiers::NONE, Key::Tab) {
                if text[a..b].contains('\n') {
                    let (s, e) = shift_lines(text, a, b, tab, false);
                    new_sel = Some((e, s));
                } else {
                    let col = text[line_start(text, a)..a].chars().count();
                    let pad = " ".repeat(tab - col % tab);
                    let c = edit(text, a..b, &pad);
                    new_sel = Some((c, c));
                }
                out.changed = true;
            }
            if i.consume_key(Modifiers::NONE, Key::Enter) {
                let ins = new_line(text, a, b, tab);
                let c = edit(text, a..b, &ins);
                new_sel = Some((c, c));
                out.changed = true;
            }
            // Typed text: brackets and quotes in pairs, closing ones stepped over.
            let mut k = 0;
            while k < i.events.len() {
                if let egui::Event::Text(ev) = &i.events[k] {
                    let ev = ev.clone();
                    typed = Some(ev.clone());
                    // "@" first on an empty line of a script: a directive, its
                    // "-- " put before it (hidden off the caret's line, it's
                    // easily left out).
                    let (p0, s0) = new_sel.unwrap_or((p, s));
                    if ev == "@" && p0 == s0 && text[line_start(text, p0)..p0].trim().is_empty() && text[p0..line_end(text, p0)].trim().is_empty() && crate::script::has_directives(text, cx.dialect) {
                        text.insert_str(p0, "-- @");
                        i.events.remove(k);
                        new_sel = Some((p0 + 4, p0 + 4));
                        out.changed = true;
                        continue;
                    }
                    if cx.settings.auto_pairs && ev.chars().count() == 1 {
                        let ch = ev.chars().next().unwrap();
                        let (p0, s0) = new_sel.unwrap_or((p, s));
                        let (a0, b0) = (p0.min(s0), p0.max(s0));
                        let next = text[b0..].chars().next();
                        let prev = text[..a0].chars().next_back();
                        let handled = match ch {
                            ')' | ']' if next == Some(ch) && a0 == b0 => Some((a0 + 1, a0 + 1)),
                            '\'' | '"' if next == Some(ch) && a0 == b0 => Some((a0 + 1, a0 + 1)),
                            '(' | '[' => {
                                let close = if ch == '(' { ")" } else { "]" };
                                if a0 != b0 {
                                    let inner = text[a0..b0].to_string();
                                    text.replace_range(a0..b0, &format!("{ch}{inner}{close}"));
                                    wrapped = Some(a0..b0 + 2);
                                    Some((a0 + 1, b0 + 1))
                                } else if next.is_none_or(|n| n.is_whitespace() || ")],;".contains(n)) {
                                    text.insert_str(a0, &format!("{ch}{close}"));
                                    Some((a0 + 1, a0 + 1))
                                } else {
                                    None
                                }
                            }
                            '\'' | '"' if a0 == b0 && prev.is_none_or(|c| !c.is_alphanumeric() && c != ch) && next.is_none_or(|n| n.is_whitespace() || ")],;".contains(n)) => {
                                text.insert_str(a0, &format!("{ch}{ch}"));
                                Some((a0 + 1, a0 + 1))
                            }
                            _ => None,
                        };
                        if let Some(c) = handled {
                            i.events.remove(k);
                            new_sel = Some(c);
                            out.changed = true;
                            continue;
                        }
                    }
                }
                k += 1;
            }
            // Backspace between an empty pair takes both.
            if cx.settings.auto_pairs && a == b && a > 0 && new_sel.is_none() {
                // (Bytes around the cursor: next to a letter of two bytes
                // they're no pair, and the slice would cut it.)
                let pair = text.get(a - 1..a + 1).unwrap_or("");
                if matches!(pair, "()" | "[]" | "''" | "\"\"") && i.consume_key(Modifiers::NONE, Key::Backspace) {
                    text.replace_range(a - 1..a + 1, "");
                    new_sel = Some((a - 1, a - 1));
                    out.changed = true;
                }
            }
        });
        // (Read-only: a comment, a moved line… undone, the caret stays.)
        if let Some(k) = kept.as_ref().filter(|k| *k != text) {
            *text = k.clone();
            new_sel = None;
            out.refused = true;
        }
        if let Some((x, y)) = new_sel {
            set_cursor(&ctx, id, text, x, y);
        }
        if let Some(f) = fix {
            do_fix(&ctx, id, text, &f, &mut out);
        }
        if let Some((r, body)) = snip_go.filter(|_| !cx.read_only) {
            put_snippet(&ctx, id, text, st, r, &body, cx, &mut out);
        }
        // To the AI's chat: the pick (none: the panel opened, or closed).
        match to_ai {
            Some(code) if !code.trim().is_empty() => crate::ai_ui::ask_later(&ctx, crate::ai_ui::Ask::Code(code)),
            Some(_) => crate::ai_ui::ask_later(&ctx, crate::ai_ui::Ask::Toggle),
            None => {}
        }
    }

    // Line numbers' room.
    let font = cx.settings.font_size;
    let lines = text.matches('\n').count() + 1;
    let digits = lines.to_string().len().max(3) as f32;
    let char_w = ui.fonts_mut(|f| f.glyph_width(&FontId::monospace(font), '0'));
    // (Room for the fold marks too.)
    let gutter = digits * char_w + 30.0;
    let cursor_sel = egui::text_edit::TextEditState::load(&ctx, id).and_then(|s| s.cursor.char_range()).map(|r| (byte_of(text, r.primary.index.0), byte_of(text, r.secondary.index.0)));
    let cursor_now = cursor_sel.map(|c| c.0);
    let mono_bold = ctx.fonts(|f| f.families().iter().any(|fam| *fam == FontFamily::Name("mono-bold".into())));
    let (pair, _) = around(st, text, cursor_now, cx);
    let text_len = text.len();
    let key = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (cx.dialect, cx.dark, cx.issues, cx.server_err, pair, font.to_bits(), mono_bold, cx.settings.fonts.code_spacing.to_bits()).hash(&mut h);
        format!("{:?}{:?}", cx.settings.dark, cx.settings.light).hash(&mut h);
        h.finish()
    };
    // Folded blocks: from their first line's end to their last line's end.
    let eol = |text: &str, x: usize| text[x.min(text.len())..].find('\n').map_or(text.len(), |i| x.min(text.len()) + i);
    let hidden: Vec<Range<usize>> = {
        let mut v: Vec<Range<usize>> = st
            .folds
            .iter()
            .filter_map(|&f| {
                let i = st.foldable.binary_search_by_key(&f, |x| x.0).ok()?;
                let end = st.foldable[i].1.min(text.len());
                let a = eol(text, f);
                let b = eol(text, end.saturating_sub(1));
                (a < b).then_some(a..b)
            })
            .collect();
        v.sort_by_key(|r| r.start);
        let mut merged: Vec<Range<usize>> = Vec::new();
        for r in v {
            match merged.last_mut() {
                Some(m) if r.start <= m.end => m.end = m.end.max(r.end),
                _ => merged.push(r),
            }
        }
        merged
    };
    // The caret inside a fold: it opens.
    if let Some(c) = cursor_now {
        if let Some(r) = hidden.iter().find(|r| r.start < c && c <= r.end) {
            let f = text[..r.start].rfind('\n').map_or(0, |i| i + 1);
            st.folds.retain(|&x| x != f);
            ctx.request_repaint();
        }
    }
    if let Some((m, _)) = st.many.as_ref().filter(|_| !hidden.is_empty()) {
        for r in hidden.iter().filter(|r| m.all().iter().any(|c| r.start < c.head && c.head <= r.end)) {
            let f = text[..r.start].rfind('\n').map_or(0, |i| i + 1);
            st.folds.retain(|&x| x != f);
            ctx.request_repaint();
        }
    }
    // A directive's "-- " shows on the caret's line (while it's being typed in).
    let caret_shown = cursor_now.filter(|_| ctx.memory(|m| m.has_focus(id)));
    // The text as laid out (egui's own copy has the selection's glyphs
    // recoloured): the selected part is drawn again from it.
    let mut plain: Option<Arc<egui::Galley>> = None;
    let names_there = st.inlays_shown.iter().any(|i| i.call.is_some());
    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _w: f32| -> Arc<egui::Galley> {
        let s = buf.as_str();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        // (Folds made for another text don't fit an edited one.)
        let hidden: Vec<Range<usize>> = if s.len() == text_len { hidden.clone() } else { Vec::new() };
        // (The caret's line as of the text before an edit: the line typed
        // in stays shown.)
        let mut veiled: Vec<Range<usize>> = if cx.settings.hide_directive_dashes { directive_dashes(s, caret_shown) } else { Vec::new() };
        if cx.settings.hide_hint_marks {
            veiled.extend(crate::sql::embed::hint_marks(s, cx.dialect, caret_shown));
            veiled.sort_by_key(|r| r.start);
        }
        // Inlays: worked out once per text.
        let want = crate::sql::inlay::Want { union_names: cx.settings.inlay_union, params: cx.settings.inlay_params };
        let th = {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (s, cx.dialect, want, cx.routines.len()).hash(&mut h);
            h.finish()
        };
        if st.inlays.as_ref().is_none_or(|(x, _)| *x != th) {
            st.inlays = Some((th, crate::sql::inlay::find(s, cx.dialect, cx.routines, want)));
        }
        // (A parameter's name not while the caret or the mouse is in its
        // call: typed at, the text would jump.)
        let in_call = |c: &Range<usize>| caret_shown.is_some_and(|x| c.start <= x && x <= c.end) || st.hover_calls.contains(c);
        let shown: Vec<crate::sql::inlay::Inlay> = st.inlays.as_ref().map_or(Vec::new(), |(_, v)| v.iter().filter(|i| !hidden.iter().chain(&veiled).any(|r| r.start < i.at && i.at <= r.end) && (keep || !i.call.as_ref().is_some_and(in_call))).cloned().collect());
        // (A UNION side's name takes no room: it's drawn past its line's end.)
        let mut room: Vec<(usize, f32)> = shown.iter().filter(|i| i.call.is_some()).map(|i| (i.at, inlay_width(&i.label, char_w))).collect();
        st.inlays_shown = shown;
        // F2 typed in: the old name veiled at its places, room for the new.
        if let Some(r) = st.rename.as_ref().filter(|r| r.previewed() && s.len() == text_len) {
            let w = r.new.chars().count() as f32 * char_w;
            for p in r.places.iter().filter(|p| p.end <= s.len()) {
                veiled.push(p.clone());
                room.retain(|x| x.0 != p.start);
                room.push((p.start, w));
            }
            veiled.sort_by_key(|r| r.start);
            room.sort_by_key(|r| r.0);
            r.new.hash(&mut h);
        }
        (key, s, &hidden, &veiled, th, &room.iter().map(|r| r.0).collect::<Vec<_>>()).hash(&mut h);
        let k = h.finish();
        let job = match &st.job {
            Some((kk, j)) if *kk == k => j.clone(),
            _ => {
                let (j, found) = layout_veiled(s, cx, pair, font, mono_bold, &hidden, &veiled, &room, true);
                st.job = Some((k, j.clone()));
                st.blocks = found.blocks;
                st.foldable = found.foldable;
                st.bands = found.bands;
                st.blank_bands = found.blank_bands;
                st.frame_x.clear();
                j
            }
        };
        let g = ui.fonts_mut(|f| f.layout_job(job));
        plain = Some(g.clone());
        g
    };
    let before = text.clone();
    // Under the text: the caret's line, the same words, a bracket pair.
    let under = ui.painter().add(egui::Shape::Noop);
    let mut sel_rows: Vec<egui::Rect> = Vec::new();
    // (egui moves the caret on any button's press: a right click inside the
    // selection must keep it — the selection as of before the press.)
    let right_press = ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Secondary));
    let sel_before = st.cursor;
    // Alt and a press on the text: a block selection starts; a press
    // without Alt ends one.
    let (alt_press, plain_press) = ctx.input(|i| {
        let on = i.pointer.interact_pos().is_some_and(|p| st.text_rect.is_some_and(|r| r.contains(p)) && !st.sticky_rect.is_some_and(|r| r.contains(p)));
        let pressed = on && i.pointer.primary_pressed();
        (pressed && i.modifiers.alt, pressed && !i.modifiers.alt)
    });
    if alt_press {
        st.block_drag = true;
        let one = || cursor_sel.filter(|_| focused).map(|(p, s)| crate::multi::Carets::one(s, p));
        st.alt_from = st.many.take().map(|m| m.0).or_else(one);
    }
    if plain_press {
        st.many = None;
        st.block = None;
        st.block_drag = false;
    }
    let blocky = st.block.is_some() || st.block_drag;
    // By names that stay the caret has two places at one byte: it's drawn
    // here then, not by egui (which knows one).
    let own_caret = keep && focused && !cx.read_only && !blocky && st.many.is_none() && names_there;
    // Under the text: the block's columns.
    let under_block = ui.painter().add(egui::Shape::Noop);
    let output = ui
        .horizontal_top(|ui| {
            ui.add_space(gutter);
            // egui's selection hidden: drawn here instead (rounded, under
            // the text, the text keeping its colours).
            ui.visuals_mut().selection.bg_fill = Color32::TRANSPARENT;
            ui.visuals_mut().selection.stroke.color = Color32::TRANSPARENT;
            if own_caret {
                ui.visuals_mut().text_cursor.stroke.color = Color32::TRANSPARENT;
            }
            let ro_text = if cx.read_only { text.clone() } else { String::new() };
            let mut ro: &str = &ro_text;
            egui::TextEdit::multiline(if cx.read_only { &mut ro as &mut dyn egui::TextBuffer } else { text as &mut dyn egui::TextBuffer })
        .id(id)
        .font(FontId::monospace(font))
        .code_editor()
        .lock_focus(true)
        .desired_width(f32::INFINITY)
        .desired_rows(cx.rows)
        .frame(egui::Frame::NONE)
        .margin(egui::Margin { left: 0, right: 8, top: 4, bottom: if cx.rows < 30 { 4 } else { 40 } })
        .layouter(&mut layouter)
        .show(ui)
        })
        .inner;
    if *text != before {
        out.changed = true;
        // One char typed after a word: a keyword takes the style's case
        // (same length: the caret stays where it is).
        let fo = cx.settings.format;
        if fo.case_while_typing && text.len() == before.len() + 1 && st.block.is_none() && !undoing {
            let p = before.bytes().zip(text.bytes()).take_while(|(a, b)| a == b).count();
            if text.is_char_boundary(p) && text.is_char_boundary(p + 1) && before.is_char_boundary(p) && text[p + 1..] == before[p..] {
                if let Some((r, w)) = crate::sql::autocase::on_typed(text, p, cx.dialect, fo.keywords) {
                    text.replace_range(r, &w);
                }
            }
        }
        // (Undone: the carets that were there with it.)
        if undoing && !st.many_log.is_empty() {
            let h = text_hash(text);
            st.many = st.many_log.iter().rev().find(|x| x.0 == h).map(|x| (x.1.clone(), h)).filter(|m| m.0.fit(text));
            st.many_kind = None;
            if let Some((m, _)) = &st.many {
                set_cursor(&ctx, id, text, m.main().head, m.main().anchor);
                ctx.request_repaint();
            }
        }
        // Folds after the change move with the text.
        let p = before.bytes().zip(text.bytes()).take_while(|(a, b)| a == b).count();
        let delta = text.len() as isize - before.len() as isize;
        for f in st.folds.iter_mut() {
            if *f > p {
                *f = (*f as isize + delta).max(0) as usize;
            }
        }
        st.folds.retain(|&f| f <= text.len() && (f == 0 || text.as_bytes().get(f - 1) == Some(&b'\n')));
    }
    // The paste's brackets closed, then the statements the paste (or the
    // brackets) touched laid out: an undo step after the paste's own.
    if let (Some((w, w_cur)), true) = (&was, st.block.is_none() && !took) {
        let changed = match wrapped.clone() {
            None if pasting && w != text => {
                Some(changed_span(w, text))
            }
            Some(r) if r.end <= text.len() => Some(r),
            _ => None,
        };
        let caret = output.cursor_range.map_or(text.len(), |r| byte_of(text, r.primary.index.0));
        if let Some(mut r) = changed {
            let mut new = text.clone();
            let mut c = caret;
            if pasting && wrapped.is_none() && cx.settings.auto_pairs {
                if let Some(close) = closers(&new, r.clone(), cx.dialect) {
                    new.insert_str(r.end, &close);
                    if c > r.end {
                        c += close.len();
                    }
                    r.end += close.len();
                }
            }
            if fo.on_paste {
                if let Some((f, fc)) = crate::sql::fmt::reformat(&new, cx.dialect, fo, r, c) {
                    (new, c) = (f, fc);
                }
            }
            if new != *text {
                let first = w_cur.map(|r| (byte_of(w, r.secondary.index.0), byte_of(w, r.primary.index.0))).unwrap_or((w.len(), w.len()));
                undo_point(&ctx, id, w, Some(first));
                let now = output.cursor_range.map(|r| (byte_of(text, r.secondary.index.0), byte_of(text, r.primary.index.0))).unwrap_or((caret, caret));
                undo_point(&ctx, id, text, Some(now));
                *text = new;
                set_cursor(&ctx, id, text, c, c);
                undo_point(&ctx, id, text, Some((c, c)));
                out.changed = true;
                ctx.request_repaint();
            }
        }
    }
    st.text_rect = Some(output.response.rect);
    // The wheel while the mouse is held (a selection being dragged): egui's
    // scroll areas ignore it then, so it's passed on by hand.
    if output.response.dragged() || st.block_drag {
        let d = ctx.input(|i| i.smooth_scroll_delta());
        if d != egui::Vec2::ZERO {
            if cx.outer_wheel {
                ctx.data_mut(|m| m.insert_temp(outer_wheel_id(), egui::vec2(0.0, d.y)));
                if d.x != 0.0 {
                    ui.scroll_with_delta_animation(egui::vec2(d.x, 0.0), egui::style::ScrollAnimation::none());
                }
            } else {
                // (Not animated: a scroll area's running animation keeps
                // only the last frame's bit, a free-spinning wheel's steady
                // stream of small ones came out slow.)
                ui.scroll_with_delta_animation(d, egui::style::ScrollAnimation::none());
            }
        }
    }
    block_mouse_and_paint(ui, &ctx, id, text, st, &output, alt_press, under_block, char_w);
    paint_many(ui, text, st, &output, under_block, (font * 0.32).clamp(2.0, 6.0), cx.dark);
    paint_inlays(ui, text, st, &output, char_w, cx);
    // Which side of a parameter's name the caret came to.
    if plain_press {
        st.inlay_press = ctx.input(|i| i.pointer.interact_pos());
    }
    let press = st.inlay_press;
    if !plain_press && !ctx.input(|i| i.pointer.primary_down()) {
        st.inlay_press = None;
    }
    let one_at = output.cursor_range.filter(|r| keep && r.primary == r.secondary && st.many.is_none()).map(|r| byte_of(text, r.primary.index.0)).filter(|&c| name_before(st, c));
    st.inlay_left = one_at.filter(|&c| {
        let from = cur.map_or(c, |x| x.0);
        match hop {
            Some(left) => left,
            None if press.is_some() => {
                let w = st.inlays_shown.iter().find(|i| i.call.is_some() && i.at == c).map_or(0.0, |i| inlay_width(&i.label, char_w));
                let x = output.galley.pos_from_cursor(CCursor::new(char_of(text, c))).min.x + output.galley_pos.x;
                press.is_some_and(|p| p.x < x - w / 2.0)
            }
            // (Come to from the left, or typed there: it stays there.)
            None => went_home || went_right && c > from || was_left && (c == from || out.changed),
        }
    });
    if own_caret && output.response.has_focus() {
        paint_caret(ui, text, st, &output, char_w, row_height_of(&ctx, font), out.changed);
    }
    paint_ai_marks(ui, text, st, &output);
    if !keep {
        hover_calls(ui, text, st, &output);
    }
    follow_links(ui, &ctx, id, text, st, &output, cx, &mut out);
    st.ran.sync(text);
    paint_ran(ui, &ctx, id, text, st, &output, char_w, gutter, cx);

    // Line numbers, error dots.
    let painter = ui.painter().clone();
    let weak = ui.visuals().weak_text_color();
    let strong = ui.visuals().strong_text_color();
    let cursor_b = output.cursor_range.map(|r| byte_of(text, r.primary.index.0)).or(cursor_now);
    let cur_line = cursor_b.map(|c| text[..floor(text, c)].matches('\n').count());
    let err_lines: std::collections::HashSet<usize> = cx.issues.iter().filter(|i| i.sev == Sev::Error).map(|i| text[..floor(text, i.range.start)].matches('\n').count()).collect();
    let clip = ui.clip_rect();
    let mut line = 0;
    let mut new_line = true;
    // (An empty text's row has no height: a line's worth.)
    let row_h = painter.layout_no_wrap("0".into(), FontId::monospace(font), weak).size().y;
    for row in &output.galley.rows {
        let mut r = row.rect().translate(output.galley_pos.to_vec2());
        if r.height() < 1.0 {
            r.max.y = r.min.y + row_h;
        }
        // (A folded line's row has no height: no number.)
        let gone = output.galley.rows.len() > 1 && row.rect().height() < 1.0;
        if new_line && !gone && r.bottom() >= clip.top() && r.top() <= clip.bottom() {
            let color = if Some(line) == cur_line { strong } else { weak };
            let x = output.galley_pos.x - 18.0;
            painter.text(egui::pos2(x, r.center().y), egui::Align2::RIGHT_CENTER, (line + 1).to_string(), FontId::monospace(font * 0.85), color);
            if err_lines.contains(&line) {
                painter.circle_filled(egui::pos2(output.galley_pos.x - gutter + 7.0, r.center().y), 3.0, Color32::from_rgb(230, 70, 70));
            }
        }
        new_line = row.ends_with_newline;
        if new_line {
            line += 1;
        }
    }

    // Fold marks in the gutter (▾ under the pointer, ▸ when folded), and
    // a "⋯ n" after a folded line (a click opens it).
    if !st.foldable.is_empty() {
        let gutter_hot = ui.rect_contains_pointer(egui::Rect::from_min_max(egui::pos2(output.galley_pos.x - gutter, clip.top()), egui::pos2(output.galley_pos.x, clip.bottom())));
        let mut toggle: Option<usize> = None;
        let mut lb = 0usize;
        let mut new_line = true;
        let mut fi = 0;
        for row in output.galley.rows.iter() {
            let r = row.rect().translate(output.galley_pos.to_vec2());
            let gone = output.galley.rows.len() > 1 && row.rect().height() < 1.0;
            if new_line && !gone && r.bottom() >= clip.top() && r.top() <= clip.bottom() {
                while fi < st.foldable.len() && st.foldable[fi].0 < lb {
                    fi += 1;
                }
                if st.foldable.get(fi).is_some_and(|f| f.0 == lb) {
                    let folded = st.folds.contains(&lb);
                    let c = egui::pos2(output.galley_pos.x - 9.0, r.center().y);
                    let hit = egui::Rect::from_center_size(c, egui::vec2(14.0, r.height().max(row_h)));
                    let resp = ui.interact(hit, id.with(("fold", lb)), egui::Sense::click());
                    if folded || gutter_hot {
                        let color = if resp.hovered() || folded { strong } else { weak };
                        crate::ui::paint_chevron(&painter, c, font * 0.75, if folded { 0.0 } else { 1.0 }, color);
                    }
                    if resp.clicked() {
                        toggle = Some(lb);
                    }
                    if folded {
                        let end = st.foldable[fi].1.min(text.len());
                        let n = text[lb..end].matches('\n').count();
                        let label = format!("⋯ {n}");
                        let g = painter.layout_no_wrap(label, FontId::monospace(font * 0.8), weak);
                        let pill = egui::Rect::from_min_size(egui::pos2(r.right() + 8.0, r.center().y - g.size().y / 2.0 - 1.0), g.size() + egui::vec2(10.0, 2.0));
                        let pr = ui.interact(pill, id.with(("unfold", lb)), egui::Sense::click()).on_hover_text(crate::i18n::t("Свёрнуто — щелчок развернёт", "Folded: click to open"));
                        painter.rect(pill, 3, if pr.hovered() { ui.visuals().widgets.hovered.weak_bg_fill } else { ui.visuals().widgets.inactive.weak_bg_fill }, Stroke::NONE, egui::StrokeKind::Inside);
                        painter.galley(pill.min + egui::vec2(5.0, 1.0), g, weak);
                        if pr.clicked() {
                            toggle = Some(lb);
                        }
                    }
                }
            }
            // The next line's start.
            if row.ends_with_newline {
                lb = text[lb..].find('\n').map_or(text.len(), |i| lb + i + 1);
            }
            new_line = row.ends_with_newline;
        }
        if let Some(f) = toggle {
            if let Some(i) = st.folds.iter().position(|&x| x == f) {
                st.folds.remove(i);
            } else {
                st.folds.push(f);
                // The caret inside goes to the fold's line.
                if cursor_b.is_some_and(|c| c > eol(text, f)) {
                    set_cursor(&ctx, id, text, eol(text, f), eol(text, f));
                }
            }
            ctx.request_repaint();
        }
    }

    let mut went = false;
    // Under the text: the caret's line (faint; the bands only change hue a
    // little), the words like the one picked or under a resting caret, and
    // the brackets under the pointer (or picked) with their pairs.
    {
        let mut shapes: Vec<egui::Shape> = Vec::new();
        let gp = output.galley_pos.to_vec2();
        if !st.bands.is_empty() {
            let radius = (font * 0.3).clamp(2.0, 5.0);
            shapes.push(egui::Shape::mesh(band_mesh(text, &st.bands, &st.blank_bands, &output.galley, output.galley_pos, clip, ctx.pixels_per_point(), char_w, radius)));
        }
        // The server's error: its lines a faint red to the edge, the wrong
        // thing itself red the way a pick is (rounded, under the text).
        if let Some((r, _)) = cx.server_err.filter(|(r, _)| r.start < r.end && r.end <= text.len()) {
            let a = CCursor::new(char_of(text, r.start));
            let b = CCursor::new(char_of(text, r.end));
            let at = output.galley_pos - egui::vec2(output.galley.rect.left(), 0.0);
            let rows = selection_rows(&output.galley, at, &egui::text_selection::CCursorRange::two(a, b));
            let line = if cx.dark { Color32::from_rgba_unmultiplied(235, 70, 70, 24) } else { Color32::from_rgba_unmultiplied(220, 40, 40, 20) };
            for row in &rows {
                let band = egui::Rect::from_min_max(egui::pos2(output.galley_pos.x - 2.0, row.top()), egui::pos2(clip.right(), row.bottom()));
                shapes.push(egui::Shape::rect_filled(band, 0.0, line));
            }
            let fill = if cx.dark { Color32::from_rgba_unmultiplied(225, 60, 60, 120) } else { Color32::from_rgba_unmultiplied(230, 60, 60, 95) };
            shapes.push(egui::Shape::mesh(rounded_rows(&rows, (font * 0.32).clamp(2.0, 6.0), fill)));
        }
        // The selection: over the bands (they show through, another shade),
        // its corners rounded, outside and in.
        if ctx.memory(|m| m.has_focus(id)) && !blocky {
            if let Some(cr) = &output.cursor_range {
                let at = output.galley_pos - egui::vec2(output.galley.rect.left(), 0.0);
                sel_rows = selection_rows(&output.galley, at, cr);
                let base = ui.visuals().selection.bg_fill;
                let fill = Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), if cx.dark { 120 } else { 100 });
                let r = (font * 0.32).clamp(2.0, 6.0);
                shapes.push(egui::Shape::mesh(rounded_rows(&sel_rows, r, fill)));
            }
        }
        // What a search found: lit (the one it's on, more).
        if !st.marks.is_empty() {
            let rect_of = |r: &Range<usize>| {
                let a = output.galley.pos_from_cursor(CCursor::new(char_of(text, r.start.min(text.len())))).translate(gp);
                let b = output.galley.pos_from_cursor(CCursor::new(char_of(text, r.end.min(text.len())))).translate(gp);
                egui::Rect::from_min_max(a.min, egui::pos2(b.max.x.max(a.min.x + 2.0), a.max.y))
            };
            let base = Color32::from_rgb(250, 200, 60);
            for r in &st.marks {
                if r.end > text.len() || r.start >= r.end {
                    continue;
                }
                let rect = rect_of(r);
                if !rect.intersects(clip) {
                    continue;
                }
                let now = st.mark_now.as_ref() == Some(r);
                shapes.push(egui::Shape::rect_filled(rect.expand2(egui::vec2(1.0, 0.0)), 2.0, base.gamma_multiply(if now { 0.55 } else { 0.22 })));
                if now {
                    shapes.push(egui::Shape::rect_stroke(rect.expand2(egui::vec2(1.0, 0.0)), 2.0, Stroke::new(1.0, base), egui::StrokeKind::Outside));
                }
            }
        }
        // A pick asked for: scrolled into sight.
        // (Folded away: once its fold is open.)
        let shut = st.scroll_to.is_some_and(|(a, _)| hidden.iter().any(|r| r.start < a && a <= r.end));
        if let Some((a, b)) = if shut { None } else { st.scroll_to.take() } {
            let (a, b) = (floor(text, a.min(text.len())), floor(text, b.min(text.len())));
            went = true;
            let p = output.galley.pos_from_cursor(CCursor::new(char_of(text, a))).translate(gp);
            let q = output.galley.pos_from_cursor(CCursor::new(char_of(text, b))).translate(gp);
            ui.scroll_to_rect(p.union(q).expand(20.0), Some(egui::Align::Center));
            // (The cell's sideways scroll area takes that: the notebook's told.)
            if cx.outer_wheel {
                let mut r = p.union(q).expand(row_h);
                r.min.y -= 40.0 + sticky_room(st, &output, clip, CCursor::new(char_of(text, a.min(b))), cx);
                ctx.data_mut(|d| d.insert_temp(outer_caret_id(), Some(r)));
            }
        }
        let has_focus = ctx.memory(|m| m.has_focus(id));
        let sel = output.cursor_range.map(|r| (byte_of(text, r.primary.index.0), byte_of(text, r.secondary.index.0)));
        if has_focus {
            if let Some(cr) = output.cursor_range {
                let at = output.galley.pos_from_cursor(cr.primary).translate(gp);
                let line = egui::Rect::from_min_max(egui::pos2(output.galley_pos.x - 2.0, at.top()), egui::pos2(clip.right(), at.bottom()));
                let c = if cx.dark { Color32::from_rgba_unmultiplied(255, 255, 255, 10) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 9) };
                shapes.push(egui::Shape::rect_filled(line, 0.0, c));
            }
        }
        let k = st.job.as_ref().map_or(0, |j| j.0);
        let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$' || c == '#';
        // The word: picked whole, or under a caret resting a while (and
        // where it is).
        let mut word: Option<(String, usize)> = None;
        if let Some((p, q)) = sel {
            let (a, b) = (p.min(q).min(text.len()), p.max(q).min(text.len()));
            if a < b && b - a <= 128 && text.is_char_boundary(a) && text.is_char_boundary(b) {
                let w = &text[a..b];
                if w.chars().count() >= 2 && w.chars().all(is_word) {
                    word = Some((w.to_string(), a));
                }
            } else if a == b {
                match st.caret_since {
                    Some((x, since)) if x == a => {
                        let wait = std::time::Duration::from_millis(300);
                        if since.elapsed() >= wait {
                            let s0 = text[..a].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(a, |(i, _)| i);
                            let s1 = text[a..].char_indices().find(|(_, c)| !is_word(*c)).map_or(text.len(), |(i, _)| a + i);
                            // (One letter too: an alias's places are its statement's.)
                            if s1 > s0 && !text[s0..s1].chars().all(|c| c.is_ascii_digit()) {
                                word = Some((text[s0..s1].to_string(), s0));
                            }
                        } else if has_focus {
                            ctx.request_repaint_after(wait - since.elapsed());
                        }
                    }
                    _ => st.caret_since = Some((a, std::time::Instant::now())),
                }
            }
            if a != b {
                st.caret_since = None;
            }
        }
        // The rows on screen, as bytes.
        let (mut c0, mut c1, mut ci) = (usize::MAX, 0usize, 0usize);
        for row in &output.galley.rows {
            let r = row.rect().translate(gp);
            let n = row.char_count_including_newline().0;
            if r.bottom() >= clip.top() && r.top() <= clip.bottom() {
                c0 = c0.min(ci);
                c1 = ci + n;
            }
            ci += n;
        }
        let visible = (c0 != usize::MAX).then(|| (byte_of(text, c0), byte_of(text, c1)));
        let char_rect = |b: usize, chars: usize| -> egui::Rect {
            let ci = char_of(text, b);
            let a = output.galley.pos_from_cursor(CCursor::new(ci));
            let z = output.galley.pos_from_cursor(CCursor::new(ci + chars));
            egui::Rect::from_min_max(egui::pos2(a.left(), a.top()), egui::pos2(z.left().max(a.left() + 2.0), a.bottom())).translate(gp)
        };
        // Renaming: its places marked instead.
        let renaming = st.rename.as_ref().map(|r| (r.places.clone(), r.defs.clone()));
        if renaming.is_none() {
            if let (Some((w, wa)), Some(_)) = (&word, visible) {
                if !st.words.as_ref().is_some_and(|x| x.key == k && x.at == *wa) {
                    // The name there (its statement's, when defined in it);
                    // in a comment or a keyword: the same text all over.
                    let short = w.chars().count() < 2;
                    let found = match crate::sql::refs::same_name(text, cx.dialect, *wa, cx.settings.blank_line_splits) {
                        Some(s) if s.scoped || !short => (s.at, s.defs),
                        _ if short => (Vec::new(), Vec::new()),
                        _ => {
                            let lw = w.to_lowercase();
                            let low = text.to_lowercase();
                            let v = if low.len() == text.len() {
                                low.match_indices(&lw)
                                    .map(|(i, _)| i)
                                    .filter(|&i| !text[..i].chars().next_back().is_some_and(is_word) && !text[i + lw.len()..].chars().next().is_some_and(is_word))
                                    .take(20_000)
                                    .map(|i| i..i + lw.len())
                                    .collect()
                            } else {
                                Vec::new()
                            };
                            (v, Vec::new())
                        }
                    };
                    st.words = Some(Words { key: k, at: *wa, places: found.0, defs: found.1 });
                }
            } else {
                st.words = None;
            }
        }
        st.words_lit = word.is_some();
        let (places, defs): (&[Range<usize>], &[Range<usize>]) = match (&renaming, &st.words) {
            (Some((p, d)), _) => (p, d),
            (None, Some(w)) if word.is_some() => (&w.places, &w.defs),
            _ => (&[], &[]),
        };
        if let (true, Some((v0, v1))) = (places.len() > 1 || renaming.is_some(), visible) {
            let c = if cx.dark { Color32::from_rgba_unmultiplied(255, 235, 140, 34) } else { Color32::from_rgba_unmultiplied(200, 150, 0, 40) };
            let strong = if cx.dark { Color32::from_rgba_unmultiplied(255, 225, 110, 150) } else { Color32::from_rgba_unmultiplied(190, 130, 0, 150) };
            // (Previewed: the new name's room before the veiled old one.)
            let preview_w = st.rename.as_ref().filter(|r| r.previewed()).map(|r| r.new.chars().count() as f32 * char_w);
            for r in places.iter().filter(|r| r.start >= v0 && r.start <= v1 && r.end <= text.len()) {
                let rect = match preview_w {
                    Some(w) => {
                        let at = char_rect(r.start, 0);
                        egui::Rect::from_min_max(egui::pos2(at.left() - w, at.top()), egui::pos2(at.left(), at.bottom()))
                    }
                    None => char_rect(r.start, text[r.clone()].chars().count()),
                }
                .expand2(egui::vec2(0.5, 0.0));
                let def = defs.contains(r);
                shapes.push(egui::Shape::rect_filled(rect, 2.0, if def { c.gamma_multiply(1.8) } else { c }));
                // Where it's defined: framed.
                if def {
                    shapes.push(egui::Shape::rect_stroke(rect, 2.0, Stroke::new(1.0, strong), egui::StrokeKind::Outside));
                }
            }
        }
        // A snippet's fields: framed, the one the caret's in lit.
        if let (Some(run), Some((v0, v1))) = (st.snip.as_ref(), visible) {
            let accent = if cx.dark { Color32::from_rgb(110, 170, 255) } else { Color32::from_rgb(30, 110, 220) };
            for (k, places) in run.stops.iter().enumerate().take(run.stops.len() - 1) {
                let on = k == run.at;
                for r in places.iter().filter(|r| r.end >= v0 && r.start <= v1 && r.end <= text.len()) {
                    // (Line by line.)
                    let mut a = r.start;
                    loop {
                        let e = text[a..r.end].find('\n').map_or(r.end, |n| a + n);
                        let rect = char_rect(a, text[a..e].chars().count()).expand2(egui::vec2(1.0, 0.0));
                        if on {
                            shapes.push(egui::Shape::rect_filled(rect, 2.0, accent.gamma_multiply(0.18)));
                        }
                        shapes.push(egui::Shape::rect_stroke(rect, 2.0, Stroke::new(1.0, accent.gamma_multiply(if on { 0.9 } else { 0.4 })), egui::StrokeKind::Outside));
                        if e >= r.end {
                            break;
                        }
                        a = e + 1;
                    }
                }
            }
        }
        // Brackets: under the pointer, or a picked one.
        let mut at: Option<usize> = None;
        if let Some(pos) = output.response.hover_pos() {
            let b = byte_of(text, output.galley.cursor_from_pos(pos - output.galley_pos).index.0);
            let is_br = |x: usize| text.get(x..).and_then(|s| s.chars().next()).is_some_and(|c| "()[]{}".contains(c));
            at = if is_br(b) { Some(b) } else if b > 0 && is_br(b - 1) { Some(b - 1) } else { None };
        }
        if let Some((p, q)) = sel {
            let (a, b) = (p.min(q), p.max(q));
            if b == a + 1 && text.get(a..b).is_some_and(|s| "()[]{}".contains(s)) {
                at = Some(a);
            }
        }
        if let Some(b) = at {
            let pr = match st.hover_pair {
                Some((kk, bb, pr)) if kk == k && bb == b => pr,
                _ => {
                    let pr = bracket_pair(text, b, cx.dialect);
                    st.hover_pair = Some((k, b, pr));
                    pr
                }
            };
            if let Some((x, y)) = pr {
                let c = if cx.dark { Color32::from_rgba_unmultiplied(120, 170, 255, 60) } else { Color32::from_rgba_unmultiplied(70, 120, 255, 50) };
                let line = Stroke::new(1.0, c.gamma_multiply(2.0));
                for z in [x, y] {
                    let r = char_rect(z, 1).expand2(egui::vec2(1.0, 0.0));
                    shapes.push(egui::Shape::rect_filled(r, 2.0, c));
                    shapes.push(egui::Shape::rect_stroke(r, 2.0, line, egui::StrokeKind::Inside));
                }
            }
        }
        painter.set(under, egui::Shape::Vec(shapes));
    }
    // The selected text again over egui's (hidden) glyphs, in its colours.
    if let Some(g) = &plain {
        let at = output.galley_pos - egui::vec2(g.rect.left(), 0.0);
        let color = ui.visuals().text_color();
        for r in &sel_rows {
            let c = r.intersect(clip);
            if c.is_positive() {
                ui.painter().with_clip_rect(c).galley(at, g.clone(), color);
            }
        }
    }

    // By the scroll bar: where the name's places, what a search found and
    // the errors are, all over the text (a long one's).
    if !cx.outer_wheel && cx.rows >= 30 {
        let whole = output.response.rect;
        let view = ui.clip_rect();
        if whole.height() > view.height() + 4.0 && view.height() > 40.0 {
            let mut marks: Vec<(usize, Color32, bool)> = Vec::new();
            let name_c = if cx.dark { Color32::from_rgba_unmultiplied(255, 225, 120, 200) } else { Color32::from_rgba_unmultiplied(200, 140, 0, 210) };
            let (places, defs): (Vec<Range<usize>>, Vec<Range<usize>>) = match (&st.rename, &st.words) {
                (Some(r), _) => (r.places.clone(), r.defs.clone()),
                (None, Some(w)) if w.places.len() > 1 && st.words_lit => (w.places.clone(), w.defs.clone()),
                _ => (Vec::new(), Vec::new()),
            };
            marks.extend(places.iter().take(3000).map(|r| (r.start, name_c, defs.contains(r))));
            let found_c = Color32::from_rgb(250, 160, 40);
            marks.extend(st.marks.iter().take(3000).map(|r| (r.start, found_c, st.mark_now.as_ref() == Some(r))));
            for i in cx.issues.iter().take(3000) {
                marks.push((i.range.start, if i.sev == Sev::Error { Color32::from_rgb(230, 70, 70) } else { warn_color(cx.dark) }, true));
            }
            if let Some((r, _)) = cx.server_err {
                marks.push((r.start, Color32::from_rgb(230, 60, 60), true));
            }
            if !marks.is_empty() {
                // Bytes to chars in one pass.
                marks.sort_by_key(|m| m.0);
                let mut chars = Vec::with_capacity(marks.len());
                let (mut ci, mut it) = (0usize, text.char_indices().peekable());
                for m in &marks {
                    while let Some(&(b, _)) = it.peek() {
                        if b >= m.0 {
                            break;
                        }
                        it.next();
                        ci += 1;
                    }
                    chars.push(ci);
                }
                let x1 = view.right() - 1.0;
                let x0 = x1 - 5.0;
                // (Over the scroll bar, which comes after; under the windows.)
                let over = egui::LayerId::new(ui.layer_id().order, id.with("ruler"));
                ctx.set_sublayer(ui.layer_id(), over);
                let p = ui.painter().clone().with_layer_id(over).with_clip_rect(view);
                let mut last: Option<(i32, Color32)> = None;
                for (m, c) in marks.iter().zip(chars) {
                    let y = output.galley.pos_from_cursor(CCursor::new(c)).center().y + output.galley_pos.y;
                    let f = ((y - whole.top()) / whole.height()).clamp(0.0, 1.0);
                    let yy = view.top() + 2.0 + f * (view.height() - 4.0);
                    // (One mark a pixel row and colour.)
                    if last == Some((yy as i32, m.1)) {
                        continue;
                    }
                    last = Some((yy as i32, m.1));
                    let h = if m.2 { 3.0 } else { 2.0 };
                    p.rect_filled(egui::Rect::from_min_max(egui::pos2(if m.2 { x0 - 2.0 } else { x0 }, yy - h / 2.0), egui::pos2(x1, yy + h / 2.0)), 1.0, m.1);
                }
            }
        }
    }
    // Frames round the block at the caret and the one under the pointer.
    if !st.blocks.is_empty() {
        let hover = output.response.hover_pos().map(|pos| byte_of(text, output.galley.cursor_from_pos(pos - output.galley_pos).index.0));
        let line_of = |b: usize| text.as_bytes()[..b].iter().filter(|&&c| c == b'\n').count();
        // The innermost one over lines that holds `at`.
        let inner = |at: usize| {
            st.blocks.iter().filter(|b| b.range.start <= at && at <= b.range.end && text.get(b.range.clone()).is_some_and(|t| t.contains('\n'))).max_by_key(|b| b.range.start)
        };
        let caret = cursor_b.and_then(|c| inner(c));
        let under = hover.and_then(|h| inner(h)).filter(|b| Some(*b) != caret);
        let hues = band_hues(cx.dark);
        let rows = &output.galley.rows;
        for (b, strong) in [(under, false), (caret, true)] {
            let Some(b) = b else { continue };
            let (l0, l1) = (line_of(b.range.start), line_of(b.range.end));
            if l1 >= rows.len() {
                continue;
            }
            let at = output.galley_pos.to_vec2();
            // Where its column is on its first line, as laid out (bold
            // keywords, comments, other scripts may be wider).
            let ls = text[..b.range.start].rfind('\n').map_or(0, |i| i + 1);
            let line = &text[ls..];
            let mut w = 0;
            let mut byte = line.find('\n').unwrap_or(line.len());
            for (i, ch) in line.char_indices() {
                if w >= b.col || ch == '\n' {
                    byte = i;
                    break;
                }
                w += if ch == '\t' { 4 } else { 1 };
            }
            let mut x = output.galley.pos_from_cursor(CCursor::new(char_of(text, ls + byte))).min.x;
            // Lines inside further left than that (its text under "IS ("):
            // the frame takes them in. (Once per text and block.)
            let key = (st.job.as_ref().map_or(0, |j| j.0), b.range.start);
            let inside = *st.frame_x.entry(key).or_insert_with(|| {
                rows[l0 + 1..=l1].iter().filter_map(|r| r.glyphs.iter().find(|g| !g.chr.is_whitespace()).map(|g| g.pos.x)).fold(f32::INFINITY, f32::min)
            });
            x = x.min(inside);
            let left = output.galley_pos.x + x - 3.0;
            let right = rows[l0..=l1].iter().map(|r| r.rect().right()).fold(0.0f32, f32::max) + at.x + 4.0;
            let top = rows[l0].rect().top() + at.y;
            let mut bottom = rows[l1].rect().bottom() + at.y;
            if bottom - rows[l1].rect().top() - at.y < 1.0 {
                bottom += row_h;
            }
            let rect = egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(right.max(left + 4.0 * char_w), bottom));
            if !rect.intersects(clip) {
                continue;
            }
            let c = hues[b.level % hues.len()];
            let c = if strong { c.gamma_multiply(0.95) } else { c.gamma_multiply(0.6) };
            crisp_frame(&painter, rect, 3.0, c, ctx.pixels_per_point());
        }
    }

    // Problems under the pointer: what they are.
    let mut said = false;
    if let Some(pos) = output.response.hover_pos() {
        let c = output.galley.cursor_from_pos(pos - output.galley_pos);
        let b = byte_of(text, c.index.0);
        let msgs: Vec<String> = cx
            .issues
            .iter()
            .filter(|i| i.range.start <= b && b < i.range.end.max(i.range.start + 1))
            .map(|i| format!("{} {}", if i.sev == Sev::Error { "⛔" } else { "⚠" }, i.msg))
            .chain(cx.server_err.filter(|(r, _)| r.start <= b && b <= r.end).map(|(_, m)| format!("⚡ {m}")))
            .collect();
        said = !msgs.is_empty();
        if !msgs.is_empty() {
            egui::Tooltip::always_open(ctx.clone(), ui.layer_id(), id.with("issue"), egui::PopupAnchor::Pointer).show(|ui| {
                for m in msgs {
                    ui.label(m);
                }
            });
        }
    }

    hover_card(ui, &ctx, id, text, st, &output, cx, said || out.changed);

    // Right click: the caret goes there (unless inside the selection),
    // then a menu of what can be done there.
    let menu_sel = id.with("menu-sel");
    if right_press && output.response.hovered() {
        let (p, q) = sel_before.map(|(p, q)| (floor(text, p), floor(text, q))).unwrap_or((text.len(), text.len()));
        let (lo, hi) = (p.min(q), p.max(q));
        let at = ctx.input(|i| i.pointer.interact_pos()).map(|pos| byte_of(text, output.galley.cursor_from_pos(pos - output.galley_pos).index.0));
        let keep = match at {
            Some(at) if lo < hi && lo <= at && at <= hi => {
                set_cursor(&ctx, id, text, p, q);
                (lo, hi)
            }
            Some(at) => {
                set_cursor(&ctx, id, text, at, at);
                (at, at)
            }
            None => (lo, hi),
        };
        st.twin = crate::sql::twin::twin(text, cx.other, at.unwrap_or(keep.0), cx.dialect);
        ctx.data_mut(|d| d.insert_temp(menu_sel, keep));
        ctx.memory_mut(|m| m.request_focus(id));
    }
    output.response.context_menu(|ui| {
        ui.set_min_width(260.0);
        let (a, b) = ctx.data(|d| d.get_temp::<(usize, usize)>(menu_sel)).unwrap_or((text.len(), text.len()));
        let (a, b) = (floor(text, a), floor(text, b));
        let has_sel = a < b;
        let item = |ui: &mut egui::Ui, label: &str, keys: &str, enabled: bool| -> bool {
            let keys = if cfg!(target_os = "macos") { crate::i18n::mac_keys(keys) } else { keys.to_string() };
            let r = ui.add_enabled(enabled, egui::Button::new(label).shortcut_text(keys));
            if r.clicked() {
                ui.close();
            }
            r.clicked()
        };
        if let Some(p) = st.twin.as_ref().and_then(|t| twin_menu(ui, t, true)) {
            if p.other {
                out.actions.push(Action::Part(p.at));
            } else {
                st.go_to(p.at);
                ctx.request_repaint();
            }
        }
        if item(ui, &format!("▶  {}", tr("Выполнить запрос", "Run statement")), "Ctrl+Enter", true) {
            out.actions.push(Action::RunStatement);
        }
        if item(ui, &format!("⏩  {}", tr("Выполнить скрипт", "Run script")), "F5", true) {
            out.actions.push(Action::RunScript);
        }
        if item(ui, &format!("🔍  {}", tr("План запроса", "Explain plan")), "Ctrl+E", true) {
            out.actions.push(Action::Explain);
        }
        ui.separator();
        if item(ui, tr("Вырезать", "Cut"), "Ctrl+X", has_sel && !cx.read_only) {
            ctx.copy_text(text[a..b].to_string());
            text.replace_range(a..b, "");
            set_cursor(&ctx, id, text, a, a);
            out.changed = true;
        }
        if item(ui, tr("Копировать", "Copy"), "Ctrl+C", has_sel) {
            ctx.copy_text(text[a..b].to_string());
        }
        if item(ui, tr("Вставить", "Paste"), "Ctrl+V", !cx.read_only) {
            // The system's clipboard comes in as a paste to the editor.
            ctx.memory_mut(|m| m.request_focus(id));
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        if item(ui, tr("Выделить всё", "Select all"), "Ctrl+A", !text.is_empty()) {
            set_cursor(&ctx, id, text, text.len(), 0);
        }
        let gk = crate::keys::label(&cx.settings.keys, crate::keys::Cmd::Grow);
        if item(ui, tr("Расширить выделение", "Grow the selection"), &gk, !text.is_empty()) {
            if let Some((p, s)) = resize_pick(&mut st.grown, text, (b, a), true, cx) {
                set_cursor(&ctx, id, text, p, s);
                ctx.memory_mut(|m| m.request_focus(id));
            }
        }
        let sk = crate::keys::label(&cx.settings.keys, crate::keys::Cmd::AllSame);
        if item(ui, tr("Курсоры на все такие же", "Carets on all of the same"), &sk, has_sel || crate::multi::word_at(text, b).is_some()) {
            let mut m = crate::multi::Carets::one(a, b);
            m.add_all(text);
            set_many(&ctx, id, text, st, m);
            ctx.memory_mut(|m| m.request_focus(id));
        }
        ui.separator();
        if item(ui, &format!("✨  {}", tr("Форматировать", "Format")), "Ctrl+Shift+F", !cx.read_only) {
            out.actions.push(Action::Format);
        }
        if item(ui, tr("Закомментировать строки", "Comment lines"), "Ctrl+/", !cx.read_only) {
            let (s, e) = toggle_comment(text, a, b);
            set_cursor(&ctx, id, text, e, s);
            out.changed = true;
        }
        if item(ui, tr("Блочный комментарий /* */", "Block comment /* */"), &crate::keys::label(&cx.settings.keys, crate::keys::Cmd::BlockComment), !cx.read_only) {
            let (s, e) = toggle_block(text, a, b, cx.dialect);
            set_cursor(&ctx, id, text, e, s);
            out.changed = true;
        }
        let cmp = crate::keys::label(&cx.settings.keys, crate::keys::Cmd::Compare);
        if item(ui, if has_sel { tr("⇄  Сравнить выделенное…", "⇄  Compare the pick…") } else { tr("⇄  Сравнить…", "⇄  Compare…") }, &cmp, !text.trim().is_empty()) {
            out.actions.push(Action::Compare(if has_sel { text[a..b].to_string() } else { text.clone() }));
        }
        let ai_k = crate::keys::label(&cx.settings.keys, crate::keys::Cmd::Ai);
        if item(ui, if has_sel { tr("💬  Спросить ИИ о выделенном", "💬  Ask the AI about the pick") } else { tr("💬  Спросить ИИ о коде", "💬  Ask the AI about the code") }, &ai_k, !text.trim().is_empty()) {
            crate::ai_ui::ask_later(&ctx, crate::ai_ui::Ask::Code(if has_sel { text[a..b].to_string() } else { text.clone() }));
        }
        let rn = crate::keys::label(&cx.settings.keys, crate::keys::Cmd::Rename);
        if item(ui, &format!("✏  {}", tr("Переименовать…", "Rename…")), &rn, !cx.read_only && (!has_sel || b - a <= 128)) {
            start_rename(st, text, a, cx);
        }
        let qk = crate::keys::label(&cx.settings.keys, crate::keys::Cmd::Quick);
        if item(ui, &format!("💡  {}", tr("Быстрые действия…", "Quick actions…")), &qk, !cx.read_only) {
            open_quick(st, text, a, b, cx);
            ctx.memory_mut(|m| m.request_focus(id));
        }
        let sk = crate::keys::label(&cx.settings.keys, crate::keys::Cmd::Snippets);
        if item(ui, &format!("✂  {}", tr("Сниппеты…", "Snippets…")), &sk, !cx.read_only) {
            st.snip_list = Some(SnipList { q: String::new(), sel: 0, pick: a..b, of: text_hash(text) });
            ctx.memory_mut(|m| m.request_focus(id));
        }
        if item(ui, tr("Сохранить выделенное как сниппет…", "Save the pick as a snippet…"), "", has_sel) {
            out.actions.push(Action::Snippet(Some(text[a..b].to_string())));
        }
        if item(ui, tr("Дублировать строку", "Duplicate line"), "Ctrl+D", !cx.read_only) {
            let (s, e) = lines_of(text, a, b);
            let block = text[s..e].to_string();
            text.insert_str(e, &format!("\n{block}"));
            let c = b + block.len() + 1;
            set_cursor(&ctx, id, text, c, c);
            out.changed = true;
        }
        ui.separator();
        for (label, upper) in [(tr("ВЕРХНИЙ РЕГИСТР", "UPPER CASE"), true), (tr("нижний регистр", "lower case"), false)] {
            if item(ui, label, "", has_sel && !cx.read_only) {
                let s = if upper { text[a..b].to_uppercase() } else { text[a..b].to_lowercase() };
                text.replace_range(a..b, &s);
                set_cursor(&ctx, id, text, a + s.len(), a);
                out.changed = true;
            }
        }
    });

    // Hints.
    let cursor_b = output.cursor_range.map(|r| byte_of(text, r.primary.index.0));
    let has_focus = output.response.has_focus();
    // Pressed on the hints' list: the focus comes back at once, the list
    // stays for the click (or its scroll bar).
    if ctx.input(|i| i.pointer.any_pressed()) {
        st.popup_held = st.popup.is_some() && st.popup_rect.zip(ctx.input(|i| i.pointer.interact_pos())).is_some_and(|(r, p)| r.contains(p));
    }
    if st.popup_held && !has_focus {
        ctx.memory_mut(|m| m.request_focus(id));
        ctx.request_repaint();
    }
    if !has_focus && !st.popup_held {
        st.popup = None;
    }
    if !ctx.input(|i| i.pointer.any_down()) {
        st.popup_held = false;
    }
    if let Some(c) = cursor_b.filter(|_| has_focus && cx.settings.hints && st.many.is_none() && !cx.read_only) {
        // (A bracket or a comma: a call's parameters, when it's one.)
        // (A quote: a column's values, when it's one's.)
        let word_char = typed.as_deref().is_some_and(|s| s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.') || s == "(" || s == "," || s == "'");
        let moved = st.cursor.is_some_and(|(p, _)| p != c) && !out.changed;
        if moved && !forced {
            st.popup = None;
            st.parts_wait = None;
            st.values_wait = None;
        }
        let mut want = forced || (out.changed && st.popup.is_some()) || (cx.settings.hints_auto && word_char && out.changed);
        // The partitions asked for are in: hinted now.
        if st.parts_wait.as_ref().is_some_and(|(s, t)| cx.db.parts.contains_key(&(s.to_lowercase(), t.to_lowercase()))) {
            st.parts_wait = None;
            want = true;
        }
        if st.values_wait.as_ref().is_some_and(|(s, t, col)| cx.db.values.contains_key(&complete::values_key(s, t, col))) {
            st.values_wait = None;
            want = true;
        }
        if want {
            if let Some((s, t, col)) = complete::value_target(text, c, cx.dialect, cx.rels, cx.lent, forced || st.popup.as_ref().is_some_and(|p| p.forced)) {
                let known = cx.db.values.contains_key(&complete::values_key(&s, &t, &col));
                let w = (s, t, col);
                ctx.data_mut(|d| d.get_temp_mut_or_default::<Vec<(String, String, String)>>(wanted_values_id()).push(w.clone()));
                ctx.request_repaint();
                if !known {
                    st.values_wait = Some(w);
                }
            }
            if let Some((s, t)) = complete::partition_target(text, c, cx.dialect, cx.rels) {
                // (Asked each time: the app keeps them a while.)
                let known = cx.db.parts.contains_key(&(s.to_lowercase(), t.to_lowercase()));
                let w = (s, t);
                ctx.data_mut(|d| d.get_temp_mut_or_default::<Vec<(String, String)>>(wanted_parts_id()).push(w.clone()));
                ctx.request_repaint();
                if !known {
                    st.parts_wait = Some(w);
                }
            }
            let forced = forced || st.popup.as_ref().is_some_and(|p| p.forced);
            match complete::hints(text, c, cx.dialect, cx.rels, cx.lent, cx.routines, cx.db, cx.settings.hint_case, forced, cx.settings.hint_quote_schemas) {
                Some(h) => {
                    let typed_first = cx.settings.hints_typed_first;
                    // The same hint stays picked as the list changes (with
                    // the word as typed first: that, unless a hint was).
                    let was = st.popup.as_ref().and_then(|p| p.item(p.sel).and_then(|k| p.hints.items.get(k)));
                    let kept = was.and_then(|it| h.items.iter().position(|x| x == it));
                    let keep = kept.map_or(0, |k| k + typed_first as usize);
                    let moved = kept.is_some() && st.popup.as_ref().is_some_and(|p| p.moved);
                    st.popup = Some(Popup { hints: h, sel: keep, forced, typed_first, moved });
                }
                None => st.popup = None,
            }
        }
    }
    // The likeliest next words, worked out when the text or the cursor moves.
    match cursor_b.filter(|_| has_focus && cx.settings.hints && cx.settings.ghost_hints && !cx.read_only) {
        Some(c) => {
            let one = st.many.is_none() && output.cursor_range.is_some_and(|r| r.primary == r.secondary);
            let moved = st.cursor.is_none_or(|(p, _)| p != c);
            if out.changed || moved || st.ghost.as_ref().is_some_and(|(g, _)| *g != c) {
                st.ghost = if one { complete::ghost(text, c, cx.dialect, cx.rels, cx.lent, cx.routines, cx.db.keys).map(|g| (c, g)) } else { None };
            }
        }
        None => st.ghost = None,
    }
    if let (Some((_, g)), None, Some(cr)) = (st.ghost.as_ref(), st.popup.as_ref(), output.cursor_range) {
        let at = output.galley.pos_from_cursor(cr.primary).translate(output.galley_pos.to_vec2());
        let c = ui.visuals().weak_text_color().gamma_multiply(0.85);
        ui.painter().with_clip_rect(output.text_clip_rect).text(at.left_top(), egui::Align2::LEFT_TOP, g, FontId::monospace(cx.settings.font_size), c);
    }
    let now = output.cursor_range.map(|r| (byte_of(text, r.primary.index.0), byte_of(text, r.secondary.index.0)));
    // The caret moved by the keys: the text follows it at once (egui's own
    // follow is animated and lags a held key) with a line's room around.
    // In a notebook's cell, left for the notebook (the cell's own sideways
    // scroll area takes egui's "keep it in view" for both directions; room
    // above for the cell's header stuck on top).
    let by_keys = !ctx.input(|i| i.pointer.any_down());
    if let (true, Some(cr)) = (focused && by_keys && !went && (now != st.cursor || out.changed), output.cursor_range) {
        let at = output.galley.pos_from_cursor(cr.primary).translate(output.galley_pos.to_vec2());
        if cx.outer_wheel {
            let r = egui::Rect::from_min_max(at.min - egui::vec2(0.0, 40.0 + row_h + sticky_room(st, &output, clip, cr.primary, cx)), at.max + egui::vec2(0.0, row_h));
            ctx.data_mut(|d| d.insert_temp(outer_caret_id(), Some(r)));
        } else {
            // (And room for the lines that stay on top.)
            let over = sticky_room(st, &output, clip, cr.primary, cx);
            let mut r = at.expand2(egui::vec2(0.0, row_h));
            r.min.y -= over;
            ui.scroll_to_rect_animation(r, None, egui::style::ScrollAnimation::none());
        }
    }
    st.cursor = now;
    // The parameters' hint: while typing in a call (where its names in the
    // text are hidden), till the caret leaves it or Esc.
    let one_caret = output.cursor_range.filter(|r| r.primary == r.secondary).map(|r| byte_of(text, r.primary.index.0));
    match one_caret.filter(|_| focused && cx.settings.inlay_params && st.many.is_none()) {
        Some(_) if ctx.input(|i| i.key_pressed(Key::Escape)) => st.sig = None,
        Some(c) if out.changed => st.sig = crate::sql::inlay::signature_at(text, cx.dialect, cx.routines, c),
        Some(c) if st.sig.is_some() => {
            let now = crate::sql::inlay::signature_at(text, cx.dialect, cx.routines, c);
            st.sig = now.filter(|n| st.sig.as_ref().is_some_and(|o| o.open == n.open));
        }
        _ => st.sig = None,
    }
    if let (Some(sig), Some(cr)) = (st.sig.as_ref(), output.cursor_range) {
        let at = output.galley.pos_from_cursor(cr.primary).translate(output.galley_pos.to_vec2());
        egui::Area::new(id.with("sig")).order(egui::Order::Foreground).pivot(egui::Align2::LEFT_BOTTOM).fixed_pos(at.left_top() - egui::vec2(0.0, 2.0)).interactable(false).show(&ctx, |ui| {
            egui::Frame::popup(ui.style()).inner_margin(egui::Margin::symmetric(6, 3)).show(ui, |ui| {
                let mono = |t: &str| egui::RichText::new(t).monospace();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.label(mono(&format!("{}(", sig.name)));
                    for (k, p) in sig.params.iter().enumerate() {
                        if k > 0 {
                            ui.label(mono(", "));
                        }
                        let opt = sig.optional.get(k).copied().unwrap_or(false);
                        // (With its type: "p TYPE", not "p => TYPE".)
                        let typed = sig.types.get(k).is_some_and(|t| !t.is_empty());
                        let mut p = if sig.arrow && !typed { format!("{p} =>") } else { p.clone() };
                        if opt {
                            p = format!("[{p}");
                        }
                        let ty = sig.types.get(k).filter(|t| !t.is_empty());
                        if k == sig.cur {
                            ui.label(mono(&p).strong().color(ui.visuals().strong_text_color()).underline());
                        } else {
                            ui.label(mono(&p).weak());
                        }
                        if let Some(ty) = ty {
                            let c = if cx.dark { Color32::from_rgb(110, 190, 200) } else { Color32::from_rgb(20, 120, 140) };
                            let ty = mono(&format!(" {ty}")).color(if k == sig.cur { c } else { c.gamma_multiply(0.7) });
                            ui.label(if k == sig.cur { ty.strong() } else { ty });
                        }
                        if opt {
                            ui.label(mono("]").weak());
                        }
                    }
                    ui.label(mono(")"));
                    if !sig.ret.is_empty() {
                        ui.label(mono(&format!(" → {}", sig.ret)).weak());
                    }
                });
                // Its other overloads, below.
                for o in sig.others.iter().take(4) {
                    ui.label(mono(&format!("{}{o}", sig.name)).weak().small());
                }
                if sig.others.len() > 4 {
                    ui.label(egui::RichText::new(format!("{} {}", t("ещё", "more:"), sig.others.len() - 4)).weak().small());
                }
            });
        });
    }
    // F2's box: over the name, the new one typed in; Enter renames it
    // everywhere (one undo step), Esc or a click away leaves it.
    if st.rename.as_ref().is_some_and(|r| r.of != text_hash(text) || cx.read_only) {
        st.rename = None;
    }
    if let Some(r) = st.rename.as_ref().filter(|r| r.previewed() && output.galley.text() == text.as_str()) {
        // The new name at its places (the old one's veiled, room left
        // before it), as the code's text.
        let painter = ui.painter().with_clip_rect(output.text_clip_rect);
        let w = r.new.chars().count() as f32 * char_w;
        let strong = ui.visuals().strong_text_color();
        for (k, p) in r.places.iter().enumerate().filter(|(_, p)| p.end <= text.len()) {
            let color = r.colors.get(k).copied().flatten().unwrap_or(strong);
            let at = output.galley.pos_from_cursor(CCursor::new(char_of(text, p.start))).translate(output.galley_pos.to_vec2());
            if !at.intersects(output.text_clip_rect.expand2(egui::vec2(w, 0.0))) {
                continue;
            }
            painter.text(egui::pos2(at.left() - w, at.center().y), egui::Align2::LEFT_CENTER, &r.new, FontId::monospace(font), color);
        }
    }
    if let Some(r) = st.rename.as_mut() {
        let box_id = id.with("rename-box");
        let pos = output.galley.pos_from_cursor(CCursor::new(char_of(text, r.at.min(text.len())))).translate(output.galley_pos.to_vec2());
        // Over the name itself (where it's being changed); the other places
        // show the new name as it's typed.
        let w_new = if r.previewed() { r.new.chars().count() as f32 * char_w } else { 0.0 };
        let pos = egui::Rect::from_min_size(egui::pos2(pos.left() - w_new, pos.top()), egui::Vec2::ZERO);
        let n = r.places.len();
        let mut done: Option<bool> = None;
        egui::Area::new(id.with("rename")).order(egui::Order::Foreground).fixed_pos(pos.left_top() - egui::vec2(6.0, 5.0)).show(&ctx, |ui| {
            egui::Frame::popup(ui.style()).shadow(egui::Shadow::NONE).inner_margin(egui::Margin::symmetric(4, 2)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let w = (r.new.chars().count() as f32 + 4.0) * char_w;
                    let resp = ui.add(egui::TextEdit::singleline(&mut r.new).id(box_id).font(FontId::monospace(font)).desired_width(w.max(120.0)));
                    if r.first {
                        r.first = false;
                        resp.request_focus();
                        let mut s = egui::text_edit::TextEditState::load(ui.ctx(), box_id).unwrap_or_default();
                        s.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(r.new.chars().count()))));
                        s.store(ui.ctx(), box_id);
                    } else if resp.lost_focus() {
                        done = Some(ui.input(|i| i.key_pressed(Key::Enter)));
                    } else if !resp.has_focus() {
                        done = Some(false);
                    }
                    let what = match n {
                        1 => t("1 место", "1 place").to_string(),
                        n => format!("{n} {}", if crate::i18n::is_ru() { ru_places(n) } else { "places" }),
                    };
                    ui.label(egui::RichText::new(format!("{what} · Enter")).weak().small());
                });
            });
        });
        ctx.request_repaint();
        match done {
            Some(true) => {
                let r = st.rename.take().unwrap();
                let mut new = r.new.trim().to_string();
                // (Spaces or such in it: quoted, the dialect's way.)
                if !new.is_empty() && !crate::sql::refs::plain_name(&new) && !new.starts_with(['"', '`', '[']) {
                    new = if cx.dialect == Dialect::MySql { format!("`{}`", new.replace('`', "``")) } else { format!("\"{}\"", new.replace('"', "\"\"")) };
                }
                if !new.is_empty() && r.places.iter().any(|p| text.get(p.clone()) != Some(new.as_str())) {
                    let before = cursor_now.unwrap_or(r.at);
                    undo_point(&ctx, id, text, Some((before, before)));
                    // The caret: at the end of its place, renamed.
                    let shift: isize = r.places.iter().filter(|p| p.start < r.at).map(|p| new.len() as isize - (p.end - p.start) as isize).sum();
                    *text = crate::sql::refs::renamed(text, &r.places, &new);
                    let c = ((r.at as isize + shift) as usize + new.len()).min(text.len());
                    set_cursor(&ctx, id, text, c, c);
                    undo_point(&ctx, id, text, Some((c, c)));
                    out.changed = true;
                }
                ctx.memory_mut(|m| m.request_focus(id));
            }
            Some(false) => {
                st.rename = None;
                ctx.memory_mut(|m| m.request_focus(id));
            }
            None => {}
        }
    }
    #[cfg(test)]
    {
        st.caret_at = output.cursor_range.map(|c| output.galley.pos_from_cursor(c.primary).translate(output.galley_pos.to_vec2()).center());
    }
    quick_ui(ui, &ctx, id, text, st, &output, gutter, row_h, cx, &mut out);
    snip_list_ui(&ctx, id, text, st, &output, cx, &mut out);
    sticky_ui(ui, &ctx, id, text, st, &output, cx);
    let mut picked: Option<usize> = None;
    let spot = match output.cursor_range {
        Some(cr) => Some(output.galley.pos_from_cursor(cr.primary).translate(output.galley_pos.to_vec2()).left_bottom() + egui::vec2(0.0, 2.0)),
        // (Being pressed: the focus is away this frame; where it was.)
        None => st.popup_rect.map(|r| r.min),
    };
    let was_rect = st.popup_rect.take();
    let right = was_rect.map(|r| r.right() - 7.0);
    if let (Some(pop), Some(at)) = (st.popup.as_ref(), spot) {
        let area = egui::Area::new(id.with("hints")).order(egui::Order::Foreground).fixed_pos(at).show(&ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(260.0);
                ui.set_max_width(520.0);
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    if pop.typed_first {
                        let typed = text.get(pop.hints.range.clone()).unwrap_or("");
                        if hint_row(ui, pop.sel == 0, &format!("↵  {typed}"), t("как набрано", "as typed"), right) {
                            picked = Some(usize::MAX);
                        }
                    }
                    for (k, it) in pop.hints.items.iter().enumerate() {
                        let sel = k + pop.typed_first as usize == pop.sel;
                        if hint_row(ui, sel, &format!("{}  {}", it.kind.icon(), it.label), &it.detail, right) {
                            picked = Some(k);
                        }
                    }
                });
                let help = if pop.typed_first { t("↑↓ выбор · Enter/Tab или щелчок — вставить (на «как набрано» — перенос) · Esc закрыть", "↑↓ choose · Enter/Tab or a click: insert (on \"as typed\": a new line) · Esc close") } else { t("↑↓ выбор · Enter/Tab или щелчок — вставить · Esc закрыть", "↑↓ choose · Enter/Tab or a click: insert · Esc close") };
                ui.label(egui::RichText::new(help).weak().small());
            });
        });
        st.popup_rect = Some(if output.cursor_range.is_some() { area.response.rect } else { was_rect.unwrap_or(area.response.rect) });
    }
    if let Some(k) = picked {
        let pop = st.popup.take().unwrap();
        // (The word as typed: just closed.)
        if k != usize::MAX && pop.hints.items[k].kind == complete::Kind::Snippet {
            let (r, ins, _) = complete::fitted(text, pop.hints.range.clone(), &pop.hints.items[k].insert);
            put_snippet(&ctx, id, text, st, r, &ins, cx, &mut out);
        } else if k != usize::MAX {
            let c = accept(text, &pop, k);
            set_cursor(&ctx, id, text, c, c);
            out.changed = true;
        }
        ctx.memory_mut(|m| m.request_focus(id));
    }
    if let Some(k) = kept {
        if *text != k {
            *text = k;
        }
        out.changed = false;
    }
    if let Some(run) = &st.snip {
        if run.seen != *text {
            // (The fields' frames are drawn before they follow the typing.)
            ctx.request_repaint();
        }
        let caret = egui::text_edit::TextEditState::load(&ctx, id).and_then(|s| s.cursor.char_range()).map(|r| (byte_of(text, r.primary.index.0), byte_of(text, r.secondary.index.0)));
        follow_snippet(st, text, caret, ctx.memory(|m| m.has_focus(id)) || st.snip_list.is_some());
    }
    out
}

/// A row of the hints' list: clicks all along it, not on its name only.
/// (`right`: the list's edge, as of the last frame.)
fn hint_row(ui: &mut egui::Ui, sel: bool, label: &str, detail: &str, right: Option<f32>) -> bool {
    let under = ui.painter().add(egui::Shape::Noop);
    let row = ui.horizontal(|ui| {
        // (Long names or details cut to the list's width, whole on hover:
        // else one long row stretched the list across the screen.)
        let r = ui.add(egui::Button::selectable(sel, egui::RichText::new(label).monospace()).frame_when_inactive(sel).truncate());
        if !detail.is_empty() {
            ui.add(egui::Label::new(egui::RichText::new(detail).weak().small()).truncate());
        }
        r
    });
    if sel {
        row.inner.scroll_to_me(None);
    }
    let mut rect = row.response.rect;
    rect.max.x = right.unwrap_or(rect.max.x);
    let all = ui.interact(rect, row.inner.id.with("row"), egui::Sense::click());
    if all.hovered() && !sel {
        ui.painter().set(under, egui::Shape::rect_filled(rect, crate::ui::RADIUS, ui.visuals().widgets.hovered.weak_bg_fill.gamma_multiply(0.6)));
    }
    all.clicked() || row.inner.clicked()
}

/// The selection (bytes), if any; else None.
#[cfg(test)]
impl EditorState { pub fn popup_rect_dbg(&self) -> Option<egui::Rect> { self.popup_rect } }

pub fn selection(st: &EditorState) -> Option<Range<usize>> {
    st.cursor.filter(|(a, b)| a != b).map(|(a, b)| a.min(b)..a.max(b))
}

#[cfg(test)]
mod tests {

    #[test]
    fn block_comment_round_trip() {
        use crate::sql::lex::{Tk, lex};
        for x in ["a */ b", "/* c */", "*/*", "x *\\/ y", "/\\\\* z", "plain", "a / b * c"] {
            assert_eq!(unescape_ends(&escape_ends(x)), x, "{x}");
            assert_eq!(unescape_ends(&unescape_ends(&escape_ends(&escape_ends(x)))), x, "{x}");
        }
        assert_eq!(escape_ends("/* c */"), "/\\* c *\\/");
        // Wrapped: one comment however many inside, in each dialect; and back.
        let src = "select 1 /* one */,\n  2 -- two\nfrom t /* three */";
        for d in [Dialect::Oracle, Dialect::Postgres, Dialect::MySql, Dialect::ClickHouse, Dialect::Sqlite] {
            let mut t = src.to_string();
            let (s, e) = toggle_block(&mut t, 0, src.len(), d);
            assert_eq!((s, e), (0, t.len()));
            let toks: Vec<_> = lex(&t, d).into_iter().filter(|x| x.kind != Tk::Space).collect();
            assert_eq!(toks.len(), 1, "{d:?}: {t}");
            assert_eq!(toks[0].kind, Tk::BlockComment);
            // Twice over, then undone twice from a caret inside.
            let n = t.len();
            let (s2, e2) = toggle_block(&mut t, 0, n, d);
            assert_eq!((s2, e2), (0, t.len()));
            toggle_block(&mut t, 5, 5, d);
            toggle_block(&mut t, 5, 5, d);
            assert_eq!(t, src, "{d:?}");
        }
        // Nothing picked: the line, past its indent.
        let mut t = "select 1;\n    where x = 1\n".to_string();
        toggle_block(&mut t, 14, 14, Dialect::Oracle);
        assert_eq!(t, "select 1;\n    /*where x = 1*/\n");
    }

    use super::*;

    #[test]
    fn changed_span_on_whole_letters() {
        // «Н» and «М» share their first byte: the span starts at the letter.
        let (old, new) = ("select 'Нет' from dual", "select 'Мир' from dual");
        let r = changed_span(old, new);
        assert_eq!(&new[r.clone()], "Мир");
        // All replaced (Ctrl+A, Ctrl+V), shared bytes at both ends.
        let (old, new) = ("-- Ната\nselect 1", "-- Маша\nselect 2");
        let r = changed_span(old, new);
        assert!(new.is_char_boundary(r.start) && new.is_char_boundary(r.end));
        assert_eq!(&new[r], "Маша\nselect 2");
        assert_eq!(changed_span("ab", "ab"), 2..2);
        assert_eq!(&"жук"[changed_span("жар", "жук")], "ук");
    }

    #[test]
    fn lines_moved() {
        let mut t = String::from("one\ntwo\nthree\nfour");
        // The caret's line up.
        assert_eq!(move_lines(&mut t, 5, 5, true), Some(-4));
        assert_eq!(t, "two\none\nthree\nfour");
        assert_eq!(move_lines(&mut t, 1, 1, true), None);
        // Two lines selected (to the next line's start) down, then to the end.
        assert_eq!(move_lines(&mut t, 0, 8, false), Some(6));
        assert_eq!(t, "three\ntwo\none\nfour");
        assert_eq!(move_lines(&mut t, 6, 13, false), Some(5));
        assert_eq!(t, "three\nfour\ntwo\none");
        assert_eq!(move_lines(&mut t, 16, 16, false), None);
    }
}
