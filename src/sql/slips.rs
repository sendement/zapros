//! Slips a statement shows by its shape: one clause word put for another
//! (ON for WHERE, WHERE for HAVING or the other way round, AND for ON or
//! for a CASE's END) and clauses out of their order. Said where the slip
//! is, with what was likely meant — for the checker and for a server's
//! error.

use std::ops::Range;

use super::Dialect;
use super::lex::{self, Tk, Tok};
use crate::i18n::t;

/// A slip: the word it's at, what's wrong and what was meant.
#[derive(Clone, Debug, PartialEq)]
pub struct Slip {
    pub range: Range<usize>,
    pub msg: String,
}

const AGGS: &[&str] = &["COUNT", "SUM", "AVG", "MIN", "MAX", "ARRAY_AGG", "STRING_AGG", "LISTAGG", "GROUP_CONCAT", "MEDIAN", "STDDEV", "VARIANCE", "UNIQ", "UNIQEXACT", "COUNTIF", "SUMIF", "AVGIF", "ARGMAX", "ARGMIN", "GROUPARRAY"];

/// Where each clause of a query goes: WHERE before GROUP BY…
fn place(w: &str) -> Option<usize> {
    Some(match w {
        "FROM" => 0,
        "WHERE" => 1,
        "GROUP BY" => 2,
        "HAVING" => 3,
        "ORDER BY" => 4,
        "LIMIT" => 5,
        _ => return None,
    })
}

/// The slips of one statement (`src`: the statement, or a script with it;
/// ranges in `src`).
pub fn slips(src: &str, d: Dialect) -> Vec<Slip> {
    let toks: Vec<Tok> = lex::lex(src, d).into_iter().filter(|t| !t.trivia()).collect();
    let up: Vec<String> = toks.iter().map(|t| if matches!(t.kind, Tk::Keyword | Tk::Word) { t.text(src).to_ascii_uppercase() } else { String::new() }).collect();
    let kw = |k: usize, w: &str| toks.get(k).is_some_and(|t| t.kind == Tk::Keyword) && up[k] == w;
    // Each token's bracket depth, and the statement it's in (by ; / /).
    let mut depth = vec![0i32; toks.len()];
    let mut stmt = vec![0usize; toks.len()];
    let (mut dd, mut sn) = (0i32, 0usize);
    for (k, tk) in toks.iter().enumerate() {
        if tk.kind == Tk::Close {
            dd -= 1;
        }
        depth[k] = dd;
        stmt[k] = sn;
        if tk.kind == Tk::Open {
            dd += 1;
        }
        if matches!(tk.kind, Tk::Semi | Tk::Slash) && dd == 0 {
            sn += 1;
        }
    }
    let same = |a: usize, b: usize| depth[a] == depth[b] && stmt[a] == stmt[b];
    // The clause word for token k ("GROUP BY" at GROUP).
    let clause = |k: usize| -> Option<String> {
        if toks[k].kind != Tk::Keyword && up[k] != "STRAIGHT_JOIN" {
            return None;
        }
        match up[k].as_str() {
            "GROUP" | "ORDER" if kw(k + 1, "BY") => Some(format!("{} BY", up[k])),
            "FROM" | "WHERE" | "HAVING" | "LIMIT" | "JOIN" | "ON" | "SELECT" | "SET" | "USING" => Some(up[k].clone()),
            "FETCH" if d == Dialect::Oracle => Some("LIMIT".into()),
            // (MySQL.)
            "STRAIGHT_JOIN" => Some("JOIN".into()),
            _ => None,
        }
    };
    let say = |k: usize, ru: &'static str, en: &'static str| Slip { range: toks[k].start..toks[k].end, msg: t(ru, en).to_string() };
    let mut out = Vec::new();
    // Per query level: the clauses seen (word, token).
    for k in 0..toks.len() {
        let Some(c) = clause(k) else { continue };
        // What's before it at its level: back to its SELECT (or the start).
        let mut back: Vec<(String, usize)> = Vec::new();
        let mut j = k;
        while j > 0 {
            j -= 1;
            if depth[j] < depth[k] || stmt[j] != stmt[k] {
                break;
            }
            if !same(j, k) {
                continue;
            }
            if let Some(b) = clause(j) {
                let stop = b == "SELECT";
                back.push((b, j));
                if stop {
                    break;
                }
            }
            // (UNION and the like start the next query.)
            if toks[j].kind == Tk::Keyword && matches!(up[j].as_str(), "UNION" | "INTERSECT" | "EXCEPT" | "MINUS") {
                break;
            }
        }
        let in_select = back.iter().any(|(b, _)| b == "SELECT");
        let nearest = back.iter().find(|(b, _)| b != "ON").map(|(b, _)| b.as_str());
        match c.as_str() {
            // ON with no JOIN before it: a WHERE meant.
            "ON" if in_select && !matches!(up.get(k + 1).map(String::as_str), Some("CONFLICT" | "DUPLICATE" | "CLUSTER" | "DELETE" | "UPDATE" | "COMMIT")) => {
                if matches!(nearest, Some("FROM" | "WHERE" | "GROUP BY" | "HAVING" | "ORDER BY")) {
                    out.push(say(k, "ON бывает только у JOIN — условие на строки пишется после WHERE", "ON belongs to a JOIN: a condition on rows goes after WHERE"));
                }
            }
            "WHERE" | "GROUP BY" | "HAVING" | "ORDER BY" | "LIMIT" if in_select => {
                // Right after a JOIN's table: its ON is missing.
                if c == "WHERE" && nearest == Some("JOIN") {
                    // (MySQL, SQLite: a plain JOIN may go with a WHERE only.)
                    let lax = matches!(d, Dialect::MySql | Dialect::Sqlite) && back.iter().find(|(b, _)| b == "JOIN").is_some_and(|(_, j)| *j > 0 && (up[j - 1] == "INNER" || !super::join_word(&up[j - 1])));
                    let cross = lax || back.iter().find(|(b, _)| b == "JOIN").is_some_and(|(_, j)| *j > 0 && matches!(up[j - 1].as_str(), "CROSS" | "NATURAL" | "ARRAY" | "PASTE"));
                    if !cross && !back.iter().take_while(|(b, _)| b != "JOIN").any(|(b, _)| b == "ON" || b == "USING") {
                        out.push(say(k, "После JOIN нужно ON с условием соединения, а WHERE — уже после него", "A JOIN needs ON with the join's condition; WHERE comes after it"));
                        continue;
                    }
                }
                // Out of order: a clause that goes before one already there.
                let me = place(&c).unwrap();
                if let Some((b, _)) = back.iter().find(|(b, _)| place(b).is_some_and(|p| p > me)) {
                    let msg = match (c.as_str(), b.as_str()) {
                        ("WHERE", "GROUP BY" | "HAVING") => t("WHERE пишется до GROUP BY; условие на группы (на агрегаты) — это HAVING", "WHERE goes before GROUP BY; a condition on groups (on aggregates) is HAVING").to_string(),
                        _ => format!("{c} {} {b}: {}", t("пишется до", "goes before"), t("порядок — WHERE, GROUP BY, HAVING, ORDER BY, LIMIT", "the order is WHERE, GROUP BY, HAVING, ORDER BY, LIMIT")),
                    };
                    out.push(Slip { range: toks[k].start..toks[k].end, msg });
                    continue;
                }
                // The clause's own text: up to the next clause at its level.
                let end = (k + 1..toks.len()).find(|&j| depth[j] < depth[k] || stmt[j] != stmt[k] || (same(j, k) && clause(j).is_some_and(|x| x != "ON"))).unwrap_or(toks.len());
                let body = k + 1 + usize::from(c.contains(' '))..end;
                let agg = body.clone().find(|&j| same(j, k) && AGGS.contains(&up[j].as_str()) && toks.get(j + 1).is_some_and(|t| t.kind == Tk::Open));
                let grouped = back.iter().any(|(b, _)| b == "GROUP BY");
                if c == "WHERE" && agg.is_some() {
                    out.push(say(k, "В WHERE нельзя агрегаты (count, sum…) — условие на них пишется в HAVING после GROUP BY", "Aggregates (count, sum…) can't be in WHERE: a condition on them goes in HAVING after GROUP BY"));
                } else if c == "HAVING" && d != Dialect::MySql && !grouped && agg.is_none() && !body.is_empty() && !back.iter().any(|(_, j)| (*j..k).any(|x| AGGS.contains(&up[x].as_str()))) {
                    out.push(say(k, "HAVING — условие на группы после GROUP BY; условие на строки пишется в WHERE", "HAVING is a condition on groups after GROUP BY; a condition on rows goes in WHERE"));
                }
            }
            "JOIN" => {
                // JOIN t [a] AND …: an ON meant.
                let mut j = k + 1;
                while j < toks.len() && (matches!(toks[j].kind, Tk::Word | Tk::Quoted | Tk::Dot) || kw(j, "AS")) {
                    j += 1;
                }
                if j > k + 1 && kw(j, "AND") {
                    out.push(say(j, "Условие соединения JOIN пишется после ON, а не AND", "A JOIN's condition goes after ON, not AND"));
                }
            }
            _ => {}
        }
    }
    // CASE … THEN x AND, (with no END): an END meant.
    let mut open: Vec<usize> = Vec::new();
    for k in 0..toks.len() {
        if toks[k].kind != Tk::Keyword {
            continue;
        }
        match up[k].as_str() {
            "CASE" if !(k > 0 && up[k - 1] == "END") => open.push(k),
            "END" if !matches!(up.get(k + 1).map(String::as_str), Some("IF" | "LOOP")) => {
                open.pop();
            }
            "AND" if open.last().is_some_and(|&c| same(c, k)) => {
                // Followed by what ends an expression's list: , ) FROM AS
                // or an alias then one of those.
                let ends = |j: usize| j >= toks.len() || matches!(toks[j].kind, Tk::Comma | Tk::Close | Tk::Semi) || (toks[j].kind == Tk::Keyword && matches!(up[j].as_str(), "FROM" | "AS" | "INTO" | "WHERE" | "GROUP" | "ORDER"));
                let alias = toks.get(k + 1).is_some_and(|t| matches!(t.kind, Tk::Word | Tk::Quoted)) && ends(k + 2);
                if ends(k + 1) || alias {
                    out.push(say(k, "CASE закрывается END — здесь, похоже, AND вместо END", "CASE is closed by END: this looks like AND instead of END"));
                    open.pop();
                }
            }
            _ => {}
        }
    }
    out.sort_by_key(|s| s.range.start);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(src: &str) -> Vec<String> {
        crate::i18n::set_ru(false);
        slips(src, Dialect::Postgres).into_iter().map(|s| format!("{}: {}", &src[s.range], s.msg.split([':', ';', ',']).next().unwrap())).collect()
    }

    #[test]
    fn words_put_for_others() {
        assert_eq!(at("select * from orders on total > 1"), ["on: ON belongs to a JOIN"]);
        assert_eq!(at("select * from a join b where a.id = b.id"), ["where: A JOIN needs ON with the join's condition"]);
        assert_eq!(at("select * from a join b and a.id = b.id"), ["and: A JOIN's condition goes after ON"]);
        assert_eq!(at("select a, count(*) from t where count(*) > 1 group by a"), ["where: Aggregates (count"]);
        assert_eq!(at("select a from t group by a where a > 1"), ["where: WHERE goes before GROUP BY"]);
        assert_eq!(at("select a from t having a > 1"), ["having: HAVING is a condition on groups after GROUP BY"]);
        assert_eq!(at("select a from t order by a group by a"), ["group: GROUP BY goes before ORDER BY"]);
        assert_eq!(at("select case when a then 1 else 0 and as x from t"), ["and: CASE is closed by END"]);
        assert_eq!(at("select case when a then 1 and, b from t"), ["and: CASE is closed by END"]);
    }

    #[test]
    fn right_ones_left_alone() {
        for ok in [
            "select a, count(*) from t join u on u.id = t.id where t.x > 1 group by a having count(*) > 1 order by a limit 5",
            "select * from a left join b on a.id = b.id and b.x = 1 where a.y = 2",
            "select case when a and b then 1 end x from t",
            "select * from a cross join b where a.x = b.x",
            "select max(x) from t having max(x) > 1",
            "insert into t values (1) on conflict (id) do nothing",
            "create index i on t (a)",
            "select * from (select a from t where a > 1) s join u on u.a = s.a where s.a < 5",
            "select a from t where x in (select y from u group by y) order by a",
            "select a from t union select b from u order by 1",
        ] {
            assert!(at(ok).is_empty(), "{ok}: {:?}", at(ok));
        }
    }
}
