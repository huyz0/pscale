//! The settings of a session that goes on at another node.

use std::sync::Arc;

use super::{Derived, Gucs, Saved, Values, find};

/// Bytes that [`Gucs::export`] did not write.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Malformed;

fn put(to: &mut Vec<u8>, s: &str) {
    to.extend_from_slice(&(s.len() as u32).to_be_bytes());
    to.extend_from_slice(s.as_bytes());
}

fn take<'a>(from: &mut &'a [u8]) -> Result<&'a str, Malformed> {
    let (len, rest) = from.split_first_chunk().ok_or(Malformed)?;
    let len = u32::from_be_bytes(*len) as usize;
    let (s, rest) = rest.split_at_checked(len).ok_or(Malformed)?;
    *from = rest;
    std::str::from_utf8(s).map_err(|_| Malformed)
}

impl Gucs {
    /// Writes what differs from what the session began with, if that has changed since the last
    /// call. In a transaction, which may undo a change, those `before` it.
    pub(crate) fn export(&mut self, before: Option<&Saved>, to: &mut Vec<u8>) -> bool {
        let last = self.exported.as_ref().unwrap_or(&self.base);
        let now = before.map_or(&self.now, |b| &b.now);
        if Arc::ptr_eq(last, now) {
            return false;
        }
        for (i, text) in now.text.iter().enumerate() {
            if *text != self.base.text[i] {
                put(to, super::SETTINGS[i].name);
                put(to, text);
            }
        }
        for (name, value) in &now.custom {
            put(to, name);
            put(to, value);
        }
        self.exported = Some(Arc::clone(now));
        true
    }

    /// Takes up what [`export`](Gucs::export) wrote elsewhere, which the client was told there.
    /// `told_more` if it may have been told of other settings since, that are gone: it is told of all
    /// again then.
    pub(crate) fn import(&mut self, mut from: &[u8], told_more: bool) -> Result<(), Malformed> {
        let mut new = Values::clone(&self.base);
        while !from.is_empty() {
            let (name, value) = (take(&mut from)?, take(&mut from)?);
            match find(name) {
                Some((i, _)) => new.text[i] = value.into(),
                None => drop(new.custom.insert(name.into(), value.into())),
            }
        }
        new.derived = Derived::new(&self.directory, &new.text);
        let new = Arc::new(new);
        self.now = Arc::clone(&new);
        self.after = Arc::clone(&new);
        (self.reported, self.told_more) = (Some(Arc::clone(&new)), told_more);
        self.exported = Some(new);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pscale_sql::utility::SetValue;

    fn all(g: &Gucs) -> Vec<String> {
        g.show_all().map(|s| s.join("|")).collect()
    }

    fn began() -> Gucs {
        let mut g = Gucs::new("db", "ann", 100);
        g.set_at_startup("application_name", "psql").unwrap();
        g
    }

    fn set(g: &mut Gucs, name: &str, values: &[&str]) {
        let values: Vec<_> = values.iter().map(|v| SetValue::Text((*v).into())).collect();
        g.set(name, &values, false).unwrap();
        g.commit();
    }

    #[test]
    fn settings_go_along_and_are_reset_to_what_they_began_with() {
        let (mut a, mut out) = (began(), Vec::new());
        assert!(!a.export(None, &mut out));
        set(&mut a, "application_name", &["new"]);
        set(&mut a, "search_path", &["x y", "$user"]);
        set(&mut a, "statement_timeout", &["7s"]);
        set(&mut a, "my.own", &["é"]);
        assert!(a.export(None, &mut out));
        assert!(!a.export(None, &mut out));
        let mut b = began();
        b.import(&out, false).unwrap();
        assert_eq!(all(&b), all(&a));
        assert_eq!(b.show("my.own").unwrap().1, "é");
        assert_eq!(b.get().statement_timeout, a.get().statement_timeout);
        assert_eq!(b.get().bind.search_path, ["x y", "ann"]);
        // The client knows them, and the node that holds it.
        b.report_changes(&mut |name, _| panic!("{name} told twice"));
        assert!(!b.export(None, &mut out));
        b.reset_all();
        assert_eq!(b.show("application_name").unwrap().1, "psql");
        out.clear();
        assert!(b.export(None, &mut out));
        assert_eq!(out, b"");
    }

    /// `SET` in a block that is lost told the client of a value that is no more.
    #[test]
    fn a_client_that_was_told_of_more_is_told_of_all_again() {
        let (mut b, mut told) = (began(), 0);
        b.import(&[], true).unwrap();
        b.report_changes(&mut |name, value| {
            told += 1;
            assert!(name != "application_name" || value == "psql");
        });
        let mut all = 0;
        b.report_all(&mut |_, _| all += 1);
        assert_eq!(told, all);
        b.report_changes(&mut |name, _| panic!("{name} told twice"));
    }

    #[test]
    fn a_part_of_them_is_refused() {
        let (mut a, mut out) = (began(), Vec::new());
        set(&mut a, "statement_timeout", &["7s"]);
        a.export(None, &mut out);
        for n in 1..out.len() {
            assert_eq!(began().import(&out[..n], false), Err(Malformed), "{n}");
        }
    }
}
