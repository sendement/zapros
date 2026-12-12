//! How each statement's last run went, kept by its place in the text: it
//! moves along as the text around is edited and goes once the statement
//! itself is changed.

use std::ops::Range;
use std::time::{Duration, Instant};

use crate::sql::{self, Dialect};

#[derive(Clone, Debug, PartialEq)]
pub enum How {
    Running,
    /// Rows it gave (`true`: more are there).
    Rows(usize, bool),
    /// Rows it changed (when the server says).
    Done(Option<u64>),
    Failed(String),
    Stopped,
}

#[derive(Clone, Debug)]
pub struct Mark {
    pub at: Range<usize>,
    pub run: u64,
    pub how: How,
    pub took: Duration,
    /// When it ended, for the tip ("14:02:31").
    pub when: String,
    /// In a script's loop: how many times.
    pub times: usize,
    since: Instant,
    /// Its first and last lines.
    pub lines: (usize, usize),
}

impl Mark {
    /// How long: what it took, or so far.
    pub fn time(&self) -> Duration {
        if self.how == How::Running { self.since.elapsed() } else { self.took }
    }
}

#[derive(Default)]
pub struct Marks {
    list: Vec<Mark>,
    /// The text the marks are places in (the editor's, as of its last frame).
    src: String,
    /// The text the run began with: the server's places are in it.
    began: String,
    /// Its statements, split once (when one's text isn't as sent).
    split: Option<Vec<Range<usize>>>,
    stale: bool,
}

/// Where a piece of `old` is in `new`, when the edit didn't touch it.
fn carried(old: &str, new: &str) -> impl Fn(&Range<usize>) -> Option<Range<usize>> + use<> {
    let (a, b) = (old.as_bytes(), new.as_bytes());
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let most = a.len().min(b.len()) - head;
    let tail = a.iter().rev().zip(b.iter().rev()).take(most).take_while(|(x, y)| x == y).count();
    let (n, m) = (a.len(), b.len());
    // Something put right after a statement's end (blanks between, no ";"
    // nor an empty line) goes on with it.
    let blank = |x: &[u8]| x.iter().all(u8::is_ascii_whitespace);
    let (gone, put) = (&a[head..n - tail], &b[head..m - tail]);
    let adds = !blank(gone) || put.iter().find(|c| !c.is_ascii_whitespace()).is_some_and(|c| !matches!(c, b';' | b'/'));
    let space = a[..head].iter().rev().take_while(|c| c.is_ascii_whitespace()).count();
    let joined = a[head - space..head].iter().filter(|&&c| c == b'\n').count() < 2;
    let goes_on = (adds && joined).then_some(head - space);
    move |r| {
        if r.end <= head {
            (goes_on.is_none_or(|g| r.end < g)).then(|| r.clone())
        } else if r.start >= n - tail {
            Some(r.start + m - n..r.end + m - n)
        } else {
            None
        }
    }
}

impl Marks {
    /// The editor's text now.
    pub fn sync(&mut self, text: &str) {
        if self.src != text {
            if !self.list.is_empty() {
                let to = carried(&self.src, text);
                self.list.retain_mut(|m| match to(&m.at) {
                    Some(r) => {
                        m.at = r;
                        true
                    }
                    None => false,
                });
            }
            self.src.clear();
            self.src.push_str(text);
            self.stale = true;
        }
        if std::mem::take(&mut self.stale) {
            let ends: Vec<usize> = self.src.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i).collect();
            for m in &mut self.list {
                m.lines = (ends.partition_point(|&e| e < m.at.start), ends.partition_point(|&e| e < m.at.end));
            }
        }
    }

    pub fn list(&self) -> &[Mark] {
        &self.list
    }

    /// A run begins: what it says of places is about the text as it is.
    pub fn begin(&mut self) {
        self.began = self.src.clone();
        self.split = None;
    }

    /// The statement sent as `sql` from `at` of the run's text.
    fn place(&mut self, at: usize, sql: &str, d: Dialect) -> Option<Range<usize>> {
        let rest = self.began.get(at..)?;
        if !sql.is_empty() && rest.starts_with(sql) {
            return Some(at..at + sql.trim_end().len());
        }
        // (Its variables' values put in.)
        let began = &self.began;
        let split = self.split.get_or_insert_with(|| sql::split(began, d, true));
        let r = split.iter().find(|r| r.start <= at && at < r.end)?.clone();
        let r = at..at + self.began[at..r.end].trim_end().trim_end_matches(';').trim_end().len();
        sql::first_word(&self.began[r.clone()]).eq_ignore_ascii_case(&sql::first_word(sql)).then_some(r)
    }

    pub fn started(&mut self, run: u64, at: usize, sql: &str, d: Dialect) {
        let Some(mut r) = self.place(at, sql, d) else { return };
        if self.began != self.src {
            match carried(&self.began, &self.src)(&r) {
                Some(x) => r = x,
                None => return,
            }
        }
        // Another pass of a loop.
        let times = self.list.iter().find(|m| m.run == run && m.at == r).map_or(0, |m| m.times);
        self.list.retain(|m| m.at.end <= r.start || m.at.start >= r.end);
        self.list.push(Mark { at: r, run, how: How::Running, took: Duration::ZERO, when: String::new(), times: times + 1, since: Instant::now(), lines: (0, 0) });
        self.stale = true;
    }

    /// The one started last ended (or gave its first rows).
    pub fn ended(&mut self, run: u64, how: How, took: Duration, when: String) {
        if let Some(m) = self.list.iter_mut().rev().find(|m| m.run == run && m.how == How::Running) {
            m.how = how;
            m.took = took;
            m.when = when;
        }
    }

    /// More rows came of the run's last statement.
    pub fn rows(&mut self, run: u64, n: usize, more: bool) {
        if let Some(m) = self.list.iter_mut().rev().find(|m| m.run == run && matches!(m.how, How::Rows(..))) {
            m.how = How::Rows(n, more);
        }
    }

    /// The run's over; stopped by hand, what it was at is marked so.
    pub fn over(&mut self, run: u64, stopped: bool) {
        if let Some(m) = self.list.iter_mut().rev().find(|m| m.run == run) {
            if m.how == How::Running || (stopped && matches!(m.how, How::Failed(_))) {
                m.took = m.time();
                m.how = How::Stopped;
            }
        }
        self.began = String::new();
        self.split = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ran(text: &str, sqls: &[&str]) -> Marks {
        let mut m = Marks::default();
        m.sync(text);
        m.begin();
        for s in sqls {
            m.started(1, text.find(s).unwrap(), s, Dialect::Postgres);
            m.ended(1, How::Rows(1, false), Duration::from_millis(5), String::new());
        }
        m.over(1, false);
        m.sync(text);
        m
    }

    fn places(m: &Marks) -> Vec<&str> {
        m.list().iter().map(|x| &m.src[x.at.clone()]).collect()
    }

    #[test]
    fn moves_with_the_text_and_goes_when_changed() {
        let src = "select 1;\n\nselect 2\n  from t;\nselect 3;";
        let mut m = ran(src, &["select 1", "select 2\n  from t", "select 3"]);
        assert_eq!(m.list().iter().map(|x| x.lines).collect::<Vec<_>>(), [(0, 0), (2, 3), (4, 4)]);
        // Lines before: all moved.
        let s = format!("-- top\n{src}");
        m.sync(&s);
        assert_eq!(places(&m), ["select 1", "select 2\n  from t", "select 3"]);
        assert_eq!(m.list()[1].lines, (3, 4));
        // The second changed: its mark goes, the others stay.
        let s = s.replace("from t", "from tt");
        m.sync(&s);
        assert_eq!(places(&m), ["select 1", "select 3"]);
    }

    #[test]
    fn values_put_in_and_loops() {
        let src = "select * from t_&m;\nselect :a;";
        let mut m = Marks::default();
        m.sync(src);
        m.begin();
        for k in 1..4 {
            m.started(7, 0, &format!("select * from t_0{k}"), Dialect::Oracle);
            m.ended(7, How::Rows(k, false), Duration::ZERO, String::new());
        }
        assert_eq!(places(&m), ["select * from t_&m"]);
        assert_eq!((m.list()[0].times, m.list()[0].how.clone()), (3, How::Rows(3, false)));
        // Not what's written there: no mark.
        m.started(7, 0, "update x set y = 1", Dialect::Oracle);
        assert_eq!(m.list().len(), 1);
    }

    #[test]
    fn edited_while_running_and_stopped() {
        let mut m = Marks::default();
        m.sync("select 1;\nselect 2;");
        m.begin();
        m.started(1, 0, "select 1", Dialect::Postgres);
        m.sync("--\nselect 1;\nselect 2;");
        m.ended(1, How::Done(None), Duration::ZERO, String::new());
        m.started(1, 10, "select 2", Dialect::Postgres);
        assert_eq!(places(&m), ["select 1", "select 2"]);
        m.ended(1, How::Failed("cancelled".into()), Duration::ZERO, String::new());
        m.over(1, true);
        assert_eq!(m.list()[1].how, How::Stopped);
    }
}
