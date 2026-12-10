//! Routines a database has of its own, for hints and parameters like the
//! user's: Oracle's packages (DBMS_RANDOM.VALUE, DBMS_LOB.SUBSTR, UTL_RAW…).

use std::sync::{Arc, OnceLock};

use super::Dialect;
use crate::db::{Arg, Routine};

/// Whose they are (the user's own never are: Oracle's schemas are left
/// out of theirs).
pub const OWNER: &str = "SYS";

fn parse(text: &str) -> Vec<Routine> {
    let mut out: Vec<Routine> = Vec::new();
    let mut last = (String::new(), String::new(), String::new());
    for l in text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
        let f: Vec<&str> = l.split('|').collect();
        let [pkg, name, overload, pos, arg, ty, mode, def] = f[..] else { continue };
        let key = (pkg.to_string(), name.to_string(), overload.to_string());
        if key != last || out.is_empty() {
            out.push(Routine { schema: OWNER.into(), package: pkg.into(), name: name.into(), ..Default::default() });
            last = key;
        }
        let r = out.last_mut().unwrap();
        if pos == "0" {
            r.ret = ty.into();
        } else if arg != "-" {
            r.args.push(Arg { name: arg.into(), ty: ty.into(), mode: mode.replace('/', " "), default: def == "Y" });
        }
    }
    out
}

/// A database's own routines (none known: empty).
pub fn of(d: Dialect) -> Arc<Vec<Routine>> {
    static ORA: OnceLock<Arc<Vec<Routine>>> = OnceLock::new();
    match d {
        Dialect::Oracle => ORA.get_or_init(|| Arc::new(parse(include_str!("builtins.txt")))).clone(),
        _ => Arc::default(),
    }
}

/// The user's routines with the database's own after them (those from
/// before taken out first).
pub fn with_own(mut user: Vec<Routine>, d: Dialect) -> Vec<Routine> {
    let own = of(d);
    if own.is_empty() {
        return user;
    }
    user.retain(|r| r.schema != OWNER);
    user.extend(own.iter().cloned());
    user
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oracles_packages_read() {
        let o = of(Dialect::Oracle);
        let v: Vec<&Routine> = o.iter().filter(|r| r.package == "DBMS_RANDOM" && r.name == "VALUE").collect();
        assert_eq!(v.len(), 2);
        assert!(v.iter().any(|r| r.args.is_empty() && r.ret == "NUMBER"));
        assert!(v.iter().any(|r| r.args.iter().map(|a| a.name.as_str()).collect::<Vec<_>>() == ["LOW", "HIGH"]));
        let s = o.iter().find(|r| r.package == "DBMS_RANDOM" && r.name == "STRING").unwrap();
        assert_eq!(s.args.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["OPT", "LEN"]);
        let put = o.iter().find(|r| r.package == "DBMS_OUTPUT" && r.name == "PUT_LINE").unwrap();
        assert!(put.ret.is_empty());
        assert!(of(Dialect::Postgres).is_empty());
        // Not twice.
        let twice = with_own(with_own(Vec::new(), Dialect::Oracle), Dialect::Oracle);
        assert_eq!(twice.len(), o.len());
    }
}
