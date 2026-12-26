//! What uses what: a relation that a default or a `CHECK` names by its number is not dropped
//! without them (`dependency.c`).

mod member;

use std::collections::BTreeSet;
use std::sync::Arc;

use pscale_exec::func::quote_ident;
use pscale_exec::types::Datum;
use pscale_sql::foreign::ForeignKey;
use pscale_sql::{ColumnDef, SequenceDef, SequenceOwner, SqlError, SqlState, TableDef, uses};
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::define::Notice;
use crate::snapshot::Snapshot;
use crate::stored::{
    At, CHECKS, COLUMNS, Cursor, FIRST_ID, USES, VIEW_USES, corrupt, id_datum, text,
};
use crate::view::view_called;
use crate::{Database, Error};

pub(crate) use member::Member;

/// How many dependents a message lists (`MAX_REPORTED_DEPS`).
const MOST_TOLD: usize = 100;

/// What has to go with a relation or a part of it.
pub(crate) struct Target {
    pub id: u32,
    /// The part alone that a view may need, as [`part_of`](crate::view::part_of) has it.
    pub part: Option<u64>,
    /// How messages call it.
    pub name: String,
}

impl Target {
    /// Whether what needs `part` of the relation, as a row of [`USES`] has it, needs this.
    fn is_needed_as(&self, part: u64) -> bool {
        self.part.is_none_or(|p| p == part)
    }
}

/// The user in `row` of [`USES`] and the part it has there.
fn user_of(row: Vec<Datum>) -> Result<(u32, u64), Error> {
    let mut c = Cursor::new(row);
    c.id()?;
    Ok((c.id()?, c.long()?))
}

/// What names a relation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum User {
    /// A default or a `CHECK`.
    Expression,
    Foreign,
    View,
    /// A table or a sequence that goes with its schema.
    Member,
}

/// What a search for uses came to so far.
struct Found<'a> {
    /// The users met, by relation and part.
    met: BTreeSet<(u32, u64)>,
    gone: &'a [u32],
    path: &'a [String],
    out: Vec<Dependent>,
}

/// The users of a relation, or of a view that was met among them.
struct Users {
    /// Those not looked at yet, the last first.
    left: Vec<(u32, u64)>,
    /// How messages call what they use.
    of: String,
    /// The view, which comes after them.
    view: Option<Dependent>,
}

/// The default or the `CHECK` of a table, or the view, that names a relation.
pub(crate) struct Dependent {
    table: u32,
    part: u32,
    /// How messages call it.
    what: String,
    /// The relation, likewise.
    of: String,
    /// Whether it is the default of a view's column.
    of_view: bool,
    kind: User,
}

impl Dependent {
    /// Whether it is a view.
    pub(crate) fn is_view(&self) -> bool {
        self.kind == User::View
    }

    /// What it is.
    pub(crate) fn what(&self) -> &str {
        &self.what
    }

    /// Orders foreign keys by age, after the rest.
    pub(crate) fn age(&self) -> Option<u32> {
        (self.kind == User::Foreign).then_some(self.part)
    }

    /// A foreign key depends on the columns too, of which `column` goes.
    pub(crate) fn through(&mut self, column: &str) {
        if self.kind == User::Foreign {
            self.of = column.to_string();
        }
    }
}

/// A relation's name in a message: with its schema, unless `path` leads to it.
pub(crate) fn shown(path: &[String], schema: &str, name: &str) -> String {
    match path.iter().any(|s| s == schema) {
        true => quote_ident(name),
        false => format!("{}.{}", quote_ident(schema), quote_ident(name)),
    }
}

/// How messages call index `name`.
pub(crate) fn index_called(path: &[String], schema: &str, name: &str) -> String {
    format!("index {}", shown(path, schema, name))
}

fn is_check(part: u32) -> bool {
    part >= FIRST_ID
}

fn in_the_way(message: String) -> SqlError {
    SqlError::new(SqlState::DEPENDENT_OBJECTS_STILL_EXIST, message)
}

/// What `part` of `def`, a table with keys or a view, which names `of`, is.
fn of_table(
    (def, foreign): (&TableDef, Option<&[Arc<ForeignKey>]>),
    part: u64,
    of: String,
    path: &[String],
) -> Result<Dependent, Error> {
    let part = u32::try_from(part).map_err(|_| corrupt())?;
    let kind = if foreign.is_some() { "table" } else { "view" };
    let on = format!("{kind} {}", shown(path, &def.schema, &def.name));
    let mut foreign = foreign.unwrap_or_default().iter();
    let foreign = foreign.find(|k| k.id == part);
    let what = if is_check(part) {
        let check = def.checks.iter().find(|c| c.id == part);
        let name = check.map(|c| &c.name).or(foreign.map(|k| &k.name));
        let name = name.ok_or_else(corrupt)?;
        format!("constraint {name} on {on}")
    } else {
        let column = def.columns.get(part as usize).ok_or_else(corrupt)?;
        format!("default value for column {} of {on}", column.name)
    };
    Ok(Dependent {
        table: def.id,
        part,
        what,
        of,
        of_view: kind == "view",
        kind: match foreign {
            Some(_) => User::Foreign,
            None => User::Expression,
        },
    })
}

impl Database {
    pub(crate) fn put_column(
        &self,
        txn: &Txn,
        table: u32,
        ordinal: usize,
        c: &ColumnDef,
    ) -> Result<(), Error> {
        let row = [
            id_datum(table),
            Datum::Int4(i32::try_from(ordinal).map_err(|_| corrupt())?),
            text(&c.name),
            id_datum(c.ty.oid),
            Datum::Int4(c.ty.typmod),
            Datum::Bool(c.not_null),
            c.default.as_deref().map_or(Datum::Null, text),
        ];
        COLUMNS.put(txn, self.id(), &row)
    }

    /// Notes what the expressions of a table name, or that they are gone.
    pub(crate) fn note_uses(&self, txn: &Txn, table: &TableDef, gone: bool) -> Result<(), Error> {
        for u in uses(table)? {
            let row = [id_datum(u.of), id_datum(table.id), id_datum(u.part)];
            match gone {
                true => txn.write(&USES.key(self.id(), &row)?, None)?,
                false => USES.put(txn, self.id(), &row)?,
            }
        }
        Ok(())
    }

    /// What is locked for relation `id`, an index's table, and in what group.
    pub(crate) fn lock_of(&self, known: &Snapshot, id: u32) -> Option<(u32, u64)> {
        if let Some(t) = known.table_of(id) {
            return Some((t.def.id, t.group));
        }
        let own = known.sequence_by_id(id).is_some() || known.view_with(id).is_some();
        own.then_some((id, self.home()))
    }

    /// Locks the relations that `new` names and `old` does not, but for those `made` with it, so that
    /// nobody drops one before this transaction is over: who does then finds what
    /// [`note_uses`](Self::note_uses) notes. An error if one that was `seen`, in the catalog that names
    /// were looked up in, goes before it is locked (`dependencyLockAndCheckObject`); a number that no
    /// relation has is nobody's.
    pub(crate) async fn hold_used(
        &self,
        txn: &Txn,
        (old, new): (Option<&TableDef>, &TableDef),
        made: &[u32],
        seen: Option<&Snapshot>,
    ) -> Result<(), Error> {
        let of = |t: &TableDef| -> Result<BTreeSet<u32>, Error> {
            Ok(uses(t)?.into_iter().map(|u| u.of).collect())
        };
        let mut wanted = of(new)?;
        if !wanted.is_empty() {
            let known = old.map(of).transpose()?.unwrap_or_default();
            wanted.retain(|id| !known.contains(id) && !made.contains(id) && *id != new.id);
        }
        if wanted.is_empty() {
            return Ok(());
        }
        let lock = |known: &Snapshot, id| self.lock_of(known, id);
        let has = |known: &Snapshot, id: &u32| lock(known, *id).is_some();
        let known = Snapshot::newest(txn, self).await?;
        wanted.retain(|id| has(&known, id) || seen.is_some_and(|s| has(s, id)));
        if wanted.is_empty() {
            return Ok(());
        }
        for of in wanted.iter().filter_map(|id| lock(&known, *id)) {
            self.lock_table(txn, of, LockMode::Share).await?;
        }
        // A lock may have been waited for.
        let known = Snapshot::newest(txn, self).await?;
        if !wanted.iter().all(|id| has(&known, id)) {
            let e = "referenced relation was concurrently dropped";
            return Err(SqlError::new(SqlState::UNDEFINED_OBJECT, e).into());
        }
        Ok(())
    }

    /// Locks the tables and views that name `of`, but for those `gone`, and waits for who changes them.
    async fn lock_users(&self, txn: &Txn, of: &Target, gone: &[u32]) -> Result<(), Error> {
        let mut locked = BTreeSet::new();
        loop {
            let before = locked.len();
            for row in USES
                .all(txn, self.id(), At::Latest, Some(of.id))
                .await?
                .iter()
            {
                let (user, part) = user_of(row)?;
                if of.is_needed_as(part) && !gone.contains(&user) && locked.insert(user) {
                    let group = self.group_of(txn, user).await?;
                    self.lock_table(txn, (user, group), LockMode::Update)
                        .await?;
                }
            }
            // Those that another transaction has dropped or changed meanwhile are read again.
            if locked.len() == before {
                return Ok(());
            }
        }
    }

    /// What names the relations `of`, each with how messages call it, but for what `gone` tables and
    /// views have: in the order of `reportDependentObjects`.
    pub(crate) async fn uses_of(
        &self,
        txn: &Txn,
        of: &[(u32, String)],
        gone: &[u32],
        path: &[String],
    ) -> Result<Vec<Dependent>, Error> {
        let of: Vec<Target> = { of.iter() }
            .map(|(id, name)| Target {
                id: *id,
                part: None,
                name: name.clone(),
            })
            .collect();
        self.uses_of_parts(txn, &of, gone, path).await
    }

    /// The same for parts of relations.
    pub(crate) async fn uses_of_parts(
        &self,
        txn: &Txn,
        of: &[Target],
        gone: &[u32],
        path: &[String],
    ) -> Result<Vec<Dependent>, Error> {
        let mut found = Found {
            met: BTreeSet::new(),
            gone,
            path,
            out: Vec::new(),
        };
        for one in of {
            self.find_uses(txn, one, &mut found).await?;
        }
        found.out.reverse();
        Ok(found.out)
    }

    /// `findDependentObjects`: puts what names `of` before those that `found` has, the last first, and
    /// what names a view among them before it. Views may be read by views without end, so those that it
    /// is in lie in a list and not on the stack.
    async fn find_uses(&self, txn: &Txn, of: &Target, found: &mut Found<'_>) -> Result<(), Error> {
        let mut within = vec![Users {
            left: self.users(txn, of, found.gone).await?,
            of: of.name.clone(),
            view: None,
        }];
        while let Some(last) = within.last_mut() {
            let Some((user, part)) = last.left.pop() else {
                found.out.extend(within.pop().and_then(|u| u.view));
                continue;
            };
            if !found.met.insert((user, part)) {
                continue;
            }
            let of = last.of.clone();
            if part == VIEW_USES {
                let v = self.view(txn, user).await?;
                let view = Target {
                    id: user,
                    part: None,
                    name: view_called(found.path, &v),
                };
                within.push(Users {
                    left: self.users(txn, &view, found.gone).await?,
                    of: view.name.clone(),
                    view: Some(Dependent {
                        table: user,
                        part: 0,
                        what: view.name,
                        of,
                        of_view: false,
                        kind: User::View,
                    }),
                });
                continue;
            }
            let one = Snapshot::load(txn, self, At::Latest, Some(user), 0).await?;
            found.out.push(match one.view_with(user) {
                Some(v) => of_table((&v.as_table(), None), part, of, found.path)?,
                None => {
                    let t = self.table(txn, user).await?;
                    of_table((&t.def, Some(&t.foreign)), part, of, found.path)?
                }
            });
        }
        Ok(())
    }

    /// The numbers of what names `of`, with the part of each, [`VIEW_USES`] for a view's.
    async fn users(&self, txn: &Txn, of: &Target, gone: &[u32]) -> Result<Vec<(u32, u64)>, Error> {
        self.lock_users(txn, of, gone).await?;
        let mut users = Vec::new();
        for row in USES
            .all(txn, self.id(), At::Latest, Some(of.id))
            .await?
            .iter()
        {
            let (user, part) = user_of(row)?;
            // Only a view needs a part of a relation.
            let one = (user, part.min(VIEW_USES));
            if of.is_needed_as(part) && !gone.contains(&user) && users.last() != Some(&one) {
                users.push(one);
            }
        }
        Ok(users)
    }

    /// `reportDependentObjects`: with `cascade`, removes the `dependents` of what is `dropped`, but for
    /// the tables and sequences of a schema;
    /// without, refuses if there are any.
    pub(crate) async fn let_go(
        &self,
        txn: &Txn,
        cascade: bool,
        dropped: &[String],
        dependents: &[Dependent],
        notices: &mut Vec<Notice>,
    ) -> Result<(), Error> {
        if dependents.is_empty() {
            return Ok(());
        }
        let lines = |f: fn(&Dependent) -> String| {
            let all = dependents.iter().take(MOST_TOLD).map(f);
            let more = dependents.len().saturating_sub(MOST_TOLD);
            let s = if more == 1 { "" } else { "s" };
            let more =
                (more > 0).then(|| format!("and {more} other object{s} (see server log for list)"));
            all.chain(more).collect::<Vec<_>>().join("\n")
        };
        if !cascade {
            let e = match dropped {
                [one] => format!("cannot drop {one} because other objects depend on it"),
                _ => {
                    "cannot drop desired object(s) because other objects depend on them".to_string()
                }
            };
            return Err(in_the_way(e)
                .with_detail(lines(|d| format!("{} depends on {}", d.what, d.of)))
                .with_hint("Use DROP ... CASCADE to drop the dependent objects too.")
                .into());
        }
        let cascades = |d: &Dependent| format!("drop cascades to {}", d.what);
        notices.push(match dependents {
            [one] => Notice::plain(cascades(one)),
            all => Notice {
                detail: Some(lines(cascades)),
                ..Notice::plain(format!("drop cascades to {} other objects", all.len()))
            },
        });
        for d in dependents {
            if d.kind == User::Member {
                continue;
            }
            if d.is_view() {
                self.remove_view(txn, d.table).await?;
                continue;
            }
            if d.of_view {
                let mut def = self.view(txn, d.table).await?.as_table();
                self.lose_default(txn, &mut def, d.part)?;
                continue;
            }
            let group = self.group_of(txn, d.table).await?;
            let table = self.table(txn, d.table).await?;
            if let Some(k) = table.foreign.iter().find(|k| k.id == d.part) {
                self.forget_foreign(txn, k)?;
                self.sweep_comments(txn, d.table).await?;
                self.fence(txn, (d.table, group)).await?;
                continue;
            }
            let mut def = (*table.def).clone();
            if is_check(d.part) {
                self.note_uses(txn, &def, true)?;
                def.checks.retain(|c| c.id != d.part);
                let key = [id_datum(d.table), id_datum(d.part)];
                txn.write(&CHECKS.key(self.id(), &key)?, None)?;
                self.note_uses(txn, &def, false)?;
                self.sweep_comments(txn, d.table).await?;
            } else {
                self.lose_default(txn, &mut def, d.part)?;
            }
            self.fence(txn, (d.table, group)).await?;
        }
        Ok(())
    }

    /// Takes its default from the column at `at` of `def`.
    fn lose_default(&self, txn: &Txn, def: &mut TableDef, at: u32) -> Result<(), Error> {
        self.note_uses(txn, def, true)?;
        let column = def.columns.get_mut(at as usize).ok_or_else(corrupt)?;
        column.default = None;
        self.put_column(txn, def.id, at as usize, column)?;
        self.note_uses(txn, def, false)
    }

    /// The error that the identity column that owns `s` needs it.
    pub(crate) async fn needed(
        &self,
        txn: &Txn,
        s: &SequenceDef,
        owner: SequenceOwner,
        path: &[String],
    ) -> Result<Error, Error> {
        let def = self.table(txn, owner.table).await?.def;
        let column = def.columns.get(owner.column).ok_or_else(corrupt)?;
        let on = shown(path, &def.schema, &def.name);
        let on = format!("column {} of table {on}", column.name);
        let name = shown(path, &s.schema, &s.name);
        let e = in_the_way(format!(
            "cannot drop sequence {name} because {on} requires it"
        ));
        Ok(e.with_hint(format!("You can drop {on} instead.")).into())
    }
}
