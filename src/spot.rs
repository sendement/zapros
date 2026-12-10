//! Something on the screen pointed at (the model's "show me"): a text
//! looked for among what was drawn this frame, and framed for a few
//! seconds where it is. For a setting, the settings' pages are gone through
//! one by one till it's on one.

use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use egui::{Color32, LayerId, Order, Pos2, Rect, Shape, Stroke};

/// How long it's framed.
const SHOWN: Duration = Duration::from_millis(4000);
/// Frames to look for it on the screen (on each settings page).
const LOOK: u32 = 3;

pub struct Spot {
    /// What's looked for (its words, as written on the screen).
    pub text: String,
    /// Where it was found (updated each frame: it may move, scroll).
    pub found: Option<Rect>,
    /// Since when it's framed.
    pub since: Option<Instant>,
    /// Told when found or not.
    pub reply: Option<Sender<String>>,
    /// In the settings: the page being looked at.
    pub settings_page: Option<usize>,
    /// Out of sight in a scrolled part: scrolled to.
    pub scroll_to: Option<Rect>,
    /// Not shown at all, not even in its frame (the AI's chat, where its
    /// answer says the same words).
    pub not_in: Option<Rect>,
    /// Framed by its place as drawn (a notebook's cell), not by a text.
    pub place: Option<egui::Id>,
    frames: u32,
    /// In the settings: the best match so far (how good, on which page);
    /// once all were looked at, settled on that page.
    best_page: Option<(u32, usize)>,
    settled: bool,
}

/// A place drawn this frame (looked up by `Spot::place`).
pub fn put_place(ctx: &egui::Context, id: egui::Id, r: Rect) {
    let n = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(id, (r, n)));
}

fn place(ctx: &egui::Context, id: egui::Id) -> Option<(Rect, Rect)> {
    let (r, n): (Rect, u64) = ctx.data(|d| d.get_temp(id))?;
    (n + 1 >= ctx.cumulative_pass_nr()).then_some((r, r.intersect(ctx.content_rect())))
}

impl Spot {
    pub fn new(text: &str, reply: Option<Sender<String>>) -> Spot {
        Spot { text: text.to_string(), found: None, since: None, reply, settings_page: None, scroll_to: None, not_in: None, place: None, frames: 0, best_page: None, settled: false }
    }

    /// Framed by a place drawn under this id (`put_place`).
    pub fn at(mut self, id: egui::Id) -> Spot {
        self.place = Some(id);
        self
    }

    /// Looked for in the settings, from their first page.
    pub fn in_settings(mut self) -> Spot {
        self.settings_page = Some(0);
        self
    }
}

/// Lower case, the leading icons and trailing marks off, spaces as one.
pub fn norm(s: &str) -> String {
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    s.trim_matches(|c: char| !c.is_alphanumeric()).to_string()
}

/// Words' stems (their first five letters: a word's forms alike —
/// «прокрутки», «прокрутка»).
fn stems(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 3).map(|w| w.chars().take(5).collect::<String>()).collect()
}

/// How well a drawn text matches (0: not): the same words (exact, its
/// start, inside), else most of the words, in other forms (the more, the
/// better; a long text less).
fn score(drawn: &str, want: &str) -> u32 {
    let d = norm(drawn);
    if d.is_empty() || want.is_empty() {
        return 0;
    }
    if d == want {
        return 1000;
    }
    if d.starts_with(want) && want.chars().count() >= 3 {
        return 900;
    }
    if want.chars().count() >= 4 && d.contains(want) && d.chars().count() <= want.chars().count() * 4 {
        return 800;
    }
    let w = stems(want);
    let ds = stems(&d);
    if w.is_empty() || ds.len() > 14 {
        return 0;
    }
    let hit = w.iter().filter(|x| ds.contains(x)).count();
    // (One word: only in a short text, not a line of code holding it.)
    let need = if w.len() == 1 { 1 } else { 2.max(w.len().div_ceil(2)) };
    if hit < need || w.len() == 1 && ds.len() > 3 {
        return 0;
    }
    (10 * hit + 10 - (ds.len() - hit).min(10)) as u32
}

/// The best match of the frame's texts: where it is, where it shows, how good.
fn find(ctx: &egui::Context, want: &str, not_in: Option<Rect>) -> Option<(Rect, Rect, u32)> {
    let want = norm(want);
    let mut layers: Vec<LayerId> = ctx.memory(|m| m.layer_ids().collect());
    if !layers.contains(&LayerId::background()) {
        layers.push(LayerId::background());
    }
    let mut best: Option<(u32, usize, Rect, Rect)> = None;
    ctx.graphics(|g| {
        for l in &layers {
            // (Our own frame isn't looked in.)
            if l.order == Order::Tooltip && l.id == egui::Id::new("spot") {
                continue;
            }
            let Some(list) = g.get(*l) else { continue };
            for cs in list.all_entries() {
                walk(&cs.shape, &mut |pos, galley| {
                    let r = galley.rect.translate(pos.to_vec2());
                    if not_in.is_some_and(|n| n.intersects(r)) {
                        return;
                    }
                    let s = score(galley.text(), &want);
                    if s == 0 {
                        return;
                    }
                    let len = galley.text().chars().count();
                    let seen = r.intersect(cs.clip_rect);
                    // Better: a closer match, then a shorter text, then in sight.
                    let better = match &best {
                        None => true,
                        Some((bs, bl, _, bseen)) => (s, std::cmp::Reverse(len), seen.is_positive() as u8) > (*bs, std::cmp::Reverse(*bl), bseen.is_positive() as u8),
                    };
                    if better {
                        best = Some((s, len, r, seen));
                    }
                });
            }
        }
    });
    best.map(|(s, _, r, seen)| (r, seen, s))
}

/// The text drawn at a place (what a thing found is called there).
fn shown_text(ctx: &egui::Context, at: Rect) -> Option<String> {
    let mut layers: Vec<LayerId> = ctx.memory(|m| m.layer_ids().collect());
    layers.push(LayerId::background());
    let mut out = None;
    ctx.graphics(|g| {
        for l in &layers {
            let Some(list) = g.get(*l) else { continue };
            for cs in list.all_entries() {
                walk(&cs.shape, &mut |pos, galley| {
                    if out.is_none() && galley.rect.translate(pos.to_vec2()) == at {
                        out = Some(galley.text().to_string());
                    }
                });
            }
        }
    });
    out
}

fn walk(shape: &Shape, f: &mut impl FnMut(Pos2, &egui::Galley)) {
    match shape {
        Shape::Text(t) => f(t.pos, &t.galley),
        Shape::Vec(v) => {
            for s in v {
                walk(s, f);
            }
        }
        _ => {}
    }
}

/// At the frame's end: looked for, framed, given up.
pub fn paint(app: &mut crate::app::App, ctx: &egui::Context) {
    let Some(spot) = app.spot.as_mut() else { return };
    ctx.request_repaint_after(Duration::from_millis(33));
    // (Not in the AI's chat: its answer says the same words.)
    spot.not_in = ctx.data(|d| d.get_temp::<Rect>(egui::Id::new("ai-panel-rect")));
    let got = match spot.place {
        Some(id) => place(ctx, id).map(|(r, seen)| (r, seen, 1000)),
        None => find(ctx, &spot.text, spot.not_in),
    };
    // In the settings: every page looked at (a few frames each), the best
    // one settled on (at once if it's the very words).
    if let Some(p) = spot.settings_page.filter(|_| !spot.settled) {
        spot.frames += 1;
        if spot.frames < LOOK {
            return;
        }
        spot.frames = 0;
        if let Some((_, _, s)) = got {
            if spot.best_page.is_none_or(|(b, _)| s > b) {
                spot.best_page = Some((s, p));
            }
        }
        let exact = spot.best_page.is_some_and(|(b, _)| b >= 900);
        if !exact && p + 1 < crate::dialogs::SETTINGS_PAGES {
            spot.settings_page = Some(p + 1);
            return;
        }
        match spot.best_page {
            Some((_, bp)) => {
                spot.settled = true;
                spot.settings_page = Some(bp);
            }
            None => {
                if let Some(tx) = spot.reply.take() {
                    tx.send(format!("Not found in the settings: \"{}\" (try other words, as the settings window may write them)", spot.text)).ok();
                }
                app.spot = None;
            }
        }
        return;
    }
    match got {
        Some((r, seen, _)) => {
            spot.found = Some(r);
            spot.scroll_to = (!seen.is_positive() || seen.height() < r.height().min(200.0) * 0.6).then_some(r);
            if spot.since.is_none() {
                spot.since = Some(Instant::now());
                if let Some(tx) = spot.reply.take() {
                    // (What it's called there, when looked for in other words.)
                    let called = shown_text(ctx, r);
                    let called = called.filter(|c| norm(c) != norm(&spot.text)).map(|c| format!(" (it's called \"{c}\")")).unwrap_or_default();
                    let page = spot.settings_page.map(|p| format!(", on the settings' page \"{}\"", crate::dialogs::settings_page_name(p))).unwrap_or_default();
                    tx.send(format!("Shown: \"{}\"{called}{page}, framed on the screen.", spot.text)).ok();
                }
            }
        }
        None if spot.since.is_none() => {
            spot.frames += 1;
            // (Its place not drawn: looked for by its words then.)
            if spot.frames >= LOOK && spot.place.is_some() {
                spot.place = None;
                spot.frames = 0;
                return;
            }
            if spot.frames >= LOOK {
                spot.frames = 0;
                if let Some(tx) = spot.reply.take() {
                    let where_ = if spot.settings_page.is_some() { "in the settings" } else { "on the screen" };
                    tx.send(format!("Not found {where_}: \"{}\" (look for the words as written in the app)", spot.text)).ok();
                }
                app.spot = None;
            }
            return;
        }
        None => {}
    }
    let Some(spot) = app.spot.as_ref() else { return };
    let (Some(r), Some(since)) = (spot.found, spot.since) else { return };
    let t = since.elapsed().as_secs_f32();
    if t > SHOWN.as_secs_f32() {
        app.spot = None;
        return;
    }
    // A frame breathing in amber (apart from the app's blues), fading at
    // the end.
    let amber = Color32::from_rgb(255, 184, 48);
    let fade = (1.0 - ((t - (SHOWN.as_secs_f32() - 0.6)) / 0.6).clamp(0.0, 1.0)) * (t / 0.08).clamp(0.0, 1.0);
    let beat = 0.6 + 0.4 * (t * std::f32::consts::TAU * 1.2).cos().abs();
    let p = ctx.layer_painter(LayerId::new(Order::Tooltip, egui::Id::new("spot")));
    let grow = 4.0 + 3.0 * (1.0 - beat);
    let rr = r.expand(grow);
    p.rect_filled(rr, 6.0, amber.gamma_multiply(0.14 * fade));
    p.rect_stroke(rr, 6.0, Stroke::new(2.5, amber.gamma_multiply(beat * fade)), egui::StrokeKind::Outside);
    // (A glow round it.)
    p.rect_stroke(rr.expand(3.0), 8.0, Stroke::new(4.0, amber.gamma_multiply(0.25 * beat * fade)), egui::StrokeKind::Outside);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches() {
        assert_eq!(score("📊 Продажи", &norm("продажи")), 1000);
        assert_eq!(score("Прокрутка тачпадом", &norm("прокрутка")), 900);
        assert_eq!(score("Разрешить модели выполнять запросы и изменять базу", &norm("выполнять запросы")), 800);
        assert_eq!(score("select * from orders where id in (select 1)", &norm("orders")), 0, "a long text around a short word isn't it");
        assert_eq!(score("Ок", &norm("ок")), 1000);
        assert_eq!(score("Окно", &norm("ок")), 0);
        // Other forms of the words, some of them.
        assert!(score("Прокрутка тачпадом", &norm("скорость прокрутки тачпада")) > 0);
        assert!(score("Прокрутка тачпадом", &norm("скорость прокрутки тачпада")) > score("Скорость", &norm("скорость прокрутки тачпада")));
        assert_eq!(score("Крестик закрытия вкладки", &norm("скорость прокрутки тачпада")), 0);
        assert!(score("Индекс для поиска по смыслу (RAG)", &norm("поиск по смыслу")) > 0);
    }
}
