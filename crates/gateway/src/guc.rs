//! The session's settings (`guc.c`): what `SET`, `RESET` and `SHOW` accept, print and undo.
//!
//! [`SETTINGS`] lists every setting there is; those whose effect pscale does not have (the
//! planner's `enable_sort`) are kept and printed all the same, as clients set them blindly.

mod derive;
mod table;
mod value;

use std::collections::BTreeMap;
use std::sync::Arc;

use pscale_sql::cache::path_bytes;
use pscale_sql::utility::SetValue;
use pscale_sql::{SqlError, SqlState};

pub(crate) use derive::{Derived, level};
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
pub(crate) struct Gucs {
    user: String,
    /// What `RESET` goes back to: the defaults with the startup message's settings.
    base: Arc<Values>,
    /// What holds now.
    now: Arc<Values>,
    /// What holds once the transaction commits: without its `SET LOCAL`s.
    after: Arc<Values>,
    /// The settings as last told to the client, if that was after the start.
    reported: Option<Arc<Values>>,
}

fn unrecognized(name: &str) -> SqlError {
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

    /// Itself, if it is no larger than a session's settings may be.
    fn bounded(self) -> Result<Self, SqlError> {
        if self.bytes() <= MAX_BYTES {
            return Ok(self);
        }
        let detail = format!("A session's settings may take {MAX_BYTES} bytes.");
        Err(SqlError::new(SqlState(*b"53200"), "out of memory").with_detail(detail))
    }
}

/// `valid_custom_variable_name`, and `plpgsql`'s reserved prefix.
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
        _ => Ok(()),
    }
}

fn find(name: &str) -> Option<(usize, &'static Setting)> {
    SETTINGS
        .iter()
        .enumerate()
        .find(|(_, s)| s.name.eq_ignore_ascii_case(name))
}

fn cannot_change(s: &Setting, more: &str) -> SqlError {
    SqlError::new(
        SqlState(*b"55P02"),
        format!("parameter \"{}\" cannot be changed{more}", s.name),
    )
}

impl Gucs {
    /// The defaults for `user`.
    pub(crate) fn new(user: &str, max_connections: usize) -> Self {
        let mut text: Vec<Arc<str>> = SETTINGS.iter().map(|s| s.default.into()).collect();
        if let Some((i, _)) = find("session_authorization") {
            text[i] = user.into();
        }
        if let Some((i, _)) = find("max_connections") {
            text[i] = max_connections.to_string().into();
        }
        let values = Arc::new(Values {
            derived: Derived::new(user, &text),
            text,
            custom: BTreeMap::new(),
        });
        Gucs {
            user: user.to_string(),
            base: Arc::clone(&values),
            now: Arc::clone(&values),
            after: values,
            reported: None,
        }
    }

    /// The settings in the form the session reads them.
    pub(crate) fn get(&self) -> &Derived {
        &self.now.derived
    }

    /// `values` with `name` set to `new`, a list only where the setting is one.
    fn with(&self, values: &Values, name: &str, new: &[SetValue]) -> Result<Values, SqlError> {
        let mut out = values.clone();
        let Some((i, setting)) = find(name) else {
            if !name.contains('.') {
                return Err(unrecognized(name));
            }
            check_custom(name)?;
            let all: Vec<&str> = new.iter().map(SetValue::as_str).collect();
            out.custom.insert(name.to_ascii_lowercase(), all.join(", "));
            return out.bounded();
        };
        match setting.kind {
            // There are no other roles to become (FR-S5).
            Kind::Internal if setting.name == "session_authorization" => {
                return if new.first().map(SetValue::as_str) == Some(&*self.user) {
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
        out.derived = Derived::new(&self.user, &out.text);
        out.bounded()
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
                let name = name.to_ascii_lowercase();
                // A custom setting once named is remembered, empty.
                let known = out
                    .custom
                    .get_mut(&name)
                    .ok_or_else(|| unrecognized(&name))?;
                *known = self.base.custom.get(&name).cloned().unwrap_or_default();
            }
        }
        out.derived = Derived::new(&self.user, &out.text);
        Ok(out)
    }

    /// `SET [LOCAL] name = new`; no value is `DEFAULT`.
    pub(crate) fn set(
        &mut self,
        name: &str,
        new: &[SetValue],
        local: bool,
    ) -> Result<(), SqlError> {
        let change = |values: &Values| match new {
            [] => self.reset_in(values, name),
            _ => self.with(values, name, new),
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
        Ok(())
    }

    /// `RESET ALL`.
    pub(crate) fn reset_all(&mut self) {
        self.now = Arc::clone(&self.base);
        self.after = Arc::clone(&self.base);
    }

    /// A setting of the startup message: the value as one string, and what `RESET` gives.
    pub(crate) fn set_at_startup(&mut self, name: &str, new: &str) -> Result<(), SqlError> {
        let list = matches!(find(name), Some((_, s)) if s.kind.is_list());
        let all: Vec<SetValue> = if list {
            value::split_list(new)
                .ok_or_else(|| value::invalid(name, new).with_detail("List syntax is invalid."))?
                .into_iter()
                .map(SetValue::Text)
                .collect()
        } else {
            vec![SetValue::Text(new.to_string())]
        };
        let mut base = self.with(&self.base, name, &all)?;
        if let Some((
            i,
            Setting {
                kind: Kind::SearchPath,
                ..
            },
        )) = find(name)
        {
            // Shown as it was written.
            base.text[i] = new.into();
        }
        let base = Arc::new(base);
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
        v.map(|v| (lower, v.clone()))
            .ok_or_else(|| unrecognized(name))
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
        if Arc::ptr_eq(told, &self.now) {
            return;
        }
        for name in REPORTED {
            if let Some((i, s)) = find(name)
                && told.text[i] != self.now.text[i]
            {
                report(s.name, &self.now.text[i]);
            }
        }
        self.reported = Some(Arc::clone(&self.now));
    }
}
