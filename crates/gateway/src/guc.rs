//! The session's settings (`guc.c`): what `SET`, `RESET` and `SHOW` accept, print and undo.
//!
//! [`SETTINGS`] lists every setting there is; those whose effect pscale does not have (the
//! planner's `enable_sort`) are kept and printed all the same, as clients set them blindly.

mod derive;
mod portable;
mod table;
mod value;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pscale_catalog::Snapshot;
use pscale_sql::cache::path_bytes;
use pscale_sql::utility::SetValue;
use pscale_sql::{SqlError, SqlState};
use pscale_syscat::Directory;

pub(crate) use derive::{Derived, Look, follow, level};
use table::{Kind, REPORTED, SETTINGS, Setting};
pub(crate) use value::boolean;

/// One session's value of every setting.
#[derive(Clone, Debug)]
struct Values {
    /// In the order of [`SETTINGS`], as `SHOW` prints them.
    text: Vec<Arc<str>>,
    /// Settings with a dot in their name, which are not checked.
    custom: BTreeMap<String, String>,
    derived: Derived,
}

/// The settings before a transaction or a savepoint.
#[derive(Clone)]
pub(crate) struct Saved {
    now: Arc<Values>,
    after: Arc<Values>,
}

/// A session's settings.
#[derive(Clone)]
pub(crate) struct Gucs {
    /// What the session's catalog is, for the names of its objects.
    directory: Arc<Directory>,
    /// What `RESET` goes back to: the defaults with the startup message's settings.
    base: Arc<Values>,
    /// What holds now.
    now: Arc<Values>,
    /// What holds once the transaction commits: without its `SET LOCAL`s.
    after: Arc<Values>,
    /// Every custom setting named so far, in lower case: Postgres knows one for as long as the
    /// session lasts, empty where it was only set in a transaction that is over or undone. Shared
    /// with the copies, so that a query that fails leaves its names too.
    named: Arc<Mutex<BTreeSet<String>>>,
    /// The settings as last told to the client, if that was after the start.
    reported: Option<Arc<Values>>,
    /// The client may have been told of others since then.
    told_more: bool,
    /// The settings as last written for another node, if that was after the start.
    exported: Option<Arc<Values>>,
}

pub(crate) fn unrecognized(name: &str) -> SqlError {
    if table::is_missing(name) {
        return SqlError::unsupported(&format!("the setting \"{}\"", name.to_ascii_lowercase()));
    }
    SqlError::new(
        SqlState::UNDEFINED_OBJECT,
        format!("unrecognized configuration parameter \"{name}\""),
    )
}

/// What a session's settings may take: each change of one copies them all.
const MAX_BYTES: usize = 1 << 20;

impl Values {
    fn bytes(&self) -> usize {
        let custom = self.custom.iter().map(|(k, v)| 64 + k.len() + v.len());
        let text = self.text.iter().map(|t| 32 + t.len());
        custom.chain(text).sum::<usize>() + path_bytes(&self.derived.bind.search_path)
    }

    /// Itself, if with `more` bytes it is no larger than a session's settings may be.
    fn bounded(self, more: usize) -> Result<Self, SqlError> {
        if self.bytes() + more <= MAX_BYTES {
            return Ok(self);
        }
        let detail = format!("A session's settings may take {MAX_BYTES} bytes.");
        Err(SqlError::new(SqlState(*b"53200"), "out of memory").with_detail(detail))
    }
}

/// `valid_custom_variable_name`, and the reserved prefixes of `plpgsql` and pgvector.
fn check_custom(name: &str) -> Result<(), SqlError> {
    let bad = |detail: &str| {
        let e = SqlError::new(
            SqlState(*b"42602"),
            format!("invalid configuration parameter name \"{name}\""),
        );
        Err(e.with_detail(detail))
    };
    let letter = |c: char| c.is_ascii_alphabetic() || c == '_' || !c.is_ascii();
    let simple = |part: &str| {
        part.starts_with(letter)
            && part
                .chars()
                .all(|c| letter(c) || c.is_ascii_digit() || c == '$')
    };
    if !name.split('.').all(simple) {
        return bad(
            "Custom parameter names must be two or more simple identifiers separated by dots.",
        );
    }
    const KNOWN: [&str; 5] = [
        "check_asserts",
        "extra_errors",
        "extra_warnings",
        "print_strict_params",
        "variable_conflict",
    ];
    match name.split_once('.') {
        Some((class, rest))
            if class.eq_ignore_ascii_case("plpgsql")
                && !KNOWN.iter().any(|k| k.eq_ignore_ascii_case(rest)) =>
        {
            bad("\"plpgsql\" is a reserved prefix.")
        }
        // What they have is in the table of settings.
        Some((class, _))
            if let Some(own) = ["hnsw", "ivfflat"]
                .iter()
                .find(|c| c.eq_ignore_ascii_case(class)) =>
        {
            bad(&format!("\"{own}\" is a reserved prefix."))
        }
        _ => Ok(()),
    }
}

fn find(name: &str) -> Option<(usize, &'static Setting)> {
    SETTINGS
        .iter()
        .enumerate()
        .find(|(_, s)| s.name.eq_ignore_ascii_case(name))
}

/// A setting's value in one string, as `SET` would have it: a list's entries.
fn parts(name: &str, new: &str) -> Result<Vec<SetValue>, SqlError> {
    let list = matches!(find(name), Some((_, s)) if s.kind.is_list());
    if !list {
        return Ok(vec![SetValue::Text(new.to_string())]);
    }
    let all = value::split_list(new)
        .ok_or_else(|| value::invalid(name, new).with_detail("List syntax is invalid."))?;
    Ok(all.into_iter().map(SetValue::Text).collect())
}

fn cannot_change(s: &Setting, more: &str) -> SqlError {
    SqlError::new(
        SqlState(*b"55P02"),
        format!("parameter \"{}\" cannot be changed{more}", s.name),
    )
}

impl Gucs {
    /// The defaults for `user` in `database`.
    pub(crate) fn new(database: &str, user: &str, max_connections: usize) -> Self {
        let mut text: Vec<Arc<str>> = SETTINGS.iter().map(|s| s.default.into()).collect();
        if let Some((i, _)) = find("session_authorization") {
            text[i] = user.into();
        }
        if let Some((i, _)) = find("max_connections") {
            text[i] = max_connections.to_string().into();
        }
        let directory = Arc::new(Directory::new(database, user));
        let values = Arc::new(Values {
            derived: Derived::new(&directory, &text),
            text,
            custom: BTreeMap::new(),
        });
        Gucs {
            directory,
            base: Arc::clone(&values),
            now: Arc::clone(&values),
            after: values,
            named: Arc::default(),
            reported: None,
            told_more: false,
            exported: None,
        }
    }

    /// What the session calls the objects of its catalog.
    pub(crate) fn directory(&self) -> Arc<Directory> {
        Arc::clone(&self.directory)
    }

    pub(crate) fn user(&self) -> &str {
        self.directory.user()
    }

    /// A statement that begins now sees `catalog`.
    pub(crate) fn see(&self, catalog: &Arc<Snapshot>) {
        self.directory.see(catalog);
    }

    /// That catalog.
    pub(crate) fn seen(&self) -> Option<Arc<Snapshot>> {
        self.directory.seen()
    }

    /// The transaction is over: no catalog is kept for the next one.
    pub(crate) fn forget(&self) {
        self.directory.forget();
    }

    /// The settings in the form the session reads them.
    pub(crate) fn get(&self) -> &Derived {
        &self.now.derived
    }

    fn known(&self) -> MutexGuard<'_, BTreeSet<String>> {
        self.named.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the names of the custom settings take.
    fn names(&self) -> usize {
        self.known().iter().map(|n| 32 + n.len()).sum()
    }

    /// `values` with `name` set to `new`, a list only where the setting is one; a search path
    /// is shown as it was `written`.
    fn with(
        &self,
        values: &Values,
        name: &str,
        new: &[SetValue],
        written: Option<&str>,
    ) -> Result<Values, SqlError> {
        let mut out = values.clone();
        let Some((i, setting)) = find(name) else {
            if !name.contains('.') {
                return Err(unrecognized(name));
            }
            check_custom(name)?;
            let all: Vec<&str> = new.iter().map(SetValue::as_str).collect();
            out.custom.insert(name.to_ascii_lowercase(), all.join(", "));
            return out.bounded(self.names());
        };
        match setting.kind {
            // There are no other roles to become (FR-S5).
            Kind::Internal if setting.name == "session_authorization" => {
                return if new.first().map(SetValue::as_str) == Some(self.user()) {
                    Ok(out)
                } else {
                    Err(SqlError::unsupported("SET SESSION AUTHORIZATION"))
                };
            }
            Kind::Internal => return Err(cannot_change(setting, "")),
            Kind::Startup => {
                return Err(cannot_change(setting, " without restarting the server"));
            }
            _ => {}
        }
        if new.len() > 1 && !setting.kind.is_list() {
            return Err(SqlError::new(
                SqlState::INVALID_PARAMETER_VALUE,
                format!("SET {name} takes only one argument"),
            ));
        }
        out.text[i] = value::check(setting, name, new, &values.text[i])?.into();
        out.derived = Derived::new(&self.directory, &out.text);
        if let (Kind::SearchPath, Some(w)) = (&setting.kind, written) {
            out.text[i] = w.into();
        }
        out.bounded(self.names())
    }

    /// `values` with `name` as the session began with it.
    fn reset_in(&self, values: &Values, name: &str) -> Result<Values, SqlError> {
        let mut out = values.clone();
        match find(name) {
            // The user never changes.
            Some((_, s)) if s.name == "session_authorization" => {}
            Some((_, s)) if matches!(s.kind, Kind::Internal) => return Err(cannot_change(s, "")),
            Some((_, s)) if matches!(s.kind, Kind::Startup) => {
                return Err(cannot_change(s, " without restarting the server"));
            }
            Some((i, _)) => out.text[i] = Arc::clone(&self.base.text[i]),
            None => {
                if !name.contains('.') {
                    return Err(unrecognized(name));
                }
                check_custom(name)?;
                let name = name.to_ascii_lowercase();
                let first = self.base.custom.get(&name).cloned().unwrap_or_default();
                out.custom.insert(name, first);
            }
        }
        out.derived = Derived::new(&self.directory, &out.text);
        out.bounded(self.names())
    }

    /// `SET [LOCAL] name = new`; no value is `DEFAULT`.
    pub(crate) fn set(
        &mut self,
        name: &str,
        new: &[SetValue],
        local: bool,
    ) -> Result<(), SqlError> {
        self.set_as(name, (!new.is_empty()).then_some(new), None, local)
    }

    fn set_as(
        &mut self,
        name: &str,
        new: Option<&[SetValue]>,
        written: Option<&str>,
        local: bool,
    ) -> Result<(), SqlError> {
        let change = |values: &Values| match new {
            None => self.reset_in(values, name),
            Some(new) => self.with(values, name, new, written),
        };
        let now = Arc::new(change(&self.now)?);
        if !local {
            // The same, unless an earlier SET LOCAL holds only for now.
            self.after = if Arc::ptr_eq(&self.now, &self.after) {
                Arc::clone(&now)
            } else {
                Arc::new(change(&self.after)?)
            };
        }
        self.now = now;
        self.know(name);
        Ok(())
    }

    /// Remembers the name of a custom setting, whose size has been checked with its value.
    fn know(&self, name: &str) {
        if find(name).is_none() {
            let name = name.to_ascii_lowercase();
            self.known().insert(name);
        }
    }

    /// `set_config`: a value as one string, `None` for `DEFAULT`.
    pub(crate) fn set_text(
        &mut self,
        name: &str,
        new: Option<&str>,
        local: bool,
    ) -> Result<(), SqlError> {
        let all = new.map(|v| parts(name, v)).transpose()?;
        self.set_as(name, all.as_deref(), new, local)
    }

    /// Whether `other` has the very same values.
    pub(crate) fn is_same(&self, other: &Gucs) -> bool {
        Arc::ptr_eq(&self.now, &other.now) && Arc::ptr_eq(&self.after, &other.after)
    }

    /// Takes the values that `changed`, once a copy of these, has now.
    pub(crate) fn follow(&mut self, changed: &Gucs) {
        self.now = Arc::clone(&changed.now);
        self.after = Arc::clone(&changed.after);
    }

    /// `RESET ALL`.
    pub(crate) fn reset_all(&mut self) {
        self.now = Arc::clone(&self.base);
        self.after = Arc::clone(&self.base);
    }

    /// A setting of the startup message: the value as one string, and what `RESET` gives.
    pub(crate) fn set_at_startup(&mut self, name: &str, new: &str) -> Result<(), SqlError> {
        let all = parts(name, new)?;
        let base = Arc::new(self.with(&self.base, name, &all, Some(new))?);
        self.know(name);
        self.now = Arc::clone(&base);
        self.after = Arc::clone(&base);
        self.base = base;
        Ok(())
    }

    /// `SHOW name`: the setting's own name and its value.
    pub(crate) fn show(&self, name: &str) -> Result<(String, String), SqlError> {
        if let Some((i, s)) = find(name) {
            return Ok((s.name.to_string(), self.now.text[i].to_string()));
        }
        let lower = name.to_ascii_lowercase();
        let v = self.now.custom.get(&lower);
        match v {
            Some(v) => Ok((lower, v.clone())),
            None if self.known().contains(&lower) => Ok((lower, String::new())),
            None => Err(unrecognized(name)),
        }
    }

    /// The name that `SHOW name` heads its column with.
    pub(crate) fn canonical(name: &str) -> String {
        find(name).map_or_else(|| name.to_ascii_lowercase(), |(_, s)| s.name.to_string())
    }

    /// `SHOW ALL`: every setting's name, value and description, in name order.
    pub(crate) fn show_all(&self) -> impl Iterator<Item = [&str; 3]> {
        SETTINGS
            .iter()
            .zip(&self.now.text)
            // `GUC_NO_SHOW_ALL`.
            .filter(|(s, _)| s.name != "default_with_oids")
            .map(|(s, v)| [s.name, &**v, s.about])
    }

    /// What keeping them takes beside `earlier`, kept already: nothing if none was set since.
    pub(crate) fn bytes_since(&self, earlier: Option<&Saved>) -> usize {
        let is = |v: &Arc<Values>| {
            earlier.is_some_and(|s| Arc::ptr_eq(&s.now, v) || Arc::ptr_eq(&s.after, v))
        };
        let now = if is(&self.now) { 0 } else { self.now.bytes() };
        if is(&self.after) || Arc::ptr_eq(&self.now, &self.after) {
            now
        } else {
            now + self.after.bytes()
        }
    }

    /// What to go back to when the transaction or the savepoint rolls back.
    pub(crate) fn save(&self) -> Saved {
        Saved {
            now: Arc::clone(&self.now),
            after: Arc::clone(&self.after),
        }
    }

    /// Whether nothing changed since `saved`.
    pub(crate) fn is_at(&self, saved: &Saved) -> bool {
        Arc::ptr_eq(&self.now, &saved.now) && Arc::ptr_eq(&self.after, &saved.after)
    }

    /// Undoes everything since `saved`.
    pub(crate) fn restore(&mut self, saved: Saved) {
        (self.now, self.after) = (saved.now, saved.after);
    }

    /// The transaction committed: its `SET LOCAL`s end.
    pub(crate) fn commit(&mut self) {
        self.now = Arc::clone(&self.after);
    }

    /// Calls `report` for every reported setting, in Postgres's order.
    pub(crate) fn report_all(&self, report: &mut dyn FnMut(&str, &str)) {
        for name in REPORTED {
            if let Some((i, s)) = find(name) {
                report(s.name, &self.now.text[i]);
            }
        }
    }

    /// Calls `report` for each reported setting that changed since the client was last told.
    pub(crate) fn report_changes(&mut self, report: &mut dyn FnMut(&str, &str)) {
        let told = self.reported.as_ref().unwrap_or(&self.base);
        // This runs before every `ReadyForQuery`: nearly always nothing was set since.
        if Arc::ptr_eq(told, &self.now) && !self.told_more {
            return;
        }
        for name in REPORTED {
            if let Some((i, s)) = find(name)
                && (self.told_more || told.text[i] != self.now.text[i])
            {
                report(s.name, &self.now.text[i]);
            }
        }
        (self.reported, self.told_more) = (Some(Arc::clone(&self.now)), false);
    }
}
